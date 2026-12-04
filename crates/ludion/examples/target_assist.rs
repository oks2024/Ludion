//! **A hero picks, keeps, switches and turns** — one hero faces a fan of dummies, one of them hidden
//! behind a wall. The stick picks a target, stick noise keeps it, a sharp stick moves it, a switch
//! steps it one to the left, and the hero turns toward each pick at a limited rate.
//!
//! **The game opts in and schedules the step.** `ludion::target_assist::register` adds the target
//! assist components; `controls` writes `TargetAssistInput` from a script; `spatial3d_rebuild`
//! indexes the dummies; `target_assist_step` writes `TargetAssistState`; `face` turns the hero
//! toward the pick with `turn_toward`. `TargetAssist.blocked_by: [wall]` makes the step cast a
//! clear-view ray against the `wall` physics layer, so the hidden dummy is never picked.
//!
//! The hero and dummies are spawned in Rust; the wall comes from scene text, since it needs the
//! scene's `physics.layers`.
//!
//! Everything above the harness divider is copyable into a real game.
//!
//! Run it headless (prints the pick at each checkpoint and the final yaw):
//!
//! ```text
//! cargo run -p ludion --example target_assist
//! ```

use ludion::prelude::*;
use ludion::target_assist::{
    TargetAssist, TargetAssistInput, TargetAssistState, TargetSwitch, target_assist_step,
    turn_toward,
};
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// How fast the hero turns toward its pick, in degrees per second.
pub const TURN_DEG_PER_S: f32 = 180.0;

/// The scripted controls: from `tick`, the stick points at `yaw` degrees (`None` releases it, so
/// the step aims along the facing), and `switch` asks once for the next target on that side.
pub const SCRIPT: [(u64, Option<f32>, Option<TargetSwitch>); 4] = [
    (1, Some(0.0), None),
    (60, Some(-8.0), None),
    (120, Some(-40.0), None),
    (180, None, Some(TargetSwitch::Left)),
];

/// The game: register the target assist components, then controls → index → target → facing.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(ludion::target_assist::register)
        .system("controls", controls)
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("target_assist_step", target_assist_step)
        .system("face", face)
}

/// The stick as a world x/z direction for a yaw in degrees (yaw 0 looks along −Z, positive turns
/// left).
pub fn stick_at(yaw_deg: f32) -> [f32; 2] {
    let rad = yaw_deg.to_radians();
    [-ludion::math::sin(rad), -ludion::math::cos(rad)]
}

/// Writes each hero's `TargetAssistInput` at the script's ticks. A real game maps an `InputState`
/// move action through the camera yaw into a world x/z stick here, every tick.
fn controls(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    let Some(&(_, yaw, switch)) = SCRIPT.iter().find(|(tick, _, _)| *tick == frame) else {
        return;
    };
    let heroes: Vec<EntityId> = world
        .query_ids::<(&TargetAssist,)>()
        .map(|(id, _)| id)
        .collect();
    for hero in heroes {
        let input = TargetAssistInput {
            stick: yaw.map(stick_at),
            switch,
        };
        world.insert(hero, input).unwrap();
    }
}

/// Turns each hero toward its pick by at most `TURN_DEG_PER_S · dt`; the yaw is the Euler y angle.
/// Reads the local `Transform` of hero and target, which is the world pose only for root
/// entities; a parented hero or target needs its world pose instead.
fn face(world: &mut World, ctx: &SystemCtx) {
    let turns: Vec<(EntityId, EntityId)> = world
        .query_ids::<(&TargetAssistState,)>()
        .filter_map(|(id, (state,))| state.target.map(|target| (id, target)))
        .collect();
    for (hero, target) in turns {
        let Ok(Some(at)) = world
            .get::<Transform>(target)
            .map(|t| t.map(|t| t.translation))
        else {
            continue;
        };
        if let Ok(Some(transform)) = world.get_mut::<Transform>(hero) {
            let yaw = transform.rotation[1];
            transform.rotation[1] =
                turn_toward(transform.translation, yaw, at, TURN_DEG_PER_S, ctx.dt);
        }
    }
}

// --- Harness (not part of the game) ---------------------------------------------------------------

