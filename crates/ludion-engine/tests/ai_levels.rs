//! `ai_levels_step` over the real engine: bands by distance to the nearest of several heroes,
//! hysteresis, groups, the perception hook, the codes, and hash invariance.

use ludion_ai::{
    AiLevel, AiRate, Cx, Group, GroupMember, Machine, Mind, Step, ai_tick, register_machine,
};
use ludion_core::codes::code;
use ludion_core::diagnostics::DiagnosticCode;
use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{AiFocus, AiLevels, Perceiver};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{Engine, EngineBuilder, Transform, ai_levels, ai_levels_step};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
enum Count {
    Root,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
struct Tally {
    updates: u32,
}

impl Machine for Count {
    type Blackboard = Tally;
    type Event = u8;
    const NAME: &'static str = "Count";
    const ROOT: Self = Count::Root;
    const ALL: &'static [Self] = &[Count::Root];
    fn parent(_: Self) -> Option<Self> {
        None
    }
    fn update(cx: &mut Cx<'_, Self>, _: Self) -> Step<Self> {
        cx.bb.updates += 1;
        Step::Stay
    }
}

/// Moves every agent named in `Oscillate` between its two x positions, one per tick.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
struct Oscillate {
    xs: [f32; 2],
}

fn mover(world: &mut World, ctx: &SystemCtx) {
    let tick = ctx.game_time.ticks();
    let ids: Vec<EntityId> = world
        .query_ids::<(&Oscillate,)>()
        .map(|(id, _)| id)
        .collect();
    for id in ids {
        let x = world.component::<Oscillate>(id).unwrap().xs[(tick % 2) as usize];
        world.component_mut::<Transform>(id).unwrap().translation[0] = x;
    }
}

fn game(step: bool) -> EngineBuilder {
    let builder = Engine::builder()
        .components(|reg| {
            register_machine::<Count>(reg)?;
            reg.register::<Tally>("Tally")?;
            reg.register::<Oscillate>("Oscillate")?;
            ai_levels::register(reg)
        })
        .system("mover", mover);
    let builder = if step {
        builder.system("ai_levels", ai_levels_step)
    } else {
        builder
    };
    builder.system("count_ai", ai_tick::<Count>)
}

fn boot() -> Engine {
    let mut engine = game(true).build().expect("boots");
    engine
        .load_inline_scene("format: 1\nentities: []\n")
        .unwrap();
    engine
}

fn at(x: f32) -> Transform {
    Transform {
        translation: [x, 0.0, 0.0],
        ..Transform::default()
    }
}

fn director(world: &mut World, levels: AiLevels) -> EntityId {
    let e = world.spawn();
    world.insert(e, levels).unwrap();
    e
}

fn hero(world: &mut World, x: f32) -> EntityId {
    let e = world.spawn();
    world.insert(e, at(x)).unwrap();
    world.insert(e, AiFocus {}).unwrap();
    e
}

fn agent(world: &mut World, x: f32, rate: AiRate) -> EntityId {
    let e = world.spawn();
    world.insert(e, at(x)).unwrap();
    world.insert(e, Mind::<Count>::default()).unwrap();
    world.insert(e, rate).unwrap();
    e
}

fn rate(level: AiLevel, period_ticks: u32) -> AiRate {
    AiRate {
        level,
        period_ticks,
    }
}

fn full() -> AiRate {
    AiRate::default()
}

fn far() -> AiRate {
    rate(AiLevel::Reduced, 8)
}

fn level(engine: &Engine, e: EntityId) -> AiRate {
    engine.world().component::<AiRate>(e).unwrap().clone()
}

fn run(engine: &mut Engine, ticks: u64) {
    for _ in 0..ticks {
        engine.advance_live();
    }
}

fn reported(engine: &Engine, code: DiagnosticCode) -> usize {
    engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code)
        .count()
}

