//! **A formation forms up and turns** — 24 members scattered behind their unit walk into a 6-file
//! block, then the unit turns 90° to its right and the block wheels round in place.
//!
//! **The game opts in and schedules the steps.** `ludion::formations::register` adds the formation
//! components (and `Group`/`GroupMember`); `formation_step` places each member in a slot and writes
//! the slot's world point to its `FormationSlot`; `nav_steer` steers members straight to those
//! points (no flow field); the game's `mover` applies the velocity. `turn` changes
//! `Formation.facing_deg` at [`TURN_TICK`]; the slot frame then turns at `turn.rate_deg_s`.
//!
//! The unit and its members are spawned in Rust: `GroupMember.group` is an entity reference.
//!
//! Everything above the harness divider is copyable into a real game.
//!
//! Run it headless (prints the worst member-to-slot distance after forming and after the turn):
//!
//! ```text
//! cargo run -p ludion --example formation_turn
//! ```

use ludion::ai::{Group, GroupMember};
use ludion::formations::{
    Formation, FormationBlock, FormationLayout, FormationSlot, formation_step,
};
use ludion::prelude::*;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// The tick the unit is ordered to face +x.
pub const TURN_TICK: u64 = 300;

/// The game: register the formation components, then spatial index → nav grid → slots → steering →
/// mover, plus the order to turn.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(ludion::formations::register)
        .nav(NavConfig {
            nx: 32,
            nz: 32,
            y_min: -2.0,
            y_max: 8.0,
            ..NavConfig::default()
        })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("turn", turn)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
}

/// At [`TURN_TICK`] every unit is ordered to face +x (90° about +y).
fn turn(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() != TURN_TICK {
        return;
    }
    let units: Vec<EntityId> = world
        .query_ids::<(&Formation,)>()
        .map(|(id, _)| id)
        .collect();
    for unit in units {
        if let Ok(Some(formation)) = world.get_mut::<Formation>(unit) {
            formation.facing_deg = 90.0;
        }
    }
}

/// Applies each agent's steering velocity to its position (a real game moves a motor instead).
fn mover(world: &mut World, ctx: &SystemCtx) {
    let moves: Vec<_> = world
        .query_ids::<(&NavSteering,)>()
        .map(|(id, (steering,))| (id, steering.velocity))
        .collect();
    for (id, v) in moves {
        if let Ok(Some(transform)) = world.get_mut::<Transform>(id) {
            transform.translation[0] += v[0] * ctx.dt;
            transform.translation[2] += v[2] * ctx.dt;
        }
    }
}

// --- Harness (not part of the game) ---------------------------------------------------------------

/// Members in the unit: four ranks of six.
pub const MEMBERS: u64 = 24;
/// Ticks run after [`TURN_TICK`]: the 2 s turn at the default 45°/s, then time to settle.
pub const AFTER_TURN_TICKS: u64 = 400;
/// The members' arrive radius; on-slot means within it plus 0.1 m.
pub const ARRIVE_RADIUS: f32 = 0.1;

/// A 32 × 32 m floor.
pub const SCENE: &str = "\
format: 1
seed: 1
physics:
  space: free
entities:
  - name: floor
    components:
      Transform:
        translation:
          - 16.0
          - -0.5
          - 16.0
      Collider:
        shape:
          box:
            half_extents:
              - 16.0
              - 0.5
              - 16.0
        body: static
";

/// A cheap deterministic scatter in `[-r, r]²` around `at`.
fn scatter(seed: u64, at: [f32; 3], r: f32) -> [f32; 3] {
    let mut x = seed.wrapping_mul(6364136223846793005);
    let mut next = || {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((x >> 33) as f32 / (1u64 << 31) as f32) * 2.0 - 1.0
    };
    [at[0] + r * next(), at[1], at[2] + r * next()]
}

/// Spawns the unit (anchor at `(16, 22)`, facing +z, a 6-file block) and its members scattered
/// 4 m around `(16, 14)`, behind it. Returns the unit and its members, ascending.
pub fn spawn(world: &mut World) -> (EntityId, Vec<EntityId>) {
    let unit = world.spawn();
    let at = |translation| Transform {
        translation,
        ..Transform::default()
    };
    world.insert(unit, at([16.0, 0.0, 22.0])).unwrap();
    world.insert(unit, Group::default()).unwrap();
    world
        .insert(
            unit,
            Formation {
                layout: FormationLayout::Block(FormationBlock { files: 6 }),
                spacing: [1.2, 1.4],
                facing_deg: 0.0,
                turn: Default::default(),
                fill: Default::default(),
            },
        )
        .unwrap();
    let members = (0..MEMBERS)
        .map(|i| {
            let id = world.spawn();
            world
                .insert(id, at(scatter(i + 1, [16.0, 0.0, 14.0], 4.0)))
                .unwrap();
            world
                .insert(
                    id,
                    GroupMember {
                        group: Some(unit),
                        role: 0,
                    },
                )
                .unwrap();
            world
                .insert(
                    id,
                    SpatialVolume {
                        layers: 2,
                        ..SpatialVolume::default()
                    },
                )
                .unwrap();
            world
                .insert(
                    id,
                    NavAgent {
                        speed: 4.0,
                        arrive_radius: ARRIVE_RADIUS,
                        neighbor_layers: 2,
                        avoidance: Some(NavAvoidance::default()),
                        ..NavAgent::default()
                    },
                )
                .unwrap();
            id
        })
        .collect();
    (unit, members)
}

/// The engine with the floor loaded and the unit spawned.
pub fn build() -> Result<(Engine, EntityId, Vec<EntityId>), String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.load_inline_scene(SCENE).map_err(|diagnostics| {
        diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    let (unit, members) = spawn(engine.world_mut());
    Ok((engine, unit, members))
}

/// The largest ground distance from a member to its slot's world point.
pub fn worst_offset(world: &World, members: &[EntityId]) -> f32 {
    members
        .iter()
        .map(|&m| {
            let at = world.get::<Transform>(m).unwrap().unwrap().translation;
            let slot = world.get::<FormationSlot>(m).unwrap().unwrap().at;
            ludion::math::hypot(at[0] - slot[0], at[2] - slot[2])
        })
        .fold(0.0, f32::max)
}

fn main() -> ExitCode {
    let (mut engine, _, members) = match build() {
        Ok(built) => built,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    for _ in 0..TURN_TICK {
        engine.advance_live();
    }
    let formed = worst_offset(engine.world(), &members);
    for _ in 0..AFTER_TURN_TICKS {
        engine.advance_live();
    }
    let turned = worst_offset(engine.world(), &members);
    println!(
        "worst member-to-slot distance: {formed:.3} m after forming, {turned:.3} m after the turn"
    );
    let limit = ARRIVE_RADIUS + 0.1;
    if formed <= limit && turned <= limit {
        ExitCode::SUCCESS
    } else {
        eprintln!("a member is more than {limit} m off its slot");
        ExitCode::FAILURE
    }
}
