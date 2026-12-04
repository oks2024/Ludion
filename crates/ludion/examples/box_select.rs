//! **Box selection with a hill in the way** — a tactical camera looks down on eight units; the
//! player drags a rectangle backward (bottom-right to top-left) over the right-hand group, and the
//! units whose centre projects inside it are selected. One of them stands behind a hill, so a
//! second pass drops it.
//!
//! **The game schedules the selection after the rebuild.** `spatial3d_rebuild` files every
//! [`SpatialVolume`] into the `Index3d` resource; `select` calls
//! `ludion::box_select::select_in_screen_rect` with the drag, then casts one physics ray per
//! selected unit from the camera eye to its centre against the `hill` layer and drops the units the
//! hill hides. The query itself only knows centres and the screen: hiding is the game's call.
//!
//! The units are spawned in Rust; the hill comes from scene text, since it needs the scene's
//! `physics.layers`. The camera is perspective — the ray from the eye to each centre is what "hidden
//! from the camera" means there.
//!
//! Everything above the harness divider is copyable into a real game.
//!
//! Run it headless (prints the selection before and after the hill pass):
//!
//! ```text
//! cargo run -p ludion --example box_select
//! ```

use ludion::box_select::{ScreenCamera, ScreenRect, select_in_screen_rect};
use ludion::math::Projection;
use ludion::prelude::*;
use spatial3d::{Filter, Handle, Index3d};
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// The layer bit units live on (`SpatialVolume.layers`).
pub const UNITS: u32 = 1;

/// The tactical camera, as `world_to_pixel` takes it. A real game reads it from its camera entity.
pub const CAMERA: ScreenCamera = ScreenCamera {
    translation: [0.0, 12.0, 14.0],
    rotation_deg: [-40.0, 0.0, 0.0],
    projection: Projection::Perspective { fov_y_deg: 50.0 },
    near: 0.1,
    far: 200.0,
    viewport: (1920, 1080),
};

/// The drag, start and end in render-target pixels: from the bottom-right to the top-left. A real
/// game takes it from `InputState`'s `mouse().position()` at press and release.
pub const DRAG: ([f32; 2], [f32; 2]) = ([1250.0, 620.0], [960.0, 400.0]);

/// A blocker hit this close to the unit's centre does not hide it. Metres.
const VIEW_END_EPS: f32 = 0.01;

/// The last selection: every unit inside the drag, and those the hill does not hide.
#[derive(Default)]
pub struct Selection {
    /// Units whose centre projects inside the drag, sorted.
    pub in_rect: Vec<EntityId>,
    /// `in_rect` without the units behind a hill.
    pub selected: Vec<EntityId>,
}

/// Selects the units inside the drag, then drops those behind the `hill` physics layer.
/// Registered after `spatial3d_rebuild`, so the index holds this tick's poses.
fn select(world: &mut World, _ctx: &SystemCtx) {
    let Some(index) = world.resource::<Index3d>() else {
        return;
    };
    let mut handles: Vec<Handle> = Vec::new();
    let rect = ScreenRect::from_drag(DRAG.0, DRAG.1);
    select_in_screen_rect(index, &CAMERA, rect, &Filter::new(UNITS), &mut handles);
    let in_rect: Vec<EntityId> = handles.iter().filter_map(Handle::as_entity).collect();

    let hills = LayerSet::from(vec!["hill".to_string()]);
    let filter = QueryFilter::new().include_set(&hills);
    let physics = world.resource::<PhysicsWorld>();
    let eye = CAMERA.translation;
    let selected = in_rect
        .iter()
        .copied()
        .filter(|&unit| {
            let Some(center) = index
                .items()
                .iter()
                .find(|item| item.handle == Handle::entity(unit))
                .map(|item| item.volume.center())
            else {
                return false;
            };
            let Some(physics) = physics else {
                return true;
            };
            let delta = [center[0] - eye[0], center[1] - eye[1], center[2] - eye[2]];
            let len =
                ludion::math::sqrt(delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]);
            physics
                .ray_cast(eye, delta, len, &filter)
                .map(|hits| hits.iter().all(|hit| hit.distance >= len - VIEW_END_EPS))
                .unwrap_or(true)
        })
        .collect();
    world.insert_resource(Selection { in_rect, selected });
}