#[test]
fn each_agent_takes_the_band_of_its_nearest_hero() {
    let mut engine = boot();
    let world = engine.world_mut();
    director(world, AiLevels::default());
    hero(world, 0.0);
    hero(world, 200.0);
    let near = agent(world, 5.0, far());
    let held = agent(world, 22.0, full());
    let entered = agent(world, 22.0, far());
    let mid = agent(world, 50.0, full());
    let beyond = agent(world, 100.0, full());
    let near_second = agent(world, 185.0, far());
    let mid_second = agent(world, 150.0, far());
    run(&mut engine, 1);
    assert_eq!(level(&engine, near), rate(AiLevel::Full, 8), "period kept");
    assert_eq!(level(&engine, held), full(), "near holds inside near + h");
    assert_eq!(level(&engine, entered), rate(AiLevel::Reduced, 4));
    assert_eq!(level(&engine, mid), rate(AiLevel::Reduced, 4));
    assert_eq!(level(&engine, beyond), far());
    assert_eq!(
        level(&engine, near_second),
        rate(AiLevel::Full, 8),
        "period kept"
    );
    assert_eq!(level(&engine, mid_second), rate(AiLevel::Reduced, 4));
}

#[test]
fn an_agent_oscillating_around_an_edge_never_flaps() {
    let mut engine = boot();
    let world = engine.world_mut();
    director(world, AiLevels::default());
    hero(world, 0.0);
    let near_edge = agent(world, 21.0, full());
    world
        .insert(near_edge, Oscillate { xs: [19.0, 21.0] })
        .unwrap();
    let mid_edge = agent(world, 61.0, rate(AiLevel::Reduced, 4));
    world
        .insert(mid_edge, Oscillate { xs: [59.0, 61.0] })
        .unwrap();
    for _ in 0..40 {
        run(&mut engine, 1);
        assert_eq!(level(&engine, near_edge), full());
        assert_eq!(level(&engine, mid_edge), rate(AiLevel::Reduced, 4));
    }
}

#[test]
fn far_group_members_go_group_only_and_others_reduced() {
    let mut engine = boot();
    let world = engine.world_mut();
    director(world, AiLevels::default());
    hero(world, 0.0);
    let squad = world.spawn();
    world.insert(squad, Group::default()).unwrap();
    let gone = world.spawn();
    world.insert(gone, Group::default()).unwrap();
    let member = agent(world, 100.0, rate(AiLevel::Full, 6));
    world
        .insert(
            member,
            GroupMember {
                group: Some(squad),
                role: 0,
            },
        )
        .unwrap();
    let loner = agent(world, 100.0, full());
    let orphan = agent(world, 100.0, full());
    world
        .insert(
            orphan,
            GroupMember {
                group: Some(gone),
                role: 0,
            },
        )
        .unwrap();
    world.despawn(gone).unwrap();
    run(&mut engine, 1);
    assert_eq!(level(&engine, member), rate(AiLevel::GroupOnly, 6));
    assert_eq!(level(&engine, loner), far());
    assert_eq!(level(&engine, orphan), far());

    engine
        .world_mut()
        .component_mut::<Transform>(member)
        .unwrap()
        .translation[0] = 5.0;
    run(&mut engine, 1);
    assert_eq!(level(&engine, member), rate(AiLevel::Full, 6));
}

fn perceiver(period_ticks: u32) -> Perceiver {
    let mut perceiver: Perceiver = serde_json::from_value(serde_json::json!({
        "sight": [{ "name": "eyes", "range": 6.0, "half_angle_deg": 60.0 }],
    }))
    .unwrap();
    perceiver.period_ticks = period_ticks;
    perceiver
}

fn perceiver_period(engine: &Engine, e: EntityId) -> u32 {
    engine
        .world()
        .component::<Perceiver>(e)
        .unwrap()
        .period_ticks
}

#[test]
fn perceiver_period_ticks_follow_the_band_when_set() {
    let mut engine = boot();
    let world = engine.world_mut();
    director(
        world,
        AiLevels {
            perceiver_period_ticks: Some([1, 3, 9]),
            ..AiLevels::default()
        },
    );
    hero(world, 0.0);
    let agents = [5.0, 40.0, 100.0].map(|x| {
        let e = agent(world, x, full());
        world.insert(e, perceiver(2)).unwrap();
        e
    });
    run(&mut engine, 1);
    assert_eq!(agents.map(|e| perceiver_period(&engine, e)), [1, 3, 9]);
}

#[test]
fn perceivers_are_untouched_without_perceiver_period_ticks() {
    let mut engine = boot();
    let world = engine.world_mut();
    director(world, AiLevels::default());
    hero(world, 0.0);
    let e = agent(world, 100.0, full());
    world.insert(e, perceiver(2)).unwrap();
    run(&mut engine, 3);
    assert_eq!(level(&engine, e), far());
    assert_eq!(perceiver_period(&engine, e), 2);
}

