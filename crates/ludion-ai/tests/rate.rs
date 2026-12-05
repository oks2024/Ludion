//! `AiRate`: per-agent update levels gate `update` only.

use ludion_ai::{
    AiFaults, AiLevel, AiRate, Cx, Group, GroupMember, Machine, Mind, Step, Timer, ai_tick, send,
};
use ludion_core::codes::code;
use ludion_core::diagnostics::DiagnosticCode;
use ludion_core::ids::EntityId;
use ludion_core::time::{FrameIndex, TickRate};
use ludion_ecs::{SystemCtx, World};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
struct Log {
    started: Vec<u64>,
    updates: Vec<u64>,
    since: Vec<u64>,
    events: Vec<(u64, u8)>,
    timer: Timer,
    hits: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
enum Cnt {
    Root,
}

impl Machine for Cnt {
    type Blackboard = Log;
    type Event = u8;
    const NAME: &'static str = "Cnt";
    const ROOT: Self = Cnt::Root;
    const ALL: &'static [Self] = &[Cnt::Root];
    fn parent(_: Self) -> Option<Self> {
        None
    }
    fn enter(cx: &mut Cx<'_, Self>, _: Self) {
        cx.bb.started.push(cx.ctx.game_time.ticks());
        cx.bb.timer.start_ticks(cx.ctx, 10);
    }
    fn update(cx: &mut Cx<'_, Self>, _: Self) -> Step<Self> {
        let now = cx.ctx.game_time.ticks();
        let since = cx.ticks_since_update();
        cx.bb.updates.push(now);
        cx.bb.since.push(since);
        if cx.bb.timer.expired_within(cx.ctx, since) {
            cx.bb.hits.push(now);
        }
        Step::Stay
    }
    fn on_event(cx: &mut Cx<'_, Self>, _: Self, e: &u8) -> Step<Self> {
        cx.bb.events.push((cx.ctx.game_time.ticks(), *e));
        Step::Stay
    }
}

fn ctx(frame: u64) -> SystemCtx {
    SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT)
}

fn agent(world: &mut World, rate: Option<AiRate>) -> EntityId {
    let e = world.spawn();
    world.insert(e, Mind::<Cnt>::default()).unwrap();
    if let Some(rate) = rate {
        world.insert(e, rate).unwrap();
    }
    e
}

fn rate(level: AiLevel, period_ticks: u32) -> AiRate {
    AiRate {
        level,
        period_ticks,
    }
}

fn log(world: &World, e: EntityId) -> &Log {
    world.component::<Log>(e).unwrap()
}

fn faults(world: &mut World) -> Vec<(EntityId, DiagnosticCode)> {
    world
        .resource_mut::<AiFaults>()
        .map(|f| f.take().into_iter().map(|f| (f.entity, f.code)).collect())
        .unwrap_or_default()
}

fn run(world: &mut World, ticks: std::ops::Range<u64>) {
    for t in ticks {
        ai_tick::<Cnt>(world, &ctx(t));
    }
}

fn grouped(world: &mut World, e: EntityId) -> EntityId {
    let group = world.spawn();
    world.insert(group, Group::default()).unwrap();
    world
        .insert(
            e,
            GroupMember {
                group: Some(group),
                role: 0,
            },
        )
        .unwrap();
    group
}

#[test]
fn reduced_updates_on_phase_ticks_staggered_by_index() {
    let mut world = World::new();
    let agents: Vec<EntityId> = (0..4)
        .map(|_| agent(&mut world, Some(rate(AiLevel::Reduced, 4))))
        .collect();
    run(&mut world, 0..12);
    for &e in &agents {
        let phase = u64::from(e.index()) % 4;
        assert_eq!(log(&world, e).updates, [phase, phase + 4, phase + 8]);
        assert_eq!(log(&world, e).started, [0], "starts on its first dispatch");
    }
    let phases: Vec<u64> = agents.iter().map(|&e| log(&world, e).updates[0]).collect();
    assert_eq!(phases, [0, 1, 2, 3]);
}

