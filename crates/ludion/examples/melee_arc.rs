//! **A sword swing** — the `hero` sweeps a capsule blade from −80° to 80° over six ticks through a
//! row of four dummies, and a `strike` system collects each tick's hits.
//!
//! **The game schedules the sweep.** `start_swing` inserts the `MeleeSwing`, `melee_step` sweeps it
//! between this tick's pose and the last one (so the fast blade never skips a dummy), and `strike`
//! runs after it and reads `MeleeSwingState::new_hits`. Each dummy is struck once per swing id.
//!
//! Everything above the `main` divider is copyable into a real game.
//!
//! Run it headless (prints the hits):
//!
//! ```text
//! cargo run -p ludion --example melee_arc
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// The entities `strike` has seen struck, in report order.
#[derive(Default)]
struct Score {
    struck: Vec<EntityId>,
}

/// The entity named `name`, if the scene has one.
fn named(world: &World, name: &str) -> Option<EntityId> {
    world.entities().find(|&id| {
        world
            .get::<Name>(id)
            .ok()
            .flatten()
            .is_some_and(|n| n.0 == name)
    })
}

/// Tick 0: the hero swings a 1 m capsule blade, 1.5 to 2.5 m out, about +Y.
fn start_swing(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() != 0 {
        return;
    }
    let Some(hero) = named(world, "hero") else {
        return;
    };
    let swing = MeleeSwing {
        swing: 1,
        shape: Shape::Capsule {
            half_height: 0.5,
            radius: 0.1,
        },
        offset: [0.0, 0.0, 2.0],
        rotation: [90.0, 0.0, 0.0],
        pose: MeleePose::Arc(MeleeArc {
            from_deg: -80.0,
            to_deg: 80.0,
            ticks: 6,
            axis: [0.0, 1.0, 0.0],
            pivot: [0.0; 3],
        }),
        include: LayerSet::default(),
        ignore: LayerSet::default(),
        sensors: false,
        started: false,
    };
    world.insert(hero, swing).expect("the hero is alive");
}

/// Collects the tick's hits. A real game would apply damage here.
fn strike(world: &mut World, _ctx: &SystemCtx) {
    let hits: Vec<EntityId> = world
        .query_ids::<(&MeleeSwingState,)>()
        .flat_map(|(_, (state,))| state.new_hits().iter().filter_map(|hit| hit.entity))
        .collect();
    let tally = world.resource_mut::<Score>().expect("inserted by main");
    tally.struck.extend(hits);
}

/// The game: start the swing, sweep it, read the hits.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .system("start_swing", start_swing)
        .system("melee_step", melee_step)
        .system("strike", strike)
}

/// The hero at the origin; four dummies on the blade's 2 m circle at −30°, 0°, 30° and 60°
/// (0° is +Z, +90° is +X). Tick 0 only tests the blade's first pose at −80°, before physics has
/// stepped; the blade turns through the dummies on ticks 1–6.
const SCENE: &str = "\
format: 1
seed: 1
physics:
  space: free
entities:
  - name: hero
    components:
      Transform: {}
      Collider:
        shape:
          sphere:
            radius: 0.5
        body: static
  - name: dummy_a
    components:
      Transform:
        translation:
          - -1.0
          - 0.0
          - 1.7320508
      Collider:
        shape:
          sphere:
            radius: 0.3
        body: static
  - name: dummy_b
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 2.0
      Collider:
        shape:
          sphere:
            radius: 0.3
        body: static
  - name: dummy_c
    components:
      Transform:
        translation:
          - 1.0
          - 0.0
          - 1.7320508
      Collider:
        shape:
          sphere:
            radius: 0.3
        body: static
  - name: dummy_d
    components:
      Transform:
        translation:
          - 1.7320508
          - 0.0
          - 1.0
      Collider:
        shape:
          sphere:
            radius: 0.3
        body: static
";

// --- Headless demo `main` ------------------------------------------------------------------------

fn main() -> ExitCode {
    let mut engine = match game().build() {
        Ok(engine) => engine,
        Err(diagnostic) => {
            eprintln!("{diagnostic}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(diagnostics) = engine.load_inline_scene(SCENE) {
        for diagnostic in diagnostics {
            eprintln!("{diagnostic}");
        }
        return ExitCode::FAILURE;
    }
    engine.world_mut().insert_resource(Score::default());
    // The insertion tick, six swing ticks, and two more to show a finished swing strikes nothing.
    for _ in 0..9 {
        engine.advance_live();
    }

    let world = engine.world();
    let struck = &world.resource::<Score>().expect("scored").struck;
    let names: Vec<&str> = struck
        .iter()
        .map(|&id| {
            world
                .get::<Name>(id)
                .ok()
                .flatten()
                .map_or("?", |n| n.0.as_str())
        })
        .collect();
    println!("struck in order: {names:?}");
    if names != ["dummy_a", "dummy_b", "dummy_c", "dummy_d"] {
        eprintln!("the swing did not strike each dummy once, in sweep order");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
