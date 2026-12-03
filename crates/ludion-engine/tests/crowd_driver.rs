//! The crowd scene: 2,000 skinned soldiers in two armies of 20 units of 50, walking across a
//! 512 m floor past a row of static boxes to stop facing each other. `crowd_scene.rs` gates it;
//! a timing bench reuses [`build`], [`builder`] and [`scene`].
//!
//! Each soldier carries a `NavGoal` (its unit's stopping point plus its own offset in the unit), so
//! `nav_steer` plans one route per soldier. A per-soldier `NavAgent.target` would build one full-grid
//! flow field per distinct target cell, about 6 GB for 2,000 of them on this map. Routes are planned
//! a capped number per tick; soldiers over the cap stand in `planning` until their turn.
//!
//! [`CrowdConfig::bench`] keeps the engine defaults (1 m cells, 8 routes a tick); [`CrowdConfig::check`]
//! coarsens the grid to 2 m and plans 64 routes a tick so the tests reach a walking crowd quickly.
//! [`Motors`] picks which soldiers walk as `CharacterMotor`s: all of them, or only the fighters (the
//! five middle front units of each side); the rest move their `Transform` directly.
//!
//! [`CrowdConfig::fighting`] turns the battle on: the 500 fighters start 40 m closer and walk into
//! ten interleaved lanes per side, where `crowd_fight` makes each swing at its nearest enemy, and
//! `crowd_march` keeps the other 1,500 walking between two lines per unit. A close camera looks
//! down on the fight.
//!
//! The scene is text built here rather than a gallery file, so it carries no golden. Every input is a
//! sorted entity id, the tick number and world state, so all driver state is world state.

use std::fmt::Write as _;

use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    Animation, Engine, EngineBuilder, NavAgent, NavConfig, NavGoal, NavSteering, Transform,
    TransformHierarchy, crossfade, move_characters, nav_steer, nav_update,
};
use ludion_physics::{CharacterMotor, MotorError};
use ludion_spatial::spatial3d::{self, Filter, Index3d, Neighbor};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::horde_driver::gallery_root;

pub const SOLDIERS: usize = 2000;
pub const UNIT_SIZE: usize = 50;
pub const UNITS_PER_SIDE: usize = 20;
/// The floor's edge length; the map spans `-MAP / 2..MAP / 2` on x and z.
pub const MAP: f32 = 512.0;
pub const FIGHTERS: usize = 500;

const COLUMNS: usize = 10;
const COLUMN_SPACING: f32 = 16.0;
const FIRST_COLUMN_X: f32 = -72.0;
/// Side A's front and rear row centres at the start, and where they stop; side B mirrors z.
const START_Z: [f32; 2] = [60.0, 76.0];
const GOAL_Z: [f32; 2] = [4.0, 14.0];
const FILES: usize = 10;
const RANKS: usize = 5;
const SPACING: f32 = 1.2;
/// The middle five of the ten front-row columns fight.
const FIGHTER_COLUMNS: std::ops::Range<usize> = 2..7;

/// How much closer the fighters start when fighting.
const FIGHT_SHIFT: f32 = 40.0;
const LANES: usize = 10;
const LANE_SIZE: usize = 25;
const FILES_PER_LANE: usize = 5;
const LANE_SPACING: f32 = 2.4;
const LANE_CENTRE_X: f32 = -8.0;
/// Side B's lanes sit this far along +x from side A's, so the two sides' lanes alternate.
const LANE_SHIFT_B: f32 = 1.2;
/// A lane's deepest place on z; its places run `-LANE_DEPTH..=LANE_DEPTH`, [`SPACING`] apart.
const LANE_DEPTH: f32 = 14.4;
/// The marching lines: side A's front and rear row near lines; each far line is [`MARCH_SPAN`]
/// beyond. Side B mirrors z. Both lie 34 m from the unit's start row, farther than one
/// [`MARCH_PERIOD`] walk (32 m at 4 m/s), so a marching soldier never reaches a line.
const MARCH_NEAR_Z: [f32; 2] = [26.0, 42.0];
const MARCH_SPAN: f32 = 68.0;
/// Ticks between a marching unit's goal changes, and the per-column stagger: a column's front and
/// rear units share a path, so they turn together.
const MARCH_PERIOD: u64 = 480;
const MARCH_STAGGER: u64 = 24;