#[test]
fn level_switches_never_leave_a_gap_longer_than_the_period() {
    use AiLevel::{Full, GroupOnly, Reduced};
    // (from tick, level): group_only here has no group, so it runs as reduced.
    const TABLE: &[(u64, AiLevel)] = &[
        (0, Reduced),
        (7, Full),
        (9, Reduced),
        (10, GroupOnly),
        (23, Full),
        (24, Reduced),
        (31, Reduced),
        (33, Full),
        (50, GroupOnly),
        (51, Reduced),
        (66, Full),
        (67, Full),
        (70, Reduced),
        (101, GroupOnly),
        (103, Full),
        (104, Reduced),
        (150, GroupOnly),
        (177, Full),
        (178, Reduced),
    ];
    let mut world = World::new();
    let agents: Vec<EntityId> = (0..6)
        .map(|_| agent(&mut world, Some(rate(Reduced, 4))))
        .collect();
    for t in 0..200 {
        let level = TABLE.iter().rev().find(|(from, _)| *from <= t).unwrap().1;
        for &e in &agents {
            world.component_mut::<AiRate>(e).unwrap().level = level;
        }
        ai_tick::<Cnt>(&mut world, &ctx(t));
    }
    for &e in &agents {
        let updates = &log(&world, e).updates;
        assert!(updates[0] < 4, "first update within one period");
        let gap = updates.windows(2).map(|w| w[1] - w[0]).max().unwrap();
        assert!(gap <= 4, "{e}: a gap of {gap} ticks in {updates:?}");
        assert!(
            updates.windows(2).all(|w| w[0] < w[1]),
            "at most one per tick"
        );
        assert!(199 - updates.last().unwrap() < 4);
    }
}

#[test]
fn group_only_with_a_group_never_updates_and_catches_up_when_released() {
    let mut world = World::new();
    let e = agent(&mut world, Some(rate(AiLevel::GroupOnly, 4)));
    grouped(&mut world, e);
    run(&mut world, 0..20);
    assert_eq!(
        log(&world, e).started,
        [0],
        "an unstarted group_only mind starts"
    );
    assert!(log(&world, e).updates.is_empty());
    world.component_mut::<AiRate>(e).unwrap().level = AiLevel::Reduced;
    run(&mut world, 20..24);
    assert_eq!(log(&world, e).updates.len(), 1);
    assert!(faults(&mut world).is_empty());
}

#[test]
fn events_are_handled_the_tick_they_arrive_at_every_level() {
    let mut world = World::new();
    let levels = [AiLevel::Full, AiLevel::Reduced, AiLevel::GroupOnly];
    let agents: Vec<EntityId> = levels
        .iter()
        .map(|&l| agent(&mut world, Some(rate(l, 8))))
        .collect();
    grouped(&mut world, agents[2]);
    for t in 0..10 {
        for &e in &agents {
            send::<Cnt>(&mut world, e, (t * 2) as u8);
            send::<Cnt>(&mut world, e, (t * 2 + 1) as u8);
        }
        ai_tick::<Cnt>(&mut world, &ctx(t));
    }
    let expected: Vec<(u64, u8)> = (0..10)
        .flat_map(|t| [(t, (t * 2) as u8), (t, (t * 2 + 1) as u8)])
        .collect();
    for &e in &agents {
        assert_eq!(log(&world, e).events, expected);
    }
}

#[test]
fn a_deadline_between_two_reduced_updates_is_seen_exactly_once() {
    let mut world = World::new();
    let agents: Vec<EntityId> = (0..4)
        .map(|_| agent(&mut world, Some(rate(AiLevel::Reduced, 4))))
        .collect();
    let full = agent(&mut world, None);
    run(&mut world, 0..40);
    for &e in &agents {
        let hits = &log(&world, e).hits;
        assert_eq!(hits.len(), 1, "{e}: {hits:?}");
        assert!((10..14).contains(&hits[0]));
    }
    assert_eq!(
        log(&world, full).hits,
        [10],
        "a full-rate mind sees it on the tick"
    );
}

