//! A restored run equals the live one while colliders join, leave and despawn under a character,
//! before and after the physics pass.

use ludion_core::ids::EntityId;
use ludion_core::math::sin_cos;
use ludion_ecs::{Parent, SystemCtx, World};
use ludion_engine::{Engine, Name, Transform, move_character};
use ludion_physics::CharacterMotor;
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};

const TICKS: u64 = 70;
const CANDIDATES: usize = 6;

/// SplitMix64: the script is a function of the seed, the tick and the world alone, so a restored
/// engine replays it.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn range(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * (self.below(10_000) as f32 / 10_000.0)
    }
}

fn scene() -> String {
    let mut text = String::from(
        "format: 1
seed: 5
physics:
  space: free
entities:
  - name: floor
    components:
      Transform:
        translation:
          - 0.0
          - -0.5
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 30.0
              - 0.5
              - 30.0
        body: static
  - name: hero
    components:
      Transform:
        translation:
          - 0.0
          - 0.01
          - 0.0
      CharacterMotor:
        radius: 0.28
        height: 0.9
",
    );
    for i in 0..CANDIDATES {
        let parent = if i < 3 {
            "      Parent:\n        index: 1\n        generation: 0\n"
        } else {
            ""
        };
        let z = if i < 3 { -0.4 } else { -1.5 - i as f32 };
        text.push_str(&format!(
            "  - name: c{i}
    components:
{parent}      Transform:
        translation:
          - 0.0
          - 0.45
          - {z:?}
      Collider:
        shape:
          sphere:
            radius: 0.15
        body: kinematic
"
        ));
    }
    text
}

fn named(world: &World, wanted: &str) -> Option<EntityId> {
    world.entities().find(|&id| {
        world
            .get::<Name>(id)
            .ok()
            .flatten()
            .is_some_and(|name| name.0 == wanted)
    })
}

/// One random edit of the candidates: nothing, mostly; else attach to the hero, detach in front of
/// it, or despawn.
fn edit(world: &mut World, rng: &mut Rng) {
    let hero = named(world, "hero").expect("the scene has a hero");
    let op = rng.below(12);
    let Some(child) = named(world, &format!("c{}", rng.below(CANDIDATES as u64))) else {
        return;
    };
    let local = [
        rng.range(-0.3, 0.3),
        rng.range(0.2, 0.7),
        rng.range(-0.6, 0.2),
    ];
    let at = world.get::<Transform>(hero).unwrap().unwrap().translation;
    match op {
        0 | 1 => {
            world.insert(child, Parent(hero)).unwrap();
            world
                .get_mut::<Transform>(child)
                .unwrap()
                .unwrap()
                .translation = local;
        }
        2 | 3 => {
            world.remove::<Parent>(child).unwrap();
            world
                .get_mut::<Transform>(child)
                .unwrap()
                .unwrap()
                .translation = [at[0] + local[0], at[1] + local[1], at[2] + local[2]];
        }
        4 => world.despawn(child).unwrap(),
        _ => {}
    }
}

fn walk(world: &mut World, ctx: &SystemCtx) {
    let seed = world.resource::<Seed>().map_or(0, |seed| seed.0);
    let hero = named(world, "hero").expect("the scene has a hero");
    edit(world, &mut Rng(seed << 20 | ctx.frame.as_u64() << 1));
    if world.get::<CharacterMotor>(hero).ok().flatten().is_none() {
        return;
    }
    let turn = ctx.frame.as_u64() as f32 / 20.0;
    let (sin, cos) = sin_cos(turn);
    let step = [-sin * 0.05, -0.05, -cos * 0.05];
    let _ = move_character(world, hero, step);
}

struct Seed(u64);

fn booted(seed: u64) -> Engine {
    let dir = std::env::temp_dir().join(format!(
        "ludion-own-children-restore-{}-{seed}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let mut engine = Engine::builder()
        .project_root(dir)
        .system("walk", walk)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene()).expect("loads");
    engine.world_mut().insert_resource(Seed(seed));
    engine
}

/// One tick, then the edit made after its physics pass. Returns the hero's feet bits and the hash.
fn tick(engine: &mut Engine, seed: u64, frame: u64) -> ([u32; 3], u64) {
    engine.advance_live();
    let world = engine.world_mut();
    edit(world, &mut Rng(seed << 20 | frame << 1 | 1));
    let hero = named(world, "hero").expect("the scene has a hero");
    let at = world.get::<Transform>(hero).unwrap().unwrap().translation;
    (at.map(f32::to_bits), engine.world_hash().unwrap().as_u64())
}

/// The first tick at which the restored run leaves the live one, if it does.
fn parts_at(seed: u64) -> Option<(u64, u64)> {
    let snapshot_at = 5 + Rng(seed).below(TICKS - 10);
    let mut live = booted(seed);
    for frame in 0..snapshot_at {
        tick(&mut live, seed, frame);
    }
    let snapshot = match live.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let mut restored = booted(seed);
    match restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
    restored.world_mut().insert_resource(Seed(seed));
    (snapshot_at..TICKS)
        .find(|&frame| tick(&mut live, seed, frame) != tick(&mut restored, seed, frame))
        .map(|frame| (snapshot_at, frame))
}

#[test]
fn a_restored_run_matches_the_live_one_while_children_come_and_go() {
    let parted: Vec<(u64, u64, u64)> = (0..400)
        .filter_map(|seed| parts_at(seed).map(|(at, frame)| (seed, at, frame)))
        .collect();
    assert!(
        parted.is_empty(),
        "{} seeds part; (seed, snapshot tick, first differing tick): {:?}",
        parted.len(),
        &parted[..parted.len().min(8)]
    );
}

/// The child is despawned and its collider not yet retired: the live engine and one restored from
/// this instant both look through it, by the owner the blob carries.
#[test]
fn a_child_despawned_before_the_snapshot_is_looked_through_after_the_restore() {
    let step = |engine: &mut Engine| {
        let world = engine.world_mut();
        let hero = named(world, "hero").expect("the scene has a hero");
        move_character(world, hero, [0.0, -0.01, -1.0]).unwrap();
        world.get::<Transform>(hero).unwrap().unwrap().translation
    };
    // No `walk` edits: `Seed` is absent, so only this test touches the world.
    let idle = || {
        let dir = std::env::temp_dir().join(format!(
            "ludion-own-children-despawned-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut engine = Engine::builder().project_root(dir).build().expect("boots");
        engine.load_inline_scene(&scene()).expect("loads");
        engine
    };
    let mut live = idle();
    live.advance_live();
    let world = live.world_mut();
    // `c0` to `c2` are the hero's children, 0.4 ahead of it.
    for i in 0..3 {
        let child = named(world, &format!("c{i}")).expect("the scene has the child");
        world.despawn(child).unwrap();
    }
    let snapshot = match live.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    };
    let mut restored = idle();
    match restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap()
        .body
    {
        ResponseBody::Restored { .. } => {}
        other => panic!("expected a restore, got {other:?}"),
    }
    for (name, engine) in [("live", &mut live), ("restored", &mut restored)] {
        let at = step(engine);
        assert!((at[2] + 1.0).abs() < 1e-4, "{name}: {at:?}");
    }
}
