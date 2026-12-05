//! Formations at scale: two sides cross a river valley over two bridges, each side's units in both
//! directions plus a follower behind a walking hero, among random hills and woods.
//!
//! One crossing proves that every unit arrives within its bound and every member settles on its
//! slot; that no member stands on a cell without a node; that a lost front-rank member's slot is
//! held for `fill.hold_s`, then filled; that each bridge carries units both ways under the friendly
//! lock, with some unit queued; that a follower stops behind its hero; and that coarse plans and
//! window refinements stay within their counts. The per-tick trace is the same at 1, 2 and 8 threads
//! and after a restore from a mid-crossing snapshot. A separate test checks that member rejoins
//! never starve goal routes of the path budget.
//!
//! Two sizes:
//! - **check**: a 256 m map, 4 units of 25 per side; arrives at tick 3,328; about 5.6 s to cross
//!   and 9 s for the parity test, in the default suite.
//! - **full**: a 1024 m map, 10 units of 100 per side; arrives at tick 20,405, because each bridge
//!   carries its side's units one at a time. In release about 270 s to cross and 100 s for parity
//!   and restore over 3,000 ticks, so it is ignored by default. Run it with:
//!
//! ```text
//! cargo nextest run -p ludion-engine --release --test it --run-ignored ignored-only -E 'test(/^formation_scenario::full_scale/)'
//! ```

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use ludion_ai::{Group, GroupMember};
use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_ecs::World;
use ludion_engine::components::{
    ChokepointPhase, FormationBlock, FormationLayout, FormationSlot, GroupRouteStatus, NavGoal,
    NavGroup, NavGroupRoute, SlotStatus,
};
use ludion_engine::{
    Engine, NavConfig, NavRoute, NavRouteStatus, Transform, TransformHierarchy, formation,
    formation_gaps, formation_step, nav_group_step, nav_steer, nav_update,
};
use ludion_protocol::Command;
use ludion_protocol::command::EngineRestoreParams;
use ludion_spatial::{SpatialVolume, spatial3d};
use serde_json::Value;

use crate::formation::{SPACING, formation_of};
use crate::nav::{Block, block, mover, scene, snapshot_of};
use crate::nav_group::{
    chokepoint_trace, config, formation_state, member_agent, nav, planar, position, route, slot,
    unit_shuttle,
};

const BRIDGE_WIDTH: f32 = 8.0;
const HERO_SPEED: f32 = 2.5;
/// A hero starts this far before the river.
const HERO_START: f32 = 20.0;
const FOLLOW_DISTANCE: f32 = 6.0;
/// Units of one direction stand this far apart in x.
const ROW_STEP: f32 = 24.0;
/// The tick a front-rank member is despawned.
const LOSE_AT: usize = 30;
/// `fill.hold_s` 4.0 at 60 Hz: the gap stands on its opening tick and this many more.
const HELD_TICKS: usize = 239;
const FILL_WITHIN: usize = 120;

/// The sizes of one scenario.
#[derive(Clone, Copy)]
pub(crate) struct Scale {
    /// The map's side in metres.
    pub(crate) map: f32,
    /// The river's width in metres.
    river: f32,
    /// The west edge of each bridge: side 0 owns the first, side 1 the second.
    bridges: [f32; 2],
    pub(crate) files: u32,
    pub(crate) members: usize,
    pub(crate) units_per_side: usize,
    /// How far a start lies back from its bank, and a goal past the far bank.
    back: f32,
    hills: usize,
    woods: usize,
    /// How far past the far bank a hero stops: beyond every goal row by its follower's stop distance
    /// and column depth, so the follower parks clear of the other units' exits and goals.
    hero_past: f32,
    /// Half the side of a hill placed on purpose before a bridge.
    bend_hill: f32,
    /// The run's tick cap.
    limit: usize,
    /// The arrival bound: the measured arrival tick × 1.25, rounded up to a hundred, so a crawl
    /// fails as well as a deadlock.
    arrive_within: usize,
    /// How long after the last arrival every member must be in its slot.
    settle: usize,
    pub(crate) seed: u64,
}