#[test]
fn without_a_hero_every_agent_is_far() {
    let mut engine = boot();
    let world = engine.world_mut();
    director(world, AiLevels::default());
    let agents = [0.0, 10.0, 50.0].map(|x| agent(world, x, full()));
    run(&mut engine, 1);
    for e in agents {
        assert_eq!(level(&engine, e), far());
    }
}

#[test]
fn two_directors_report_l4128_once_and_the_lowest_id_drives() {
    let mut engine = boot();
    let world = engine.world_mut();
    director(world, AiLevels::default());
    director(
        world,
        AiLevels {
            near_m: 100.0,
            mid_m: 200.0,
            ..AiLevels::default()
        },
    );
    hero(world, 0.0);
    let e = agent(world, 50.0, far());
    run(&mut engine, 5);
    assert_eq!(level(&engine, e), rate(AiLevel::Reduced, 4));
    assert_eq!(reported(&engine, code::AI_LEVELS_DUPLICATE), 1);
}

#[test]
fn a_scene_with_near_m_0_is_refused_with_l4127() {
    let mut engine = game(true).build().expect("boots");
    let errors = engine
        .load_inline_scene("format: 1\nentities:\n  - name: director\n    components:\n      AiLevels:\n        near_m: 0\n")
        .expect_err("near_m 0 is refused");
    assert!(
        errors.iter().any(|d| d.code == code::AI_LEVELS_INVALID
            && d.path.as_deref() == Some("/entities/0/components/AiLevels/near_m")),
        "{errors:?}"
    );
}

#[test]
fn equal_mid_and_far_periods_with_perceiver_periods_are_refused_with_l4127() {
    let mut engine = game(true).build().expect("boots");
    let errors = engine
        .load_inline_scene("format: 1\nentities:\n  - name: director\n    components:\n      AiLevels:\n        far_period_ticks: 4\n        perceiver_period_ticks:\n          - 1\n          - 4\n          - 8\n")
        .expect_err("equal periods with perceiver periods are refused");
    assert!(
        errors.iter().any(|d| d.code == code::AI_LEVELS_INVALID
            && d.path.as_deref() == Some("/entities/0/components/AiLevels/far_period_ticks")),
        "{errors:?}"
    );
}

/// Heroes, grouped and lone agents, some oscillating across the bands.
fn crowd(world: &mut World, with_director: bool) {
    if with_director {
        director(
            world,
            AiLevels {
                perceiver_period_ticks: Some([1, 2, 4]),
                ..AiLevels::default()
            },
        );
    }
    hero(world, 0.0);
    hero(world, 150.0);
    let squad = world.spawn();
    world.insert(squad, Group::default()).unwrap();
    for i in 0..48 {
        let x = i as f32 * 4.0;
        let e = agent(world, x, full());
        if i % 2 == 0 {
            world
                .insert(
                    e,
                    GroupMember {
                        group: Some(squad),
                        role: 0,
                    },
                )
                .unwrap();
        }
        if i % 3 == 0 {
            world.insert(e, Oscillate { xs: [x, x + 30.0] }).unwrap();
        }
        if i % 5 == 0 {
            world.insert(e, perceiver(1)).unwrap();
        }
    }
}

fn hashes(engine: &mut Engine, ticks: usize) -> Vec<u64> {
    (0..ticks)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn a_world_without_ai_levels_hashes_the_same_with_and_without_the_step() {
    let traces: Vec<Vec<u64>> = [true, false]
        .into_iter()
        .map(|step| {
            let mut engine = game(step).build().expect("boots");
            engine
                .load_inline_scene("format: 1\nentities: []\n")
                .unwrap();
            crowd(engine.world_mut(), false);
            hashes(&mut engine, 40)
        })
        .collect();
    assert_eq!(traces[0], traces[1]);
}

#[test]
fn hash_traces_are_identical_at_1_2_8_threads() {
    let traces: Vec<Vec<u64>> = [1, 2, 8]
        .into_iter()
        .map(|n| {
            ludion_core::par::with_threads(n, || {
                let mut engine = boot();
                crowd(engine.world_mut(), true);
                hashes(&mut engine, 60)
            })
        })
        .collect();
    assert_eq!(traces[0], traces[1], "1 vs 2 threads");
    assert_eq!(traces[0], traces[2], "1 vs 8 threads");
    assert!(traces[0].windows(2).any(|w| w[0] != w[1]));
}
