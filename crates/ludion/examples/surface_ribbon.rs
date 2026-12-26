//! **A mark on the ground behind a moving body** — a body drives up a ramp, and the `SurfaceRibbon`
//! on its contact lays the mark it leaves, lifting the pen where the body grips. Then the game seeks
//! a recording: it clears the mark, lays the recorded points in one call and cuts the jump.
//!
//! **Nothing to schedule.** `ludion::surface_ribbon::register` opts the component in; the engine
//! samples it once per tick. The game moves the body and writes `strength` and `normal`, which are
//! stored point by point.
//!
//! The mark is drawn only, so a game that rewinds keeps its own recording and lays it back:
//! [`surface_ribbon::clear_ribbon`], [`surface_ribbon::append`], and [`NoInterpolate`] on the moved
//! entity so that no line crosses the jump.
//!
//! Everything above the `main` divider is copyable into a real game.
//!
//! Run it headless (prints the mark's chunk and sample counts):
//!
//! ```text
//! cargo run -p ludion --example surface_ribbon
//! ```

use ludion::math;
use ludion::prelude::*;
use ludion::surface_ribbon::{self, RibbonPoint, SurfaceRibbon, SurfaceRibbonHistory};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// Marks the body that `drive` moves.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Driver {}

/// The ramp's rise per metre of `x`.
const RISE: f32 = 0.1;
const SPEED_MPS: f64 = 12.0;

/// What the game records each tick, to lay the mark again after a seek.
#[derive(Default)]
pub struct Recording(pub Vec<RibbonPoint>);

/// The ground's normal, the same all along the ramp.
fn ground_normal() -> [f32; 3] {
    let length = math::sqrt(RISE * RISE + 1.0);
    [-RISE / length, 1.0 / length, 0.0]
}

/// Places the body on the ramp at this tick's gameplay instant, and writes how hard its contact
/// marks the ground: 0 for a third of the time, so the mark has gaps.
fn drive(world: &mut World, ctx: &SystemCtx) {
    let t = ctx.game_time.seconds();
    let x = (SPEED_MPS * t) as f32;
    let strength = (0.5 + math::sin((3.0 * t) as f32)).clamp(0.0, 1.0);
    let normal = ground_normal();
    let bodies: Vec<EntityId> = world.query_ids::<(&Driver,)>().map(|(id, _)| id).collect();
    for body in bodies {
        if let Some(transform) = world.component_mut::<Transform>(body) {
            transform.translation = [x, RISE * x, 0.0];
        }
    }
    let contacts: Vec<EntityId> = world
        .query_ids::<(&SurfaceRibbon,)>()
        .map(|(id, _)| id)
        .collect();
    for contact in contacts {
        if let Some(ribbon) = world.component_mut::<SurfaceRibbon>(contact) {
            ribbon.strength = strength;
            ribbon.normal = normal;
        }
    }
    if world.resource::<Recording>().is_none() {
        world.insert_resource(Recording::default());
    }
    if let Some(recording) = world.resource_mut::<Recording>() {
        recording.0.push(RibbonPoint {
            position: [x, RISE * x, 0.0],
            normal,
            strength,
        });
    }
}

/// Lays `points` in place of the mark of `contact`, after the game has put `body` elsewhere.
pub fn seek(world: &mut World, body: EntityId, contact: EntityId, points: &[RibbonPoint]) {
    surface_ribbon::clear_ribbon(world, contact);
    surface_ribbon::append(world, contact, points);
    // The body jumped: end the live stretch instead of drawing a line to where it lands.
    world.insert(body, NoInterpolate).expect("the body lives");
}

/// The game: opt the ribbon in and drive the body.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|registry| {
            registry.register::<Driver>("Driver")?;
            surface_ribbon::register(registry)
        })
        .system("drive", drive)
        .query::<(&Driver,)>()
        .query::<(&mut Transform, &mut SurfaceRibbon)>()
}

/// The `body` (index 0) and its `contact` (index 1), the child that carries the ribbon. The
/// `min_distance` is under one tick's travel, so every recorded point is a kept one.
pub const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: body
    components:
      Transform: {}
      Driver: {}
  - name: contact
    components:
      Parent:
        index: 0
        generation: 0
      Transform: {}
      SurfaceRibbon:
        width: 0.2
        roughness: 0.2
        min_distance: 0.1
";

/// Builds the game on [`SCENE`].
///
/// # Errors
/// The build or scene diagnostics.
pub fn build() -> Result<Engine, Vec<Diagnostic>> {
    let mut engine = game().build().map_err(|diagnostic| vec![diagnostic])?;
    engine.load_inline_scene(SCENE)?;
    Ok(engine)
}

/// The mark of `contact` as positions and strengths, oldest first, and its chunk count. Neighbour
/// chunks share their end point, listed once.
pub fn mark(engine: &Engine, contact: EntityId) -> (usize, Vec<([f32; 3], f32)>) {
    let Some(history) = engine.world().resource::<SurfaceRibbonHistory>() else {
        return (0, Vec::new());
    };
    let mut samples: Vec<_> = history
        .chunks(contact)
        .flat_map(|(chunk, _)| &chunk.samples)
        .map(|s| (s.position.to_array(), s.strength))
        .collect();
    samples.dedup();
    (history.chunks(contact).count(), samples)
}

// --- Headless demo `main` ------------------------------------------------------------------------

fn run() -> Result<(), String> {
    let mut engine = build().map_err(|d| format!("{d:?}"))?;
    let entities: Vec<EntityId> = engine.world().entities().collect();
    let [body, contact] = entities[..] else {
        return Err("the scene holds a body and a contact".into());
    };
    let mut at_150 = Vec::new();
    for tick in 1..=240 {
        engine.advance_live();
        if tick % 30 == 0 {
            let (chunks, samples) = mark(&engine, contact);
            println!("tick {tick:3}: {chunks} chunks, {} samples", samples.len());
        }
        if tick == 150 {
            at_150 = mark(&engine, contact).1;
        }
    }

    // Seek back to tick 150. A mark lies one tick behind the body, so it holds 149 points.
    let points = engine
        .world()
        .resource::<Recording>()
        .map(|r| r.0[..149].to_vec())
        .ok_or("nothing was recorded")?;
    seek(engine.world_mut(), body, contact, &points);
    let (chunks, after) = mark(&engine, contact);
    println!("seek to 150: {chunks} chunks, {} samples", after.len());

    // `append` ends its last stretch at strength 0; the live mark was still being drawn.
    let same = after.len() == at_150.len()
        && after.iter().zip(&at_150).all(|(a, b)| a.0 == b.0)
        && after
            .iter()
            .zip(&at_150)
            .rev()
            .skip(1)
            .all(|(a, b)| a.1 == b.1);
    if !same {
        return Err(format!(
            "the mark after the seek differs: {} points against {}",
            after.len(),
            at_150.len()
        ));
    }
    println!("the mark after the seek equals the live mark at tick 150");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