impl Scale {
    fn check() -> Self {
        Scale {
            map: 256.0,
            river: 24.0,
            bridges: [60.0, 188.0],
            files: 5,
            members: 25,
            units_per_side: 4,
            back: 30.0,
            hero_past: 45.0,
            hills: 12,
            woods: 6,
            bend_hill: 4.0,
            limit: 8_000,
            // Measured: 5,373; the old bound relied on a follower stall bug.
            arrive_within: 6_800,
            settle: 120,
            seed: 7,
        }
    }

    pub(crate) fn full() -> Self {
        Scale {
            map: 1024.0,
            river: 40.0,
            bridges: [300.0, 700.0],
            files: 10,
            members: 100,
            units_per_side: 10,
            back: 60.0,
            hero_past: 100.0,
            hills: 150,
            woods: 60,
            bend_hill: 12.0,
            // One 8 m bridge per side carries ten 100-member units one at a time, each narrowed to four
            // files and releasing the span only once its rear is off it: about 1,500 ticks a unit.
            limit: 30_000,
            // Measured: 15,249.
            arrive_within: 19_100,
            // Measured 129 ticks after the last arrival: a slot swap untangles slowly.
            settle: 240,
            seed: 7,
        }
    }

    /// The river's south and north edges in z.
    pub(crate) fn banks(&self) -> (f32, f32) {
        let mid = 0.5 * self.map;
        (mid - 0.5 * self.river, mid + 0.5 * self.river)
    }

    pub(crate) fn bridge_x(&self, side: usize) -> f32 {
        self.bridges[side] + 0.5 * BRIDGE_WIDTH
    }

    fn hero_start(&self, side: usize) -> [f32; 3] {
        [self.bridge_x(side), 0.0, self.banks().0 - HERO_START]
    }

    fn hero_stop(&self) -> f32 {
        self.banks().1 + self.hero_past
    }

    /// Every unit's start and goal, in spawn order: side, then direction (south bank first), then
    /// row. A north-bank row is shifted half a step east, so no two points coincide.
    pub(crate) fn placements(&self) -> Vec<Placement> {
        let (south, north) = self.banks();
        let rows = self.units_per_side / 2;
        let mut out = Vec::new();
        for side in 0..2 {
            for northbound in [true, false] {
                for row in 0..rows {
                    let centred = (row as f32 - 0.5 * (rows - 1) as f32) * ROW_STEP;
                    let shift = if northbound { 0.0 } else { 0.5 * ROW_STEP };
                    let x = self.bridge_x(side) + centred + shift;
                    let (from, to) = (south - self.back, north + self.back);
                    let (start, goal) = if northbound { (from, to) } else { (to, from) };
                    out.push(Placement {
                        side,
                        start: [x, 0.0, start],
                        goal: [x, 0.0, goal],
                        follower: northbound && row == 0,
                    });
                }
            }
        }
        out
    }
}

pub(crate) struct Placement {
    pub(crate) side: usize,
    pub(crate) start: [f32; 3],
    pub(crate) goal: [f32; 3],
    /// Follows its side's hero instead of walking to `goal`.
    pub(crate) follower: bool,
}

/// The seeded LCG of `ludion-nav`'s sector bench.
pub(crate) struct Lcg(pub(crate) u64);

impl Lcg {
    pub(crate) fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }

    /// Uniform in `lo..hi`.
    pub(crate) fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * (self.next() as f32 / (1u64 << 31) as f32)
    }
}

/// An axis-aligned rectangle `[x0, z0, x1, z1]`.
type Rect = [f32; 4];

fn around(p: [f32; 3], half: f32) -> Rect {
    [p[0] - half, p[2] - half, p[0] + half, p[2] + half]
}

/// Whether `a` and `b` come closer than `gap`.
fn near(a: Rect, b: Rect, gap: f32) -> bool {
    a[0] < b[2] + gap && b[0] < a[2] + gap && a[1] < b[3] + gap && b[1] < a[3] + gap
}

fn hill(r: Rect) -> Block {
    block(
        [0.5 * (r[0] + r[2]), 1.5, 0.5 * (r[1] + r[3])],
        [0.5 * (r[2] - r[0]), 1.5, 0.5 * (r[3] - r[1])],
    )
}