/// The game: rebuild the index, then select.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("select", select)
}

// --- Harness (not part of the game) ---------------------------------------------------------------

/// The units: name and ground position. `a`–`d` are the right-hand group, `hidden` stands behind
/// the hill inside it, and `w`–`z` are the left-hand group outside the drag.
pub const UNIT_POSITIONS: [(&str, [f32; 3]); 8] = [
    ("a", [1.0, 0.5, 0.0]),
    ("b", [1.0, 0.5, -2.0]),
    ("c", [3.0, 0.5, -2.0]),
    ("hidden", [3.0, 0.5, 0.0]),
    ("w", [-3.0, 0.5, 0.0]),
    ("x", [-1.0, 0.5, 0.0]),
    ("y", [-3.0, 0.5, -2.0]),
    ("z", [-1.0, 0.5, -2.0]),
];

/// The unit behind the hill.
pub const HIDDEN: &str = "hidden";

/// The units the drag and the hill pass select, by name.
pub const EXPECTED: [&str; 3] = ["a", "b", "c"];

/// The `hill` physics layer and one static box on it, between the camera and `hidden`.
pub const SCENE: &str = "\
format: 1
seed: 1
physics:
  space: free
  layers:
    - name: hill
entities:
  - name: hill
    components:
      Transform:
        translation:
          - 2.4
          - 2.8
          - 2.8
      Collider:
        shape:
          box:
            half_extents:
              - 0.6
              - 0.6
              - 0.6
        body: static
        layer: hill
";

/// Spawns the units in [`UNIT_POSITIONS`] order.
pub fn spawn(world: &mut World) -> Vec<EntityId> {
    UNIT_POSITIONS
        .iter()
        .map(|&(_, translation)| {
            let id = world.spawn();
            world
                .insert(
                    id,
                    Transform {
                        translation,
                        ..Transform::default()
                    },
                )
                .unwrap();
            world
                .insert(
                    id,
                    SpatialVolume {
                        shape: VolumeShape::Sphere { radius: 0.4 },
                        layers: UNITS,
                    },
                )
                .unwrap();
            id
        })
        .collect()
}

/// The engine with the hill loaded, one tick run so its physics step exists, and the units spawned.
pub fn build() -> Result<(Engine, Vec<EntityId>), String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.load_inline_scene(SCENE).map_err(|diagnostics| {
        diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    engine.advance_live();
    let units = spawn(engine.world_mut());
    Ok((engine, units))
}

/// Names of `ids`, in [`UNIT_POSITIONS`] order.
pub fn names(ids: &[EntityId], units: &[EntityId]) -> Vec<&'static str> {
    units
        .iter()
        .zip(UNIT_POSITIONS)
        .filter(|(id, _)| ids.contains(id))
        .map(|(_, (name, _))| name)
        .collect()
}

/// Runs one tick after spawning and returns the selection: in the drag, and after the hill pass.
pub fn run() -> Result<(Vec<&'static str>, Vec<&'static str>), String> {
    let (mut engine, units) = build()?;
    engine.advance_live();
    let selection = engine
        .world()
        .resource::<Selection>()
        .ok_or("no selection was made")?;
    Ok((
        names(&selection.in_rect, &units),
        names(&selection.selected, &units),
    ))
}

fn main() -> ExitCode {
    match run() {
        Ok((in_rect, selected)) => {
            println!("in the drag: {}", in_rect.join(", "));
            println!("selected:    {}", selected.join(", "));
            if selected == EXPECTED && in_rect.contains(&HIDDEN) {
                ExitCode::SUCCESS
            } else {
                eprintln!("expected {}", EXPECTED.join(", "));
                ExitCode::FAILURE
            }
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