/// Fighters reach for enemies this close, centre to centre.
pub const REACH: f32 = 1.8;
const SWING_PERIOD: u64 = 48;
const SWING_HIT: u64 = 12;
const SWING_END: u64 = 24;
/// The spatial layer every soldier shares (avoidance), and each side's own fighter bit.
const SOLDIER_LAYER: u32 = 2;
const SIDE_LAYERS: [u32; 2] = [4, 8];

/// The fight camera: high behind side A's lanes, looking down so the marching units stay out of
/// frame.
const FIGHT_CAMERA_AT: [f32; 3] = [-8.0, 16.0, 18.0];
const FIGHT_CAMERA_PITCH: f32 = -52.0;

const ASSEMBLY: &str = "characters/mannequin-lod.assembly.yaml";
const SIDE_COLORS: [[f32; 4]; 2] = [[0.25, 0.4, 0.75, 1.0], [0.75, 0.3, 0.25, 1.0]];

/// Which soldiers walk through `move_characters`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motors {
    All,
    Fighters,
}

#[derive(Clone, Copy, Debug)]
pub struct CrowdConfig {
    pub motors: Motors,
    pub cell_size: f32,
    pub path_requests: u32,
    pub fight: bool,
}

impl CrowdConfig {
    /// The engine's nav defaults: 1 m cells, 8 routes a tick.
    pub fn bench(motors: Motors) -> Self {
        Self {
            motors,
            cell_size: 1.0,
            path_requests: 8,
            fight: false,
        }
    }

    /// 2 m cells and 64 routes a tick, so every soldier has a route within about 32 ticks.
    pub fn check(motors: Motors) -> Self {
        Self {
            motors,
            cell_size: 2.0,
            path_requests: 64,
            fight: false,
        }
    }

    /// The same config with the fight on.
    pub fn fighting(self) -> Self {
        Self {
            fight: true,
            ..self
        }
    }

    fn has_motor(&self, slot: &Slot) -> bool {
        match self.motors {
            Motors::All => true,
            Motors::Fighters => slot.fighter,
        }
    }
}

/// One soldier's place in the battle.
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub id: usize,
    /// `0` is side A (starts at +z), `1` side B (starts at -z).
    pub side: usize,
    /// Unit within the side: `0..10` the front row by column, `10..20` the rear row.
    pub unit: usize,
    pub start: [f32; 3],
    pub goal: [f32; 3],
    pub fighter: bool,
    /// A fighter's place in its lane, `0` the deepest (when fighting; else `0`).
    pub lane_rank: usize,
}

/// Every soldier of the walking crowd, ordered by side, unit, then soldier (file-major within a
/// rank).
pub fn slots() -> Vec<Slot> {
    let mut out = Vec::with_capacity(SOLDIERS);
    for side in 0..2 {
        let sign = if side == 0 { 1.0 } else { -1.0 };
        for unit in 0..UNITS_PER_SIDE {
            let (row, column) = (unit / COLUMNS, unit % COLUMNS);
            let x = FIRST_COLUMN_X + COLUMN_SPACING * column as f32;
            let fighter = row == 0 && FIGHTER_COLUMNS.contains(&column);
            for n in 0..UNIT_SIZE {
                let (rank, file) = (n / FILES, n % FILES);
                let dx = (file as f32 - (FILES - 1) as f32 / 2.0) * SPACING;
                let dz = (rank as f32 - (RANKS - 1) as f32 / 2.0) * SPACING;
                out.push(Slot {
                    id: out.len(),
                    side,
                    unit,
                    start: [x + dx, 0.0, sign * (START_Z[row] + dz)],
                    goal: [x + dx, 0.0, sign * (GOAL_Z[row] + dz)],
                    fighter,
                    lane_rank: 0,
                });
            }
        }
    }
    out
}

