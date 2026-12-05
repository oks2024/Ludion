//! **Two units cross one bridge** — a river splits a 64 × 64 m field, one 6 m bridge spans it, and
//! two 15-member units of the same side route across it in opposite directions. Unit A reaches the
//! bridge first and takes it; unit B queues on the far bank until A has crossed. Each narrows to a
//! 2-file block on the bridge, reforms past it and arrives.
//!
//! **The game opts in and schedules the steps.** `ludion::formations::register` adds the formation
//! and group-route components; `nav_group_step` plans one route per `NavGroup` unit and walks its
//! anchor, queuing at the bridge and narrowing the unit; `formation_step` lays the slots around the
//! anchor; `nav_steer` steers members to them; the game's `mover` applies the velocity.
//!
//! The units and their members are spawned in Rust: `GroupMember.group` is an entity reference.
//!
//! Everything above the harness divider is copyable into a real game.
//!
//! Run it headless (prints whether B queued, the ticks until both arrived and settled, and the
//! worst member-to-slot distance):
//!
//! ```text
//! cargo run -p ludion --example group_bridge
//! ```

use ludion::ai::{Group, GroupMember};
use ludion::formations::{
    ChokepointPhase, Formation, FormationBlock, FormationLayout, FormationSlot, FormationState,
    GroupRouteStatus, NarrowMode, NavGroup, NavGroupGoal, NavGroupRoute, formation_step,
    nav_group_step,
};
use ludion::prelude::*;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// The game: register the formation components, then spatial index → nav grid → group routes →
/// slots → steering → mover.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(ludion::formations::register)
        .nav(NavConfig {
            nx: 64,
            nz: 64,
            y_min: -2.0,
            y_max: 8.0,
            ..NavConfig::default()
        })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("nav_group_step", nav_group_step)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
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

/// A unit's group goal: walk to `at` with every other field at its default.
fn route_to(at: [f32; 3]) -> NavGroup {
    // The defaults, spelled out.
    NavGroup {
        goal: NavGroupGoal {
            at: Some(at),
            entity: None,
        },
        speed: 3.5,
        stop_distance: 0.0,
        facing_deg: None,
        narrow: NarrowMode::Auto,
        narrow_margin: 0.8,
        cohesion: 0.8,
        cohesion_timeout_s: 5.0,
        rejoin_distance: 24.0,
        queue_setback: 10.0,
        side: 0,
    }
}

// --- Harness (not part of the game) ---------------------------------------------------------------

/// Members per unit: three ranks of five.
pub const MEMBERS: u64 = 15;
/// The members' arrive radius; on-slot means within it plus 0.1 m.
pub const ARRIVE_RADIUS: f32 = 0.1;
/// Unit A starts on the south bank and crosses north.
pub const A_START: [f32; 3] = [20.0, 0.0, 14.0];
pub const A_GOAL: [f32; 3] = [20.0, 0.0, 54.0];
/// Unit B starts farther back on the north bank and crosses south.
pub const B_START: [f32; 3] = [48.0, 0.0, 56.0];
pub const B_GOAL: [f32; 3] = [44.0, 0.0, 10.0];

/// A 64 × 64 m floor and a 2 m river wall over `z 26..38`, open only at the bridge, `x 29..35`.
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
          - 32.0
          - -0.5
          - 32.0
      Collider:
        shape:
          box:
            half_extents:
              - 32.0
              - 0.5
              - 32.0
        body: static
  - name: river_west
    components:
      Transform:
        translation:
          - 14.5
          - 1.0
          - 32.0
      Collider:
        shape:
          box:
            half_extents:
              - 14.5
              - 1.0
              - 6.0
        body: static
  - name: river_east
    components:
      Transform:
        translation:
          - 49.5
          - 1.0
          - 32.0
      Collider:
        shape:
          box:
            half_extents:
              - 14.5
              - 1.0
              - 6.0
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

