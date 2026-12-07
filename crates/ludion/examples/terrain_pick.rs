//! **Pick the ground under the cursor** — the river valley's camera looks at a hill; a screen pixel
//! becomes a world ray (`math::camera_ray`) and the first fixed collider it hits is the point under
//! the cursor, on the same height grid physics and nav use.
//!
//! `only_fixed` keeps the pick on the ground and static geometry, so units in front of it do not
//! block it.
//!
//! Everything above the harness divider is copyable into a real game.
//!
//! Run it headless (prints the hit point and what was hit):
//!
//! ```text
//! cargo run -p ludion --example terrain_pick
//! ```

use ludion::prelude::*;
use std::path::Path;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// The first fixed collider under the pixel `screen_pos` of a `viewport`-sized render target, seen
/// through the scene's camera. `None` when there is no camera or the ray hits nothing.
pub fn pick(engine: &mut Engine, screen_pos: [f32; 2], viewport: (u32, u32)) -> Option<QueryHit> {
    let (camera, pose) = engine
        .world_mut()
        .query::<(&Camera, &Transform)>()
        .next()
        .map(|(camera, pose)| (camera.clone(), *pose))?;
    let projection = match camera.projection {
        Projection::Perspective { fov_y_deg } => math::Projection::Perspective { fov_y_deg },
        Projection::Orthographic { height, .. } => math::Projection::Orthographic { height },
    };
    let ray = math::camera_ray(
        pose.translation,
        pose.rotation,
        projection,
        camera.near,
        camera.far,
        screen_pos,
        viewport,
    )?;
    engine
        .world()
        .resource::<PhysicsWorld>()?
        .ray_cast(
            ray.origin,
            ray.dir,
            camera.far,
            &QueryFilter::new().only_fixed(),
        )
        .ok()?
        .into_iter()
        .next()
}

// --- Harness (not part of the game) ---------------------------------------------------------------

/// The render target the pick pixel is in.
pub const VIEWPORT: (u32, u32) = (1280, 720);
/// The hill the camera looks at stands above this.
pub const HILL_MIN: f32 = 30.0;

/// The engine with `river-valley.yaml` from `dir` loaded.
pub fn build(dir: &Path) -> Result<Engine, String> {
    let scene =
        std::fs::read_to_string(dir.join("river-valley.yaml")).map_err(|e| e.to_string())?;
    let mut engine = Engine::builder()
        .project_root(dir.to_path_buf())
        .build()
        .map_err(|d| d.to_string())?;
    engine.load_inline_scene(&scene).map_err(|diagnostics| {
        diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    Ok(engine)
}

fn main() -> ExitCode {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/terrain");
    let mut engine = match build(&dir) {
        Ok(engine) => engine,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    engine.advance_live();
    let centre = [VIEWPORT.0 as f32 / 2.0, VIEWPORT.1 as f32 / 2.0];
    let Some(hit) = pick(&mut engine, centre, VIEWPORT) else {
        eprintln!("the screen centre hit nothing");
        return ExitCode::FAILURE;
    };
    let name = engine
        .world()
        .get::<Name>(hit.entity)
        .ok()
        .flatten()
        .map_or_else(String::new, |name| name.0.clone());
    println!("picked {name} at {:?}", hit.point);
    if name == "valley" && hit.point[1] > HILL_MIN {
        ExitCode::SUCCESS
    } else {
        eprintln!("expected the valley hill above {HILL_MIN} m");
        ExitCode::FAILURE
    }
}