/// Every soldier for `config`, in [`slots`] order. Fighting moves the fighters 40 m closer and sends
/// them into lanes, and sends everyone else to their unit's near marching line.
pub fn slots_for(config: CrowdConfig) -> Vec<Slot> {
    let mut out = slots();
    if !config.fight {
        return out;
    }
    for slot in &mut out {
        let sign = side_sign(slot.side);
        if slot.fighter {
            slot.start[2] -= sign * FIGHT_SHIFT;
        } else {
            let row = slot.unit / COLUMNS;
            slot.goal[2] = slot.start[2] - sign * (START_Z[row] - MARCH_NEAR_Z[row]);
        }
    }
    for side in 0..2 {
        let sign = side_sign(side);
        let mut fighters: Vec<usize> = out
            .iter()
            .filter(|s| s.fighter && s.side == side)
            .map(|s| s.id)
            .collect();
        // Files left to right; a side's front rank (rank 0) is the one nearest the enemy.
        let file_of = |s: &Slot| (s.unit, s.id % FILES);
        let rank_of = |s: &Slot| (s.id % UNIT_SIZE) / FILES;
        fighters.sort_by_key(|&id| file_of(&out[id]));
        for (lane, files) in fighters.chunks(FILES_PER_LANE * RANKS).enumerate() {
            let mut lane_slots = files.to_vec();
            lane_slots.sort_by_key(|&id| (rank_of(&out[id]), file_of(&out[id])));
            debug_assert_eq!(lane_slots.len(), LANE_SIZE);
            let x = LANE_CENTRE_X
                + (lane as f32 - (LANES - 1) as f32 / 2.0) * LANE_SPACING
                + if side == 0 { 0.0 } else { LANE_SHIFT_B };
            for (rank, id) in lane_slots.into_iter().enumerate() {
                // The front-most soldier walks deepest, so nobody overtakes.
                let z = -sign * (LANE_DEPTH - SPACING * rank as f32);
                out[id].goal = [x, 0.0, z];
                out[id].lane_rank = rank;
            }
        }
    }
    out
}

fn side_sign(side: usize) -> f32 {
    if side == 0 { 1.0 } else { -1.0 }
}

/// A marching soldier's unit and its place on the near line; its far line is [`MARCH_SPAN`] beyond.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct CrowdMarch {
    /// The unit across both sides, `0..40`: side A's units, then side B's.
    pub unit: u32,
    pub near: [f32; 3],
}

/// A fighter's side and lane place, and what its swings have done.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct CrowdFighter {
    pub side: u8,
    /// Its place in its lane (phases its swing against its neighbours').
    pub rank: u32,
    #[serde(default)]
    pub swings: u32,
    #[serde(default)]
    pub hits_taken: u32,
    #[serde(default)]
    pub hits_landed: u32,
    #[serde(default)]
    pub target: Option<EntityId>,
}

/// Writes `name:` + the components as block YAML (floats round-trip via `{:?}`).
struct Doc {
    text: String,
}

impl Doc {
    fn entity(&mut self, name: &str, components: &str) {
        let _ = writeln!(self.text, "  - name: {name}\n    components:");
        self.text.push_str(components);
    }
}

fn vec3(indent: usize, key: &str, v: [f32; 3]) -> String {
    let pad = " ".repeat(indent);
    let mut out = format!("{pad}{key}:\n");
    for x in v {
        let _ = writeln!(out, "{pad}  - {x:?}");
    }
    out
}

fn color(c: [f32; 4]) -> String {
    let mut out = String::from("        color:\n");
    for x in c {
        let _ = writeln!(out, "          - {x:?}");
    }
    out
}

fn transform(translation: [f32; 3], rotation: [f32; 3], scale: Option<[f32; 3]>) -> String {
    let mut out = String::from("      Transform:\n");
    out.push_str(&vec3(8, "translation", translation));
    out.push_str(&vec3(8, "rotation", rotation));
    if let Some(scale) = scale {
        out.push_str(&vec3(8, "scale", scale));
    }
    out
}