/// A 20 x 20 m patch of 0.6 m trunks, 4 m tall, on a 5 m lattice.
fn wood(r: Rect, out: &mut Vec<Block>) {
    for i in 0..4 {
        for j in 0..4 {
            let at = [
                r[0] + 2.5 + 5.0 * i as f32,
                2.0,
                r[1] + 2.5 + 5.0 * j as f32,
            ];
            out.push(block(at, [0.3, 2.0, 0.3]));
        }
    }
}

/// Features keep this far from the river edges, every start, goal and hero end, and each other.
const CLEAR: f32 = 16.0;
const APART: f32 = 10.0;

/// The valley: two banks with the river between them as a gap with no floor, two flat decks
/// across it, one hill on purpose between each side's last south row and its bridge, then hills
/// and woods at seeded spots.
pub(crate) fn valley(scale: &Scale, seed: u64) -> Vec<Block> {
    let size = scale.map;
    let (south, north) = scale.banks();
    let mut blocks = vec![
        block(
            [0.5 * size, -0.5, 0.5 * south],
            [0.5 * size, 0.5, 0.5 * south],
        ),
        block(
            [0.5 * size, -0.5, 0.5 * (north + size)],
            [0.5 * size, 0.5, 0.5 * (size - north)],
        ),
    ];
    for &x in &scale.bridges {
        blocks.push(block(
            [x + 0.5 * BRIDGE_WIDTH, -0.25, 0.5 * size],
            [0.5 * BRIDGE_WIDTH, 0.25, 0.5 * scale.river + 0.5],
        ));
    }
    let placements = scale.placements();
    let mut keep_out: Vec<Rect> = placements
        .iter()
        .flat_map(|p| [around(p.start, CLEAR), around(p.goal, CLEAR)])
        .collect();
    for side in 0..2 {
        let start = scale.hero_start(side);
        keep_out.push(around(start, CLEAR));
        keep_out.push(around([start[0], 0.0, scale.hero_stop()], CLEAR));
    }
    let mut placed: Vec<Rect> = Vec::new();
    let rows = scale.units_per_side / 2;
    for side in 0..2 {
        let last = &placements[side * scale.units_per_side + rows - 1];
        let x = last.start[0] + (scale.bridge_x(side) - last.start[0]) * 0.4;
        let h = scale.bend_hill;
        let r = [x - h, south - CLEAR - 2.0 * h, x + h, south - CLEAR];
        blocks.push(hill(r));
        placed.push(r);
    }
    let river = [0.0, south - CLEAR, size, north + CLEAR];
    let mut lcg = Lcg(seed);
    let mut place = |half: [f32; 2], lcg: &mut Lcg| -> Option<Rect> {
        for _ in 0..10_000 {
            let x = lcg.range(APART + half[0], size - APART - half[0]);
            let z = lcg.range(APART + half[1], size - APART - half[1]);
            let r = [x - half[0], z - half[1], x + half[0], z + half[1]];
            if near(r, river, 0.0)
                || keep_out.iter().any(|&k| near(r, k, 0.0))
                || placed.iter().any(|&p| near(r, p, APART))
            {
                continue;
            }
            placed.push(r);
            return Some(r);
        }
        None
    };
    for _ in 0..scale.hills {
        let half = [lcg.range(4.0, 12.0), lcg.range(4.0, 12.0)];
        let r = place(half, &mut lcg).expect("room for every hill");
        blocks.push(hill(r));
    }
    for _ in 0..scale.woods {
        let r = place([10.0, 10.0], &mut lcg).expect("room for every wood");
        wood(r, &mut blocks);
    }
    blocks
}

/// Walks each hero, the goal entity of a `NavGroup`, north at `HERO_SPEED` until `stop` z.
pub(crate) fn hero_walker(
    stop: f32,
) -> impl Fn(&mut World, &ludion_ecs::SystemCtx) + Send + Sync + 'static {
    move |world, ctx| {
        let mut heroes: Vec<EntityId> = world
            .query_ids::<(&NavGroup,)>()
            .filter_map(|(_, (g,))| g.goal.entity)
            .collect();
        heroes.sort_unstable();
        heroes.dedup();
        for id in heroes {
            if let Ok(Some(t)) = world.get_mut::<Transform>(id) {
                t.translation[2] = (t.translation[2] + HERO_SPEED * ctx.dt).min(stop);
            }
        }
    }
}

