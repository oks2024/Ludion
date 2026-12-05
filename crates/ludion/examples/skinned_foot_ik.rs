//! **Skinned foot IK** — a skinned mannequin standing on a 15° slope, each foot planted on the
//! ground under it by a two-bone `ik:` chain.
//!
//! The assembly (`examples/gallery/characters/mannequin-feet.assembly.yaml`) names one `chain` per
//! leg — `[upper_leg, lower_leg, foot]` with a knee `hinge` — and the game drives them through
//! [`IkTargets`], by entry name: a world point per foot, weight 1.
//!
//! **The one rule worth learning: IK is solved at draw time from `IkTargets`; the game writes a
//! world point per foot from its own ground query; the pose is never stored or hashed.** The clip
//! keeps playing underneath; extract bends the legs after it, so `posed_joint_world` and any
//! `ParentJoint` socket read the planted feet.
//!
//! The project root here points at the gallery so the example needs no files of its own; a real
//! game names its own assembly.
//!
//! Everything above the `main` divider is copyable into a real game.
//!
//! Run it headless (prints each foot's target and where the posed foot landed):
//!
//! ```text
//! cargo run -p ludion --example skinned_foot_ik
//! ```

use ludion::prelude::*;
use std::collections::BTreeMap;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// The game: nothing to register — skinned IK is built in. A real game's `main` is
/// `ludion::run(game())`.
pub fn game() -> EngineBuilder {
    Engine::builder().project_root(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/gallery"
    ))
}

/// The mannequin at the origin playing `idle`.
pub const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: figure
    components:
      Transform: {}
      Mesh:
        shape:
          assembly: characters/mannequin-feet.assembly.yaml
      Animation:
        clip: idle
        started: 0
";

/// The figure's hips sit at x ∓ this, left foot at −x (the figure faces −Z).
pub const HIP_X: f32 = 0.08;
/// The ankle joint (each chain's effector) stands this far above the sole's lowest point on flat
/// ground. On a slope a round foot needs `FOOT_RADIUS * (1 / cos θ - 1)` more; [`ankle_y`] adds it.
pub const ANKLE_HEIGHT: f32 = 0.05;
/// The radius of the mannequin's round foot.
pub const FOOT_RADIUS: f32 = 0.04;
/// Lowering the figure this much past the lower foot keeps that leg off full extension, the
/// straight-limb edge where the solver has no knee direction to bend.
pub const KNEE_SLACK: f32 = 0.01;
/// tan 15°.
const SLOPE: f32 = 0.267_949_2;
/// cos 15°.
const SLOPE_COS: f32 = 0.965_925_8;

/// The ground height at `x`: a 15° slope rising along +X. The stand-in for a game's ground ray.
pub fn slope_y(x: f32) -> f32 {
    x * SLOPE
}

/// The ankle target over ground at `ground_y`: ankle height plus the slope's extra clearance for
/// a round foot.
pub fn ankle_y(ground_y: f32) -> f32 {
    ground_y + ANKLE_HEIGHT + FOOT_RADIUS * (1.0 / SLOPE_COS - 1.0)
}

/// The figure's `Transform` lowers so the lower foot's ground is reachable, then writes one
/// `IkTargets` point per leg: the ground under each hip, raised by [`ankle_y`].
///
/// # Panics
/// `figure` has no `Transform`.
pub fn place_feet(engine: &mut Engine, figure: EntityId) {
    let world = engine.world_mut();
    let transform = world
        .get_mut::<Transform>(figure)
        .ok()
        .flatten()
        .expect("the figure has a Transform");
    let [x, _, z] = transform.translation;
    let ground = [slope_y(x - HIP_X), slope_y(x + HIP_X)];
    transform.translation[1] = ground[0].min(ground[1]) - KNEE_SLACK;
    let mut targets = BTreeMap::new();
    for (leg, hip_x, ground_y) in [
        ("leg_l", x - HIP_X, ground[0]),
        ("leg_r", x + HIP_X, ground[1]),
    ] {
        let target = IkTarget {
            point: Some([hip_x, ankle_y(ground_y), z]),
            weight: 1.0,
            ..IkTarget::default()
        };
        targets.insert(leg.to_owned(), target);
    }
    world
        .insert(figure, IkTargets { targets })
        .expect("IkTargets inserts");
}

/// The entity named `name`.
pub fn named(engine: &Engine, name: &str) -> Option<EntityId> {
    let world = engine.world();
    world
        .entities()
        .find(|&id| matches!(world.get::<Name>(id), Ok(Some(n)) if n.0 == name))
}

/// Where `joint` is drawn this tick, IK included.
///
/// # Panics
/// `figure` is not a skin or has no such joint.
pub fn joint_world(engine: &Engine, figure: EntityId, joint: &str) -> [f32; 3] {
    let now = SimTime::from_ticks(engine.frame().as_u64(), TickRate::DEFAULT);
    posed_joint_world(engine.world(), figure, joint, now)
        .expect("a host read")
        .expect("the figure has the joint")
        .trs
        .translation
}

/// Builds [`game`] on [`SCENE`].
///
/// # Errors
/// The build or scene diagnostics.
pub fn build() -> Result<Engine, Vec<Diagnostic>> {
    let mut engine = game().build().map_err(|diagnostic| vec![diagnostic])?;
    engine.load_inline_scene(SCENE)?;
    Ok(engine)
}

// --- Headless demo `main` ------------------------------------------------------------------------

/// How far a posed foot may sit from its target.
const TOLERANCE: f32 = 1e-3;

/// Places the feet, runs ten ticks of `idle`, and prints each foot's target and posed position.
/// Exits non-zero on a miss. Deterministic, no window.
fn main() -> ExitCode {
    let mut engine = match build() {
        Ok(engine) => engine,
        Err(diagnostics) => {
            for diagnostic in diagnostics {
                eprintln!("{diagnostic}");
            }
            return ExitCode::FAILURE;
        }
    };
    let figure = named(&engine, "figure").expect("the scene names a figure");
    place_feet(&mut engine, figure);
    for _ in 0..10 {
        engine.advance_live();
    }
    let x = engine
        .world()
        .get::<Transform>(figure)
        .ok()
        .flatten()
        .expect("a Transform")
        .translation[0];
    let mut missed = false;
    for (joint, hip_x) in [("foot_l", x - HIP_X), ("foot_r", x + HIP_X)] {
        let target = [hip_x, ankle_y(slope_y(hip_x)), 0.0];
        let foot = joint_world(&engine, figure, joint);
        let miss = (0..3)
            .map(|i| (foot[i] - target[i]).abs())
            .fold(0.0, f32::max);
        println!("{joint}: target {target:?}, posed {foot:?}, miss {miss:.2e}");
        missed |= miss > TOLERANCE;
    }
    if missed {
        eprintln!("a foot missed its target by more than {TOLERANCE}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