#[test]
fn ticks_since_update_is_the_gap_for_rated_agents() {
    let mut world = World::new();
    let reduced = agent(&mut world, Some(rate(AiLevel::Reduced, 4)));
    let rated_full = agent(&mut world, Some(AiRate::default()));
    let unrated = agent(&mut world, None);
    run(&mut world, 0..20);
    // The first update counts from the tick the agent was first dispatched rated, inclusive.
    assert_eq!(log(&world, reduced).since[0], 1);
    assert!(log(&world, reduced).since[1..].iter().all(|&s| s == 4));
    assert!(log(&world, rated_full).since.iter().all(|&s| s == 1));
    assert!(log(&world, unrated).since.iter().all(|&s| s == 1));
    assert_eq!(log(&world, unrated).updates.len(), 20);

    // Rated mid-run at tick 20: index 2 updates at 22, covering 20..=22, then every 4.
    world.insert(unrated, rate(AiLevel::Reduced, 4)).unwrap();
    run(&mut world, 20..31);
    let late = log(&world, unrated);
    assert_eq!(late.updates[20..], [22, 26, 30]);
    assert_eq!(late.since[20..], [3, 4, 4]);
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
struct Soon {
    timer: Timer,
    hits: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
enum Early {
    Root,
}

impl Machine for Early {
    type Blackboard = Soon;
    type Event = ();
    const NAME: &'static str = "Early";
    const ROOT: Self = Early::Root;
    const ALL: &'static [Self] = &[Early::Root];
    fn parent(_: Self) -> Option<Self> {
        None
    }
    fn enter(cx: &mut Cx<'_, Self>, _: Self) {
        cx.bb.timer.start_ticks(cx.ctx, 1);
    }
    fn update(cx: &mut Cx<'_, Self>, _: Self) -> Step<Self> {
        if cx.bb.timer.expired_within(cx.ctx, cx.ticks_since_update()) {
            cx.bb.hits.push(cx.ctx.game_time.ticks());
        }
        Step::Stay
    }
}

#[test]
fn a_deadline_before_the_first_reduced_update_is_seen_by_it() {
    let mut world = World::new();
    for _ in 0..3 {
        world.spawn();
    }
    let e = world.spawn();
    assert_eq!(e.index(), 3);
    world.insert(e, Mind::<Early>::default()).unwrap();
    world.insert(e, rate(AiLevel::Reduced, 4)).unwrap();
    for t in 0..12 {
        ai_tick::<Early>(&mut world, &ctx(t));
    }
    assert_eq!(world.component::<Soon>(e).unwrap().hits, [3]);
}

#[test]
fn a_zero_period_runs_as_one_with_a_warning() {
    let mut world = World::new();
    let e = agent(&mut world, Some(rate(AiLevel::Reduced, 0)));
    run(&mut world, 0..5);
    assert_eq!(log(&world, e).updates, [0, 1, 2, 3, 4]);
    assert_eq!(faults(&mut world), [(e, code::AI_RATE_INVALID)]);
}

#[test]
fn a_zero_period_at_full_level_warns_too() {
    let mut world = World::new();
    let e = agent(&mut world, Some(rate(AiLevel::Full, 0)));
    run(&mut world, 0..1);
    assert_eq!(faults(&mut world), [(e, code::AI_RATE_INVALID)]);
    run(&mut world, 1..5);
    assert_eq!(log(&world, e).updates, [0, 1, 2, 3, 4]);
}

#[test]
fn group_only_without_a_group_runs_as_reduced_and_warns() {
    let mut world = World::new();
    let e = agent(&mut world, Some(rate(AiLevel::GroupOnly, 4)));
    run(&mut world, 0..12);
    let phase = u64::from(e.index()) % 4;
    assert_eq!(log(&world, e).updates, [phase, phase + 4, phase + 8]);
    assert_eq!(faults(&mut world), [(e, code::AI_RATE_NO_GROUP)]);
}

#[test]
fn only_rated_minds_serialize_an_update_stamp() {
    let mut world = World::new();
    let unrated = agent(&mut world, None);
    let rated = agent(&mut world, Some(rate(AiLevel::Reduced, 4)));
    run(&mut world, 0..50);
    let unrated = serde_json::to_value(world.component::<Mind<Cnt>>(unrated).unwrap()).unwrap();
    assert!(unrated.get("updated").is_none(), "{unrated}");
    assert!(unrated.get("rated").is_none(), "{unrated}");
    let rated = serde_json::to_value(world.component::<Mind<Cnt>>(rated).unwrap()).unwrap();
    assert!(rated.get("updated").is_some(), "{rated}");
    assert!(
        rated.get("rated").is_none(),
        "cleared by the first update: {rated}"
    );
}

#[test]
fn defaults_are_omitted_from_the_document() {
    assert_eq!(
        serde_json::to_value(AiRate::default()).unwrap(),
        serde_json::json!({})
    );
    assert_eq!(
        serde_json::to_value(rate(AiLevel::GroupOnly, 6)).unwrap(),
        serde_json::json!({ "level": "group_only", "period_ticks": 6 })
    );
    let read: AiRate = serde_json::from_value(serde_json::json!({ "level": "reduced" })).unwrap();
    assert_eq!(read, rate(AiLevel::Reduced, 4));
}

#[test]
fn group_only_in_a_dead_group_raises_only_the_missing_group() {
    let mut world = World::new();
    let e = agent(&mut world, Some(rate(AiLevel::GroupOnly, 4)));
    let group = grouped(&mut world, e);
    world.despawn(group).unwrap();
    run(&mut world, 0..8);
    assert_eq!(log(&world, e).updates.len(), 2, "runs as reduced");
    assert_eq!(faults(&mut world), [(e, code::AI_GROUP_MISSING)]);
}