/// The scenario's entities, in spawn order.
pub(crate) struct Army {
    pub(crate) heroes: [EntityId; 2],
    pub(crate) units: Vec<EntityId>,
    /// Each unit's members in spawn order.
    pub(crate) members: Vec<Vec<EntityId>>,
    pub(crate) sides: Vec<usize>,
    /// Indices into `units` of each side's follower.
    pub(crate) followers: [usize; 2],
}

fn spawn_at(world: &mut World, at: [f32; 3]) -> EntityId {
    let id = world.spawn();
    world
        .insert(
            id,
            Transform {
                translation: at,
                ..Transform::default()
            },
        )
        .unwrap();
    id
}

/// A unit at `p.start` with its members on its block grid behind it, facing its goal.
fn spawn_unit(
    world: &mut World,
    scale: &Scale,
    p: &Placement,
    hero: EntityId,
) -> (EntityId, Vec<EntityId>) {
    let unit = spawn_at(world, p.start);
    world.insert(unit, Group::default()).unwrap();
    let mut f = formation_of(FormationLayout::Block(FormationBlock {
        files: scale.files,
    }));
    f.fill.hold_s = 4.0;
    world.insert(unit, f).unwrap();
    let side = p.side as u32;
    let group = if p.follower {
        serde_json::json!({
            "goal": { "entity": { "index": hero.index(), "generation": hero.generation() } },
            "speed": 3.0,
            "stop_distance": FOLLOW_DISTANCE,
            "side": side,
        })
    } else {
        serde_json::json!({ "goal": { "at": p.goal }, "speed": 3.0, "side": side })
    };
    world
        .insert(unit, serde_json::from_value::<NavGroup>(group).unwrap())
        .unwrap();
    let ahead = if p.goal[2] > p.start[2] { 1.0 } else { -1.0 };
    let centre = 0.5 * (scale.files - 1) as f32;
    let members = (0..scale.members)
        .map(|i| {
            let file = (i as u32 % scale.files) as f32 - centre;
            let rank = (i as u32 / scale.files) as f32;
            let at = [
                p.start[0] + ahead * file * SPACING[0],
                0.0,
                p.start[2] - ahead * rank * SPACING[1],
            ];
            let id = spawn_at(world, at);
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
            world.insert(id, member_agent(4.0)).unwrap();
            id
        })
        .collect();
    (unit, members)
}

pub(crate) fn scenario(scale: &Scale) -> (Engine, Army) {
    scenario_with(scale, scenario_nav(scale), None, |_, system| system)
}

/// The scenario's nav config: one cell per metre over the map.
pub(crate) fn scenario_nav(scale: &Scale) -> NavConfig {
    NavConfig {
        nx: scale.map as u32,
        nz: scale.map as u32,
        origin: [0.0, 0.0],
        y_min: -2.0,
        y_max: 8.0,
        ..NavConfig::default()
    }
}

pub(crate) type SystemFn = Box<dyn Fn(&mut World, &ludion_ecs::SystemCtx) + Send + Sync>;

/// [`scenario`] with `nav`, an optional system run just before `nav_group_step`, and `wrap` applied
/// to `nav_update`, `nav_group_step`, `formation_step` and `nav_steer` by name, e.g. to time them.
pub(crate) fn scenario_with(
    scale: &Scale,
    nav: NavConfig,
    before_groups: Option<SystemFn>,
    wrap: impl Fn(&'static str, SystemFn) -> SystemFn,
) -> (Engine, Army) {
    let mut builder = Engine::builder()
        .components(formation::register)
        .nav(nav)
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", wrap("nav_update", Box::new(nav_update)))
        .system("hero_walker", hero_walker(scale.hero_stop()));
    if let Some(system) = before_groups {
        builder = builder.system("before_groups", system);
    }
    let mut engine = builder
        .system(
            "nav_group_step",
            wrap("nav_group_step", Box::new(nav_group_step)),
        )
        .system(
            "formation_step",
            wrap("formation_step", Box::new(formation_step)),
        )
        .system("nav_steer", wrap("nav_steer", Box::new(nav_steer)))
        .system("mover", mover)
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&scene(&valley(scale, scale.seed)))
        .unwrap();
    let world = engine.world_mut();
    let heroes = [0, 1].map(|side| spawn_at(world, scale.hero_start(side)));
    let mut army = Army {
        heroes,
        units: Vec::new(),
        members: Vec::new(),
        sides: Vec::new(),
        followers: [0; 2],
    };
    for p in scale.placements() {
        if p.follower {
            army.followers[p.side] = army.units.len();
        }
        let (unit, members) = spawn_unit(world, scale, &p, heroes[p.side]);
        army.units.push(unit);
        army.members.push(members);
        army.sides.push(p.side);
    }
    for _ in 0..10 {
        if army
            .units
            .iter()
            .all(|&u| engine.world().get::<NavGroupRoute>(u).unwrap().is_some())
        {
            return (engine, army);
        }
        engine.advance_live();
    }
    panic!("every unit has a route within 10 ticks");
}