/// A static box: a cube mesh and a matching static collider.
fn solid(at: [f32; 3], size: [f32; 3], tint: [f32; 4]) -> String {
    let mut out = transform(at, [0.0; 3], Some(size));
    out.push_str("      Mesh:\n        shape: cube\n");
    out.push_str(&color(tint));
    out.push_str("      Collider:\n        shape:\n          box:\n");
    out.push_str(&vec3(
        12,
        "half_extents",
        [size[0] / 2.0, size[1] / 2.0, size[2] / 2.0],
    ));
    out.push_str("        body: static\n");
    out
}

/// The camera and the sun: a plain close view behind side A's front, or the high fight camera.
fn view(doc: &mut Doc, fight: bool) {
    let (at, pitch) = if fight {
        (FIGHT_CAMERA_AT, FIGHT_CAMERA_PITCH)
    } else {
        ([0.0, 6.0, 18.0], -20.0)
    };
    let mut camera = transform(at, [pitch, 0.0, 0.0], None);
    camera.push_str(
        "      Camera:\n        projection:\n          type: perspective\n          fov_y_deg: 60.0\n",
    );
    doc.entity("camera", &camera);

    let mut sun = transform([0.0, 40.0, 0.0], [0.0; 3], None);
    sun.push_str("      DirectionalLight:\n");
    sun.push_str(&vec3(8, "direction", [0.3, -0.8, -0.5]));
    sun.push_str("        intensity: 1.0\n        shadow_extent: 48.0\n");
    doc.entity("sun", &sun);
}

pub fn scene(config: CrowdConfig) -> String {
    let mut doc = Doc {
        text: String::from(
            "format: 1\nseed: 1\nphysics:\n  space: free\n  layers:\n    - name: agents\n      ignores:\n        - agents\nentities:\n",
        ),
    };
    view(&mut doc, config.fight);
    doc.entity(
        "floor",
        &solid([0.0, -0.5, 0.0], [MAP, 1.0, MAP], [0.42, 0.44, 0.4, 1.0]),
    );
    for (row, z) in [36.0, -36.0].into_iter().enumerate() {
        for i in 0..8 {
            let x = -70.0 + 20.0 * i as f32;
            doc.entity(
                &format!("box-{row}-{i}"),
                &solid([x, 2.0, z], [2.0, 4.0, 2.0], [0.5, 0.5, 0.55, 1.0]),
            );
        }
    }

    for slot in slots_for(config) {
        let yaw = if slot.side == 0 { 0.0 } else { 180.0 };
        let mut soldier = transform(slot.start, [0.0, yaw, 0.0], None);
        let _ = writeln!(
            soldier,
            "      Mesh:\n        shape:\n          assembly: {ASSEMBLY}"
        );
        soldier.push_str(&color(SIDE_COLORS[slot.side]));
        let speed = 0.9 + 0.02 * (slot.id % 11) as f32;
        let _ = writeln!(
            soldier,
            "      Animation:\n        clip: run\n        speed: {speed:?}"
        );
        let layers = if config.fight && slot.fighter {
            SOLDIER_LAYER | SIDE_LAYERS[slot.side]
        } else {
            SOLDIER_LAYER
        };
        let _ = writeln!(soldier, "      SpatialVolume:\n        layers: {layers}");
        soldier.push_str(
            "      NavAgent:\n        speed: 4.0\n        neighbor_layers: 2\n        avoidance:\n          radius: 0.35\n",
        );
        soldier.push_str("      NavGoal:\n");
        soldier.push_str(&vec3(8, "at", slot.goal));
        if config.fight {
            if slot.fighter {
                let _ = writeln!(
                    soldier,
                    "      CrowdFighter:\n        side: {}\n        rank: {}",
                    slot.side, slot.lane_rank
                );
            } else {
                let _ = writeln!(
                    soldier,
                    "      CrowdMarch:\n        unit: {}",
                    slot.side * UNITS_PER_SIDE + slot.unit
                );
                soldier.push_str(&vec3(8, "near", slot.goal));
            }
        }
        if config.has_motor(&slot) {
            soldier.push_str(
                "      CharacterMotor:\n        radius: 0.28\n        height: 1.6\n        layer: agents\n",
            );
        }
        doc.entity(&format!("soldier-{}", slot.id), &soldier);
    }
    doc.text
}