/// The dummies: name, yaw from the hero in degrees, horizontal range in metres. `hidden` stands
/// behind the wall; `far` is out of range and `side` is outside the aim cone.
pub const DUMMIES: [(&str, f32, f32); 9] = [
    ("a", -60.0, 4.0),
    ("b", -40.0, 4.0),
    ("c", -20.0, 4.5),
    ("d", 20.0, 4.0),
    ("e", 40.0, 4.0),
    ("f", 60.0, 4.0),
    ("hidden", 0.0, 5.0),
    ("far", 0.0, 8.0),
    ("side", 90.0, 3.0),
];

/// The dummy behind the wall.
pub const HIDDEN: &str = "hidden";

/// The tick after which each pick is checked, and the dummy expected: the stick's pick, kept under
/// stick noise, moved by a sharp stick, then stepped one left by the switch.
pub const CHECKPOINTS: [(u64, &str); 5] =
    [(30, "d"), (90, "d"), (150, "b"), (180, "c"), (300, "c")];

/// The tick of the switch.
pub const SWITCH_TICK: u64 = 180;

/// The last tick the harness runs.
pub const LAST_TICK: u64 = 300;

/// The `wall` physics layer and one static box on it, between the hero and `hidden`.
pub const SCENE: &str = "\
format: 1
seed: 1
physics:
  space: free
  layers:
    - name: wall
entities:
  - name: wall
    components:
      Transform:
        translation:
          - 0.0
          - 1.0
          - -3.0
      Collider:
        shape:
          box:
            half_extents:
              - 0.3
              - 1.0
              - 0.1
        body: static
        layer: wall
";

/// The point at `yaw_deg` and horizontal range `r` from the origin, on the ground.
pub fn at_yaw(yaw_deg: f32, r: f32) -> [f32; 3] {
    let [x, z] = stick_at(yaw_deg);
    [x * r, 0.0, z * r]
}

/// Spawns the hero at the origin facing −Z and the dummies in [`DUMMIES`] order.
pub fn spawn(world: &mut World) -> (EntityId, Vec<EntityId>) {
    let at = |translation| Transform {
        translation,
        ..Transform::default()
    };
    let hero = world.spawn();
    world.insert(hero, at([0.0; 3])).unwrap();
    world
        .insert(
            hero,
            TargetAssist {
                max_distance: 6.0,
                keep_margin: 0.5,
                blocked_by: LayerSet::from(vec!["wall".to_string()]),
                ..TargetAssist::default()
            },
        )
        .unwrap();
    let dummies = DUMMIES
        .iter()
        .map(|&(_, yaw, r)| {
            let id = world.spawn();
            world.insert(id, at(at_yaw(yaw, r))).unwrap();
            world
                .insert(
                    id,
                    SpatialVolume {
                        shape: VolumeShape::Sphere { radius: 0.4 },
                        layers: 1,
                    },
                )
                .unwrap();
            id
        })
        .collect();
    (hero, dummies)
}

/// The engine with the wall loaded, one tick run, and the hero and dummies spawned. The step reads
/// the last completed physics step, so the hero arrives after the wall's first one: on tick 0 the
/// ray would see no wall.
pub fn build() -> Result<(Engine, EntityId, Vec<EntityId>), String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.load_inline_scene(SCENE).map_err(|diagnostics| {
        diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    engine.advance_live();
    let (hero, dummies) = spawn(engine.world_mut());
    Ok((engine, hero, dummies))
}

/// The hero's pick, by dummy name.
pub fn pick(world: &World, hero: EntityId, dummies: &[EntityId]) -> Option<&'static str> {
    let target = world.get::<TargetAssistState>(hero).ok()??.target?;
    let i = dummies.iter().position(|&d| d == target)?;
    Some(DUMMIES[i].0)
}

/// The hero's yaw in degrees.
pub fn yaw(world: &World, hero: EntityId) -> f32 {
    world.get::<Transform>(hero).unwrap().unwrap().rotation[1]
}

fn main() -> ExitCode {
    let (mut engine, hero, dummies) = match build() {
        Ok(built) => built,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    let mut ok = true;
    while engine.frame().as_u64() <= LAST_TICK {
        let tick = engine.frame().as_u64();
        engine.advance_live();
        let picked = pick(engine.world(), hero, &dummies);
        if picked == Some(HIDDEN) {
            eprintln!("tick {tick}: the dummy behind the wall was picked");
            ok = false;
        }
        if let Some(&(_, want)) = CHECKPOINTS.iter().find(|(at, _)| *at == tick) {
            let got = picked.unwrap_or("none");
            println!("tick {tick}: pick {got} (expected {want})");
            ok &= got == want;
        }
    }
    println!("final yaw: {:.3}°", yaw(engine.world(), hero));
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