/// Ticks once and returns the `chokepoint_trace` line with the hero positions appended.
fn trace_tick(engine: &mut Engine, army: &Army) -> String {
    let mut line = chokepoint_trace(engine, &army.units, 1).remove(0);
    for &h in &army.heroes {
        line += &format!(" | hero {:?}", position(engine, h));
    }
    line
}

/// Whether some unit is inside or leaving a chokepoint while another unit of its side is queued.
fn mid_crossing(engine: &Engine, army: &Army) -> bool {
    let routes: Vec<NavGroupRoute> = army.units.iter().map(|&u| route(engine, u)).collect();
    routes.iter().enumerate().any(|(i, r)| {
        r.chokepoints
            .iter()
            .any(|c| c.phase != ChokepointPhase::Ahead)
            && routes.iter().enumerate().any(|(j, q)| {
                j != i && army.sides[j] == army.sides[i] && q.status == GroupRouteStatus::Queued
            })
    })
}

/// The per-tick trace lines and the snapshot taken after the first mid-crossing tick.
#[derive(Default)]
struct Recorder {
    lines: Vec<String>,
    /// The number of lines recorded before the snapshot, and the snapshot.
    snapshot: Option<(usize, Value)>,
}

impl Recorder {
    fn tick(&mut self, engine: &mut Engine, army: &Army) {
        self.lines.push(trace_tick(engine, army));
        if self.snapshot.is_none() && mid_crossing(engine, army) {
            self.snapshot = Some((self.lines.len(), snapshot_of(engine)));
        }
    }
}

/// The first `ticks` trace lines of a fresh scenario, with the mid-crossing snapshot.
fn traced(scale: &Scale, ticks: usize) -> Recorder {
    let (mut engine, army) = scenario(scale);
    let mut rec = Recorder::default();
    for _ in 0..ticks {
        rec.tick(&mut engine, &army);
    }
    rec
}

/// A fresh scenario restored from `snapshot`, traced for `ticks` more ticks.
fn resumed(scale: &Scale, snapshot: Value, ticks: usize) -> Vec<String> {
    let (mut engine, army) = scenario(scale);
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    (0..ticks).map(|_| trace_tick(&mut engine, &army)).collect()
}

/// The 1-thread trace against the 8-thread one (and the 2-thread one when `two`), then a restore
/// from the mid-crossing snapshot against the trace from the snapshot tick on.
fn assert_invariant(scale: &Scale, one: &Recorder, ticks: usize, two: bool) {
    let (at, snapshot) = one.snapshot.clone().expect("a mid-crossing snapshot");
    assert!(
        at + 600 <= ticks,
        "the trace covers the snapshot tick {at} plus 600"
    );
    let reference = &one.lines[..ticks];
    if two {
        let lines = par::with_threads(2, || traced(scale, ticks).lines);
        assert_same(&lines, reference, "2 threads");
    }
    let lines = par::with_threads(8, || traced(scale, ticks).lines);
    assert_same(&lines, reference, "8 threads");
    let after = par::with_threads(1, || resumed(scale, snapshot, ticks - at));
    assert_same(&after, &reference[at..], "the restored run");
}

/// Names the first differing line rather than printing two traces of thousands of lines.
fn assert_same(got: &[String], want: &[String], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: trace length");
    if let Some(i) = (0..got.len()).find(|&i| got[i] != want[i]) {
        panic!("{what} diverges at line {i}:\n{}\n{}", got[i], want[i]);
    }
}

/// What one crossing measured.
struct Crossing {
    ticks: usize,
    plans: u64,
    windows: u64,
    wall: Duration,
}