/// Spawns one unit at `start` facing `facing_deg`, a 5-file block routed to `goal`, its members
/// scattered 2 m around a point 3 m behind it. Returns the unit and its members, ascending.
fn spawn_unit(
    world: &mut World,
    start: [f32; 3],
    facing_deg: f32,
    goal: [f32; 3],
    seed: u64,
) -> (EntityId, Vec<EntityId>) {
    let at = |translation| Transform {
        translation,
        ..Transform::default()
    };
    let unit = world.spawn();
    world.insert(unit, at(start)).unwrap();
    world.insert(unit, Group::default()).unwrap();
    world
        .insert(
            unit,
            Formation {
                layout: FormationLayout::Block(FormationBlock { files: 5 }),
                spacing: [1.2, 1.4],
                facing_deg,
                turn: Default::default(),
                fill: Default::default(),
            },
        )
        .unwrap();
    world.insert(unit, route_to(goal)).unwrap();
    let back = if facing_deg == 0.0 { -3.0 } else { 3.0 };
    let behind = [start[0], start[1], start[2] + back];
    let members = (0..MEMBERS)
        .map(|i| {
            let id = world.spawn();
            world
                .insert(id, at(scatter(seed + i, behind, 2.0)))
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

/// Both units and their members.
pub struct Units {
    pub a: EntityId,
    pub b: EntityId,
    pub members: Vec<EntityId>,
}

/// Spawns unit A (facing +z) and unit B (facing −z).
pub fn spawn(world: &mut World) -> Units {
    let (a, mut members) = spawn_unit(world, A_START, 0.0, A_GOAL, 1);
    let (b, more) = spawn_unit(world, B_START, 180.0, B_GOAL, 101);
    members.extend(more);
    Units { a, b, members }
}

/// The engine with the field loaded and both units spawned.
pub fn build() -> Result<(Engine, Units), String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.load_inline_scene(SCENE).map_err(|diagnostics| {
        diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    let units = spawn(engine.world_mut());
    Ok((engine, units))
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

/// What a run saw.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Unit B stood `queued` at some tick.
    pub b_queued: bool,
    /// Both units were ever inside or leaving the bridge with opposite directions (never expected).
    pub opposite_overlap: bool,
    /// The widest `FormationState.width` either unit had while inside the bridge; `None` once it
    /// crossed with its own layout.
    pub widest_crossing: Option<u32>,
    /// Both routes `arrived` and every member settled on its slot.
    pub both_arrived: bool,
    /// Ticks run.
    pub ticks: u64,
    /// The worst member-to-slot distance at the end.
    pub worst_offset: f32,
}

fn route(world: &World, unit: EntityId) -> NavGroupRoute {
    world
        .get::<NavGroupRoute>(unit)
        .unwrap()
        .cloned()
        .unwrap_or_default()
}

/// Runs at most `max_ticks`, calling `each` after every tick, until both units have arrived and
/// every member stands within [`ARRIVE_RADIUS`] + 0.1 m of its slot.
pub fn run_until_done(
    engine: &mut Engine,
    units: &Units,
    max_ticks: u64,
    mut each: impl FnMut(&mut Engine),
) -> Outcome {
    let mut out = Outcome::default();
    let mut narrowed: Option<u32> = Some(0);
    let mut crossed = false;
    let limit = ARRIVE_RADIUS + 0.1;
    while out.ticks < max_ticks {
        engine.advance_live();
        out.ticks += 1;
        each(engine);
        let world = engine.world();
        let (ra, rb) = (route(world, units.a), route(world, units.b));
        out.b_queued |= rb.status == GroupRouteStatus::Queued;
        out.opposite_overlap |= ra.chokepoints.iter().any(|ca| {
            ca.phase != ChokepointPhase::Ahead
                && rb.chokepoints.iter().any(|cb| {
                    cb.id == ca.id
                        && cb.phase != ChokepointPhase::Ahead
                        && cb.from_end != ca.from_end
                })
        });
        for (unit, r) in [(units.a, &ra), (units.b, &rb)] {
            if r.chokepoints
                .iter()
                .any(|c| c.phase == ChokepointPhase::Inside)
            {
                crossed = true;
                let width = world
                    .get::<FormationState>(unit)
                    .unwrap()
                    .and_then(|s| s.width);
                narrowed = narrowed.zip(width).map(|(n, w)| n.max(w));
            }
        }
        let arrived = |r: &NavGroupRoute| r.status == GroupRouteStatus::Arrived;
        out.worst_offset = worst_offset(world, &units.members);
        if arrived(&ra) && arrived(&rb) && out.worst_offset <= limit {
            out.both_arrived = true;
            break;
        }
    }
    out.widest_crossing = narrowed.filter(|_| crossed);
    out
}

fn main() -> ExitCode {
    let (mut engine, units) = match build() {
        Ok(built) => built,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    let out = run_until_done(&mut engine, &units, 6000, |_| {});
    println!(
        "B queued: {}, both arrived in {} ticks, worst offset {:.3} m, widest on the bridge {:?} files",
        out.b_queued, out.ticks, out.worst_offset, out.widest_crossing
    );
    if out.b_queued && !out.opposite_overlap && out.widest_crossing == Some(2) && out.both_arrived {
        ExitCode::SUCCESS
    } else {
        eprintln!("unexpected crossing: {out:?}");
        ExitCode::FAILURE
    }
}