/// Moves every steered soldier by its `NavSteering` velocity, in id order: motor soldiers through
/// one `move_characters` batch, the rest by writing `Transform` x and z. A moving soldier turns to
/// face its velocity (a model faces local -Z).
pub fn crowd_move(world: &mut World, ctx: &SystemCtx) {
    let dt = ctx.dt;
    let mut steered: Vec<(EntityId, [f32; 3])> = world
        .query_ids::<(&NavSteering,)>()
        .map(|(id, (steering,))| (id, steering.velocity))
        .collect();
    steered.sort_by_key(|(id, _)| *id);
    let mut motors: Vec<EntityId> = world
        .query_ids::<(&CharacterMotor,)>()
        .map(|(id, _)| id)
        .collect();
    motors.sort();

    let mut moves = Vec::with_capacity(motors.len());
    for &(id, v) in &steered {
        if motors.binary_search(&id).is_ok() {
            moves.push((id, [v[0] * dt, -0.1, v[2] * dt]));
        } else if let Ok(Some(at)) = world.get_mut::<Transform>(id) {
            at.translation[0] += v[0] * dt;
            at.translation[2] += v[2] * dt;
        }
    }
    // `NoPhysicsWorld` on tick 0 is expected.
    let mut out = vec![Err(MotorError::NoPhysicsWorld); moves.len()];
    move_characters(world, &moves, &mut out);

    for (id, v) in steered {
        if v[0] * v[0] + v[2] * v[2] <= 1e-6 {
            continue;
        }
        let yaw = ludion_core::math::atan2(-v[0], -v[2]).to_degrees();
        if let Ok(Some(at)) = world.get_mut::<Transform>(id) {
            at.rotation = [0.0, yaw, 0.0];
        }
    }
}

/// Sends each marching unit to its near line or its far line, alternating every [`MARCH_PERIOD`]
/// ticks, column `c` of side `s` [`MARCH_STAGGER`]` * (10 * s + c)` ticks ahead. Writes a `NavGoal`
/// only when it changes.
pub fn crowd_march(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    let mut marchers: Vec<(EntityId, [f32; 3])> = world
        .query_ids::<(&CrowdMarch,)>()
        .map(|(id, (march,))| {
            let (side, unit) = (
                march.unit as usize / UNITS_PER_SIDE,
                march.unit as usize % UNITS_PER_SIDE,
            );
            let column = (side * COLUMNS + unit % COLUMNS) as u64;
            let phase = (frame + MARCH_STAGGER * column) / MARCH_PERIOD;
            let mut at = march.near;
            if phase % 2 == 1 {
                at[2] += MARCH_SPAN * at[2].signum();
            }
            (id, at)
        })
        .collect();
    marchers.sort_by_key(|(id, _)| *id);
    for (id, at) in marchers {
        if let Ok(Some(goal)) = world.get_mut::<NavGoal>(id)
            && goal.at != at
        {
            goal.at = at;
        }
    }
}