/// Whether `p` stands on a node, or on a cell whose column has nodes.
fn on_grid(engine: &Engine, p: [f32; 3]) -> bool {
    let grid = nav(engine).grid().expect("a grid");
    grid.node_at(p).is_some()
        || grid
            .cell_of(p)
            .is_some_and(|(i, j)| !grid.column_nodes(i, j).is_empty())
}

/// Which bridge a chokepoint id lies on, if any.
fn bridge_of(scale: &Scale, id: [f32; 3]) -> Option<usize> {
    let (south, north) = scale.banks();
    // A span reaches past the banks, up to the chokepoint width onto the approach.
    let reach = NavConfig::default().chokepoint_width;
    if !(south - reach..=north + reach).contains(&id[2]) {
        return None;
    }
    (0..2).find(|&b| (id[0] - scale.bridge_x(b)).abs() <= 0.5 * BRIDGE_WIDTH + 1.0)
}

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn lap(start: Instant) -> Duration {
    start.elapsed()
}

/// Runs one scenario to arrival and settling, asserting the plan counts, that no member stands on
/// a node-less cell, the held gap, the friendly locks on each bridge, and the end state.
fn cross(scale: &Scale) -> Crossing {
    let started = now();
    let (mut engine, army) = scenario(scale);
    let gap_unit = (0..army.units.len())
        .find(|&u| !army.followers.contains(&u))
        .unwrap();
    let mut lost: Option<EntityId> = None;
    let mut opened: Option<(usize, u64)> = None;
    let mut filled = false;
    let mut hero_regions: [Option<(u32, u32)>; 2] = [None; 2];
    let mut region_changes = [0u64; 2];
    let mut directions: [BTreeSet<u32>; 2] = [BTreeSet::new(), BTreeSet::new()];
    let mut queued = false;
    let mut arrived_at = None;
    let mut arrivals: Vec<Option<usize>> = vec![None; army.units.len()];
    for tick in 1..=scale.limit {
        trace_tick(&mut engine, &army);
        let grid = nav(&engine).grid().expect("a grid");
        for (k, &h) in army.heroes.iter().enumerate() {
            let graph = nav(&engine).sector_graph("").expect("a sector graph");
            let node = grid
                .node_at(position(&engine, h))
                .expect("the hero on a node");
            let region = graph.region_of(grid, node);
            if hero_regions[k].is_some_and(|r| r != region) {
                region_changes[k] += 1;
            }
            hero_regions[k] = Some(region);
        }
        for members in &army.members {
            for &m in members {
                if Some(m) == lost {
                    continue;
                }
                let p = position(&engine, m);
                assert!(
                    on_grid(&engine, p),
                    "tick {tick}: {m:?} stands on a cell without a node at {p:?}"
                );
            }
        }
        for (k, &u) in army.units.iter().enumerate() {
            let r = route(&engine, u);
            if r.status == GroupRouteStatus::Arrived {
                arrivals[k].get_or_insert(tick);
            }
            queued |= r.status == GroupRouteStatus::Queued;
            for c in &r.chokepoints {
                if c.phase != ChokepointPhase::Ahead
                    && let Some(b) = bridge_of(scale, c.id)
                {
                    directions[b].insert(c.from_end);
                }
            }
        }
        let unit = army.units[gap_unit];
        let gaps = formation_gaps(engine.world(), unit);
        match opened {
            None if lost.is_some() => {
                assert_eq!(gaps.len(), 1, "tick {tick}: the lost member's slot is held");
                opened = Some((tick, gaps[0].1));
            }
            Some((at, stamp)) if tick <= at + HELD_TICKS => {
                assert!(
                    gaps.len() == 1 && gaps[0].1 == stamp,
                    "tick {tick}: the gap opened at {at} still holds: {gaps:?}"
                );
            }
            Some((at, _)) if !filled => {
                filled = gaps.is_empty();
                assert!(
                    filled || tick < at + HELD_TICKS + FILL_WITHIN,
                    "the gap opened at {at} fills within {FILL_WITHIN} ticks of expiring: {gaps:?}"
                );
            }
            _ => {}
        }
        if tick == LOSE_AT {
            let state = formation_state(&engine, unit);
            let front = state.slots[scale.files as usize / 2]
                .member
                .expect("the front rank is full");
            let r = route(&engine, unit);
            assert!(
                r.chokepoints
                    .iter()
                    .all(|c| c.phase == ChokepointPhase::Ahead)
                    && r.status != GroupRouteStatus::Queued,
                "tick {tick}: the unit is still on open ground: {r:?}"
            );
            engine.world_mut().despawn(front).unwrap();
            lost = Some(front);
        }
        if army
            .units
            .iter()
            .all(|&u| route(&engine, u).status == GroupRouteStatus::Arrived)
        {
            arrived_at = Some(tick);
            break;
        }
    }
    let Some(ticks) = arrived_at else {
        let late: Vec<_> = army
            .units
            .iter()
            .map(|&u| route(&engine, u))
            .filter(|r| r.status != GroupRouteStatus::Arrived)
            .collect();
        panic!("every unit arrives within {} ticks: {late:?}", scale.limit);
    };
    assert!(filled, "the held gap filled");
    println!("arrived at tick {ticks}; per unit: {arrivals:?}");
    assert!(
        ticks <= scale.arrive_within,
        "every unit arrives within {} ticks, not {ticks}: {arrivals:?}",
        scale.arrive_within
    );
    for _ in 0..scale.settle {
        engine.advance_live();
    }
    let mut unsettled = Vec::new();
    for (u, members) in army.members.iter().enumerate() {
        for &m in members {
            if Some(m) == lost {
                continue;
            }
            let s: FormationSlot = slot(&engine, m);
            let p = position(&engine, m);
            if s.status != SlotStatus::InSlot || planar(p, s.at) > 1.0 {
                unsettled.push((u, m.index(), s.status, p, s.at));
            }
        }
    }
    assert!(
        unsettled.is_empty(),
        "every member settles in its slot (unit, member, status, at, slot): {unsettled:?}"
    );
    for side in 0..2 {
        let anchor = route(&engine, army.units[army.followers[side]]).anchor;
        let hero = position(&engine, army.heroes[side]);
        assert!(
            planar(anchor, hero) <= FOLLOW_DISTANCE + 1.0,
            "side {side}'s follower ends by its hero: {anchor:?} {hero:?}"
        );
    }
    let units = army.units.len() as u64;
    let plans = nav(&engine).group_plans();
    let windows = nav(&engine).group_windows();
    // Each goal sector change may cost its replan plus one follow escalation (a final window that
    // cannot reach the moved goal). The factor 2 holds empirically for seed 7; it is not guaranteed.
    let bound = units + 2 * (region_changes[0] + region_changes[1]);
    assert!(
        units < plans && plans <= bound,
        "{plans} plans: one per unit, at least one follower replan, at most {bound}"
    );
    // Each route longer than one window refines at least one window after its first; the straight
    // line from start to goal (a follower's: its hero's stop) is a lower bound on the route.
    let config = NavConfig::default();
    let window = (config.group_window_sectors * config.sector_cells) as f32 * config.cell_size;
    let long = scale
        .placements()
        .iter()
        .filter(|p| {
            let end = if p.follower {
                [scale.bridge_x(p.side), 0.0, scale.hero_stop()]
            } else {
                p.goal
            };
            planar(p.start, end) > window
        })
        .count() as u64;
    assert!(
        windows >= long,
        "{windows} windows for {units} units, {long} routes longer than a window"
    );
    for (b, seen) in directions.iter().enumerate() {
        assert_eq!(
            seen.iter().copied().collect::<Vec<_>>(),
            vec![0, 1],
            "bridge {b} carries units both ways"
        );
    }
    assert!(queued, "some unit queues for a bridge");
    Crossing {
        ticks,
        plans,
        windows,
        wall: lap(started),
    }
}