/// Each fighter, in id order, takes the nearest enemy within [`REACH`], faces it and swings on a
/// [`SWING_PERIOD`]-tick cycle phased by lane place and side: `spin` at phase 0, a hit at
/// [`SWING_HIT`], `idle` at [`SWING_END`]. Without a target it runs while steered, else idles. All
/// targets are chosen before any hit lands, so the order of writes never matters.
pub fn crowd_fight(world: &mut World, ctx: &SystemCtx) {
    let now = ctx.game_frame;
    let frame = now.as_u64();
    let mut fighters: Vec<(EntityId, u8, u32)> = world
        .query_ids::<(&CrowdFighter,)>()
        .map(|(id, (f,))| (id, f.side, f.rank))
        .collect();
    fighters.sort_by_key(|(id, _, _)| *id);

    let position = |world: &World, id: EntityId| {
        world
            .get::<Transform>(id)
            .ok()
            .flatten()
            .map(|t| t.translation)
    };
    let mut targets = Vec::with_capacity(fighters.len());
    let mut near: Vec<Neighbor> = Vec::new();
    for &(id, side, _) in &fighters {
        let target = match (position(world, id), world.resource::<Index3d>()) {
            (Some(at), Some(index)) => {
                let enemy = SIDE_LAYERS[usize::from(side == 0)];
                index.k_nearest(at, 1, REACH, &Filter::new(enemy), &mut near);
                near.first()
                    .map(|n| EntityId::new(n.handle.index, n.handle.generation))
            }
            _ => None,
        };
        targets.push(target);
    }

    let mut hits = Vec::new();
    for (&(id, side, rank), target) in fighters.iter().zip(targets) {
        let phase = (frame + 5 * u64::from(rank) + 24 * u64::from(side)) % SWING_PERIOD;
        let mut swung = false;
        if let Some(enemy) = target {
            if let (Some(me), Some(them)) = (position(world, id), position(world, enemy)) {
                let (dx, dz) = (them[0] - me[0], them[2] - me[2]);
                if dx * dx + dz * dz > 1e-6
                    && let Ok(Some(t)) = world.get_mut::<Transform>(id)
                {
                    t.rotation = [0.0, ludion_core::math::atan2(-dx, -dz).to_degrees(), 0.0];
                }
            }
            if let Ok(Some(animation)) = world.get_mut::<Animation>(id) {
                match phase {
                    0 => {
                        crossfade(animation, "spin", 0.05, now);
                        swung = true;
                    }
                    SWING_END => crossfade(animation, "idle", 0.1, now),
                    _ => {}
                }
            }
            if phase == SWING_HIT {
                hits.push((id, enemy));
            }
        } else {
            let walking = world
                .get::<NavSteering>(id)
                .ok()
                .flatten()
                .is_some_and(|s| {
                    s.velocity[0] * s.velocity[0] + s.velocity[2] * s.velocity[2] > 1e-6
                });
            let want = if walking { "run" } else { "idle" };
            if let Ok(Some(animation)) = world.get_mut::<Animation>(id)
                && animation.clip != want
            {
                crossfade(animation, want, 0.1, now);
            }
        }
        if let Ok(Some(fighter)) = world.get_mut::<CrowdFighter>(id) {
            fighter.target = target;
            if swung {
                fighter.swings += 1;
            }
        }
    }
    for (attacker, enemy) in hits {
        if let Ok(Some(fighter)) = world.get_mut::<CrowdFighter>(enemy) {
            fighter.hits_taken += 1;
        } else {
            continue;
        }
        if let Ok(Some(fighter)) = world.get_mut::<CrowdFighter>(attacker) {
            fighter.hits_landed += 1;
        }
    }
}

pub fn builder(config: CrowdConfig) -> EngineBuilder {
    let cells = (MAP / config.cell_size) as u32;
    let mut builder = Engine::builder()
        .project_root(gallery_root())
        .nav(NavConfig {
            origin: [-MAP / 2.0, -MAP / 2.0],
            cell_size: config.cell_size,
            nx: cells,
            nz: cells,
            y_min: -2.0,
            y_max: 8.0,
            max_path_requests_per_tick: config.path_requests,
            ..NavConfig::default()
        })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        );
    if config.fight {
        builder = builder
            .components(|r| {
                r.register::<CrowdMarch>("CrowdMarch")?;
                r.register::<CrowdFighter>("CrowdFighter")
            })
            .system("crowd_march", crowd_march);
    }
    builder = builder
        .system("nav_update", nav_update)
        .system("nav_steer", nav_steer)
        .system("crowd_move", crowd_move);
    if config.fight {
        builder = builder.system("crowd_fight", crowd_fight);
    }
    builder
}

/// A fresh crowd engine with the scene loaded.
pub fn build(config: CrowdConfig) -> Engine {
    let mut engine = builder(config).build().expect("the crowd engine builds");
    engine
        .load_inline_scene(&scene(config))
        .expect("the crowd scene loads");
    engine
}

/// Every soldier (`NavAgent`), in id order.
pub fn soldiers(world: &mut World) -> Vec<EntityId> {
    let mut ids: Vec<EntityId> = world
        .query_ids::<(&NavAgent,)>()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    ids
}