/// The traced window of the check-size parity test.
const PARITY_TICKS: usize = 1500;

#[test]
fn check_scale_crosses_the_river() {
    let c = par::with_threads(1, || cross(&Scale::check()));
    println!(
        "check: arrived at tick {}, {} plans, {} windows, {:?}",
        c.ticks, c.plans, c.windows, c.wall
    );
}

#[test]
fn check_scale_is_thread_and_restore_invariant() {
    let scale = Scale::check();
    let one = par::with_threads(1, || traced(&scale, PARITY_TICKS));
    assert_invariant(&scale, &one, PARITY_TICKS, true);
}

#[test]
fn rejoins_at_scale_do_not_starve_goal_routes() {
    let mut engine = Engine::builder()
        .components(formation::register)
        .nav(NavConfig {
            nx: 128,
            nz: 64,
            max_path_requests_per_tick: 8,
            ..config()
        })
        .system(
            "spatial3d_rebuild",
            spatial3d::rebuild::<Transform, TransformHierarchy>,
        )
        .system("nav_update", nav_update)
        .system("unit_shuttle", unit_shuttle)
        .system("formation_step", formation_step)
        .system("nav_steer", nav_steer)
        .system("mover", mover)
        .build()
        .expect("boots");
    // A wall across at z 30..32 with a 12 m gap at its east end; the members stand south of it,
    // their slots north.
    let floor = block([64.0, -0.5, 32.0], [64.0, 0.5, 32.0]);
    let wall = block([58.0, 1.0, 31.0], [58.0, 1.0, 1.0]);
    engine.load_inline_scene(&scene(&[floor, wall])).unwrap();
    let world = engine.world_mut();
    let mut members = Vec::new();
    for (u, z) in [38.0, 46.0, 54.0, 62.0].into_iter().enumerate() {
        let unit = spawn_at(world, [16.0, 0.0, z]);
        world.insert(unit, Group::default()).unwrap();
        world.insert(unit, crate::formation::block(25)).unwrap();
        for i in 0..50 {
            let n = u * 50 + i;
            let at = [
                4.0 + (n % 40) as f32 * 3.0,
                0.0,
                2.0 + (n / 40) as f32 * 3.0,
            ];
            let id = spawn_at(world, at);
            world
                .insert(
                    id,
                    GroupMember {
                        group: Some(unit),
                        role: 0,
                    },
                )
                .unwrap();
            world.insert(id, member_agent(0.5)).unwrap();
            members.push(id);
        }
    }
    for _ in 0..10 {
        advance_unstranded(&mut engine, &members);
    }
    let world = engine.world_mut();
    let walkers: Vec<EntityId> = (0..24)
        .map(|k| {
            let x = 4.0 + 5.0 * k as f32;
            let id = spawn_at(world, [x, 0.0, 18.0]);
            world.insert(id, member_agent(4.0)).unwrap();
            world
                .insert(
                    id,
                    NavGoal {
                        at: [x, 0.0, 26.0],
                        ..NavGoal::default()
                    },
                )
                .unwrap();
            id
        })
        .collect();
    assert!(walkers[0] > *members.iter().max().unwrap());
    for _ in 0..3 {
        advance_unstranded(&mut engine, &members);
    }
    for &w in &walkers {
        let r = engine.world().get::<NavRoute>(w).unwrap().cloned();
        assert_eq!(
            r.map(|r| r.status),
            Some(NavRouteStatus::Following),
            "{w:?} has a route within 3 ticks"
        );
    }
    for _ in 0..60 {
        advance_unstranded(&mut engine, &members);
    }
}

/// Ticks once and asserts no member stands `Stranded`.
fn advance_unstranded(engine: &mut Engine, members: &[EntityId]) {
    engine.advance_live();
    for &m in members {
        let s = engine.world().get::<FormationSlot>(m).unwrap();
        assert!(
            s.is_none_or(|s| s.status != SlotStatus::Stranded),
            "{m:?} is stranded"
        );
    }
}

/// The traced window of the full-size parity test.
const PARITY_TICKS_FULL: usize = 3000;

#[test]
#[ignore = "release-scale scenario; run explicitly"]
fn full_scale_crosses_and_is_invariant() {
    let scale = Scale::full();
    let c = par::with_threads(1, || cross(&scale));
    println!(
        "full: arrived at tick {}, {} plans, {} windows; crossing {:?}",
        c.ticks, c.plans, c.windows, c.wall
    );
    let started = now();
    let one = par::with_threads(1, || traced(&scale, PARITY_TICKS_FULL));
    assert_invariant(&scale, &one, PARITY_TICKS_FULL, false);
    println!(
        "full: parity and restore over {PARITY_TICKS_FULL} ticks {:?}",
        lap(started)
    );
}
