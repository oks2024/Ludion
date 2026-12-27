//! The engine's host for navigation: [`Nav`], [`NavConfig`] and the [`nav_update`] system, which
//! samples a [`ludion_nav::NavGrid`] from the static physics colliders.
//!
//! A game opts in with `Engine::builder().nav(config)` and schedules
//! `.system("nav_update", nav_update)` before the systems that read the grid. The engine installs a
//! [`Nav`] resource at every world build, empty until the first `nav_update`. The grid and its
//! [`FlowCache`] are derived state: not hashed, not snapshotted. A checkpoint restore keeps the
//! [`Nav`] while the statics (shapes included), layer table and config are unchanged; any other
//! restore gets a fresh one, whose first update re-samples the restored physics.
//!
//! Each column is sampled by physics queries against static colliders only: a down-walk of ray
//! casts finds the floors, an upward ray measures headroom, and a capsule overlap of the agent's
//! radius drops a floor the agent cannot stand on (the grid assumes the source already inflated
//! obstacles by the agent radius). The columns are sampled over [`ludion_core::par`], each a pure
//! function of the physics world and its coordinates, so the grid is identical at any thread count.
//!
//! Point-to-point routing sits beside the shared flow fields: [`nav_path`] and its siblings answer a
//! [`PathRequest`] (A* plus string pulling), and an agent that also carries a `NavGoal` walks a planned
//! `NavRoute` instead of reading a field. The route is hashed sim state; the grid stays derived.
//!
//! Several agent sizes share one world through [`NavConfig::classes`]: one grid, flow cache and link
//! table per [`NavClass`], all derived, built from one shared floor down-walk. A [`NavAgent`], a
//! [`PathRequest`] and a [`NavLink`] pick a class by name; an empty name is the first class.
//!
//! A `NavLink` entity adds a directed edge between two nodes (a ladder, a vault). `nav_update` rebuilds
//! the derived link table every call; routes plan across it, and a walker that reaches a link start stops
//! with `NavRoute.status = at_link` until the game calls [`nav_link_done`]. The engine never moves the body.

use crate::unwind::{fail_point, reset_on_unwind};
use std::cell::RefCell;

use ludion_ai::{AiLevel, AiRate, GroupMember, rate_due};
use ludion_components::nav_route::{NavGoal, NavReplan, NavRoute, NavRouteStatus};
use ludion_components::{
    Formation, FormationSlot, GroupRouteStatus, NavAgent, NavAvoidance, NavBehaviour, NavBlocker,
    NavBlockerMode, NavBlockerShape, NavGroup, NavGroupRoute, NavLink, NavObstacle,
    NavObstacleState, NavSteering, RejoinStall, SlotStatus,
};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::{Trs, sqrt};
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_ecs::{SystemCtx, World};
use ludion_nav::{
    AvoidAgent, AvoidAgent3, AvoidNeighbor, AvoidNeighbor3, CellRect, Chokepoints, Clearance,
    CoarseScratch, ColumnSource, FloorSample, FlowCache, GridParams, NavGrid, NavLinks, NodeId,
    NodeMark, OffMeshLink, OrcaLine, OrcaPlane, PathOptions, PathScratch, PathStatus, RouteScratch,
    SectorGraph, WindowQuery, WindowScratch, avoid_velocity, avoid_velocity_3d,
    avoid_velocity_with, find_path_linked_with, find_path_window, line_exit, nearest_node,
    reachable_within, string_pull_marked, string_pull_window, walkable_line,
};
use ludion_physics::{LayerSet, PhysicsError, PhysicsWorld, QueryFilter, StaticBody, ThrustMotor};
use ludion_renderer::DebugSegment;
use ludion_spatial::spatial3d::{Filter, Handle, Index3d, Neighbor};
use ludion_spatial::{Plane, Shape};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::diagnostics::{offender_key, report_full};
use crate::hierarchy::world_transform;
use crate::nav_blockers::{BlockerTable, build_blockers};
use crate::nav_flyer::{
    LookAhead, behaviour_velocity, from_plane, in_plane, limit_turn, line_in, look_ahead,
    onto_plane,
};
use crate::terrain::TerrainWater;

/// Agents per parallel steering chunk.
const STEER_CHUNK: usize = 64;
/// Goal-route plans per parallel chunk: each is a whole A*, and a tick holds at most
/// `max_path_requests_per_tick` of them.
const ROUTE_PLAN_CHUNK: usize = 1;
/// Floors a column keeps at most (a down-walk stops here).
const MAX_COLUMN_LAYERS: usize = 32;
/// Columns per parallel chunk.
const SAMPLE_CHUNK: usize = 64;
/// Most columns a grid may have.
const MAX_COLUMNS: u64 = 1 << 22;
/// Centres this close are coincident to an avoiding flyer, which then takes the other to be
/// [`COINCIDENT_NUDGE`] away.
const COINCIDENT: f32 = 1e-4;
const COINCIDENT_NUDGE: f32 = 1e-3;

/// One agent size: the grid built for it drops floors it cannot stand on, fit under or wade.
///
/// # Example
/// ```
/// use ludion_engine::NavClass;
///
/// let forklift = NavClass { name: "forklift".into(), radius: 1.0, ..NavClass::default() };
/// assert_eq!(forklift.height, 1.8);
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NavClass {
    /// The name agents, requests and links pick the class by; non-empty and unique.
    pub name: String,
    /// The agent's radius: a floor is dropped where a capsule of this radius collides.
    pub radius: f32,
    /// The agent's height: a floor needs this much headroom.
    pub height: f32,
    /// Largest step up or down on flat ground.
    pub max_step: f32,
    /// Steepest walkable surface, degrees from horizontal.
    pub max_slope_deg: f32,
    /// Deepest terrain water the agent wades, in metres; deeper terrain floors are dropped (default
    /// none: no limit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_water_depth: Option<f32>,
}

impl Default for NavClass {
    fn default() -> Self {
        Self {
            name: String::new(),
            radius: 0.4,
            height: 1.8,
            max_step: 0.4,
            max_slope_deg: 45.0,
            max_water_depth: None,
        }
    }
}

/// Most agent classes a config may define.
const MAX_CLASSES: usize = 8;

/// The grid's extent and the agent it is built for.
///
/// # Example
/// ```
/// use ludion_engine::NavConfig;
///
/// let config = NavConfig { nx: 32, nz: 32, ..NavConfig::default() };
/// assert!(config.validate().is_ok());
/// assert!(NavConfig { nx: 0, ..config }.validate().is_err());
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NavConfig {
    /// World (x, z) of the minimum corner of cell `(0, 0)`.
    pub origin: [f32; 2],
    /// Cell edge length in metres.
    pub cell_size: f32,
    /// Columns along x.
    pub nx: u32,
    /// Columns along z.
    pub nz: u32,
    /// Lowest world height a floor is looked for at.
    pub y_min: f32,
    /// Highest world height sampled (floors and headroom are measured below it).
    pub y_max: f32,
    /// The agent's radius: a floor is dropped where a capsule of this radius collides.
    pub agent_radius: f32,
    /// The agent's height: a floor needs this much headroom.
    pub agent_height: f32,
    /// Largest step up or down on flat ground.
    pub max_step: f32,
    /// Steepest walkable surface, degrees from horizontal.
    pub max_slope_deg: f32,
    /// Deepest terrain water the agent wades, in metres (default none: no limit); ignored when
    /// `classes` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_water_depth: Option<f32>,
    /// How far from its target a flow field reaches, in metres.
    pub flow_radius: f32,
    /// Static-collider layers that are not walkable ground or obstacles (optional; empty by
    /// default). Names come from the scene's `physics.layers`.
    #[schemars(with = "Vec<String>")]
    pub ignore_layers: LayerSet,
    /// Most routes `nav_steer` plans per tick; agents over the cap wait in `planning` until the next
    /// tick (default `8`, at least `1`).
    #[serde(default = "default_max_path_requests")]
    pub max_path_requests_per_tick: u32,
    /// Most group routes `nav_group_step` plans per tick (default `4`, at least `1`).
    #[serde(default = "default_max_group_plans")]
    pub max_group_plans_per_tick: u32,
    /// The coarse layer's sector edge in cells; also the clearance cap (default `32`, `1..=256`).
    #[serde(default = "default_sector_cells")]
    pub sector_cells: u32,
    /// How many sectors one refined group-route window spans (default `3`, at least `1`).
    #[serde(default = "default_group_window_sectors")]
    pub group_window_sectors: u32,
    /// Medial spans narrower than this many metres are chokepoints (default `8.0`, positive).
    #[serde(default = "default_chokepoint_width")]
    pub chokepoint_width: f32,
    /// Extra cost per metre of clearance deficit per cell stepped (default `1.0`, at least `0`): one
    /// metre of deficit costs one cell, so group routes run down corridor centres and prefer wider
    /// bridges without leaving the distance-led choice.
    #[serde(default = "default_deficit_cost")]
    pub deficit_cost: f32,
    /// Agent classes, one grid each (default none: one class named `""` from `agent_radius`,
    /// `agent_height`, `max_step` and `max_slope_deg`, which are ignored when this is set). At most 8.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub classes: Vec<NavClass>,
}

fn default_max_path_requests() -> u32 {
    8
}

fn default_max_group_plans() -> u32 {
    4
}

fn default_sector_cells() -> u32 {
    32
}

fn default_group_window_sectors() -> u32 {
    3
}

fn default_chokepoint_width() -> f32 {
    8.0
}

fn default_deficit_cost() -> f32 {
    1.0
}

impl Default for NavConfig {
    fn default() -> Self {
        Self {
            origin: [0.0, 0.0],
            cell_size: 1.0,
            nx: 64,
            nz: 64,
            y_min: -8.0,
            y_max: 32.0,
            agent_radius: 0.4,
            agent_height: 1.8,
            max_step: 0.4,
            max_slope_deg: 45.0,
            max_water_depth: None,
            flow_radius: 48.0,
            ignore_layers: LayerSet::default(),
            max_path_requests_per_tick: default_max_path_requests(),
            max_group_plans_per_tick: default_max_group_plans(),
            sector_cells: default_sector_cells(),
            group_window_sectors: default_group_window_sectors(),
            chokepoint_width: default_chokepoint_width(),
            deficit_cost: default_deficit_cost(),
            classes: Vec::new(),
        }
    }
}

impl NavConfig {
    /// Checks the config.
    ///
    /// # Errors
    /// `L4032` if a value is not finite, a size or radius is not positive, the grid has no columns
    /// or more than 4194304, `y_min >= y_max`, the slope is outside `(0, 90)`, a layer name is
    /// empty, `max_path_requests_per_tick`, `max_group_plans_per_tick` or `group_window_sectors` is
    /// 0, `sector_cells` is outside `1..=256`, `chokepoint_width` is not a positive finite number,
    /// `deficit_cost` is negative or not finite, `max_water_depth` is set to a negative or
    /// non-finite number, or `classes` has more than 8 entries, an empty or repeated name, or a class
    /// value out of range (paths `/classes/{i}/...`).
    pub fn validate(&self) -> Result<(), Diagnostic> {
        let invalid = invalid_config;
        let legacy = self.classes.is_empty();
        for (i, v) in self.origin.iter().enumerate() {
            if !v.is_finite() {
                return Err(invalid(
                    &format!("/origin/{i}"),
                    format!("nav `origin` component {i} is {v}, not finite"),
                    "use a finite world coordinate",
                ));
            }
        }
        let positive = [
            ("/cell_size", "cell_size", self.cell_size),
            ("/agent_radius", "agent_radius", self.agent_radius),
            ("/agent_height", "agent_height", self.agent_height),
            ("/flow_radius", "flow_radius", self.flow_radius),
        ];
        for (path, name, v) in positive {
            let agent_field = path.starts_with("/agent_");
            if (legacy || !agent_field) && (!v.is_finite() || v <= 0.0) {
                return Err(invalid(
                    path,
                    format!("nav `{name}` is {v}, not a positive finite number"),
                    "use a finite value above zero, in metres",
                ));
            }
        }
        if self.nx == 0 || self.nz == 0 || u64::from(self.nx) * u64::from(self.nz) > MAX_COLUMNS {
            let path = if self.nx == 0 || u64::from(self.nx) > MAX_COLUMNS {
                "/nx"
            } else {
                "/nz"
            };
            return Err(invalid(
                path,
                format!(
                    "nav grid is {} x {} columns, outside 1..={MAX_COLUMNS} columns",
                    self.nx, self.nz
                ),
                "raise `cell_size` or shrink `nx`/`nz`",
            ));
        }
        if !self.y_min.is_finite() || !self.y_max.is_finite() || self.y_min >= self.y_max {
            return Err(invalid(
                "/y_min",
                format!(
                    "nav height range {}..{} is empty or not finite",
                    self.y_min, self.y_max
                ),
                "set `y_min` below `y_max`",
            ));
        }
        if legacy && (!self.max_step.is_finite() || self.max_step < 0.0) {
            return Err(invalid(
                "/max_step",
                format!(
                    "nav `max_step` is {}, not a finite number >= 0",
                    self.max_step
                ),
                "use the tallest step the agent climbs, in metres",
            ));
        }
        if legacy && !(self.max_slope_deg > 0.0 && self.max_slope_deg < 90.0) {
            return Err(invalid(
                "/max_slope_deg",
                format!(
                    "nav `max_slope_deg` is {}, outside (0, 90)",
                    self.max_slope_deg
                ),
                "use the steepest walkable angle in degrees, e.g. 45.0",
            ));
        }
        if legacy && let Some(v) = refused_depth(self.max_water_depth) {
            return Err(invalid(
                "/max_water_depth",
                format!("nav `max_water_depth` is {v}, not a finite number >= 0"),
                WATER_HELP,
            ));
        }
        if let Some(i) = self.ignore_layers.iter().position(str::is_empty) {
            return Err(invalid(
                &format!("/ignore_layers/{i}"),
                "a nav `ignore_layers` name is empty".to_string(),
                "name a layer from the scene's `physics.layers`, or remove the entry",
            ));
        }
        if self.max_path_requests_per_tick == 0 {
            return Err(invalid(
                "/max_path_requests_per_tick",
                "nav `max_path_requests_per_tick` is 0, so no route could ever be planned"
                    .to_string(),
                "use at least 1; the default is 8",
            ));
        }
        if self.max_group_plans_per_tick == 0 {
            return Err(invalid(
                "/max_group_plans_per_tick",
                "nav `max_group_plans_per_tick` is 0, so no group route could ever be planned"
                    .to_string(),
                "use at least 1; the default is 4",
            ));
        }
        if !(1..=256).contains(&self.sector_cells) {
            return Err(invalid(
                "/sector_cells",
                format!(
                    "nav `sector_cells` is {}, outside 1..=256",
                    self.sector_cells
                ),
                "use a sector edge of 1 to 256 cells; the default is 32",
            ));
        }
        if self.group_window_sectors == 0 {
            return Err(invalid(
                "/group_window_sectors",
                "nav `group_window_sectors` is 0, so a group route window spans nothing"
                    .to_string(),
                "use at least 1; the default is 3",
            ));
        }
        if !self.chokepoint_width.is_finite() || self.chokepoint_width <= 0.0 {
            return Err(invalid(
                "/chokepoint_width",
                format!(
                    "nav `chokepoint_width` is {}, not a positive finite number",
                    self.chokepoint_width
                ),
                "use a width above zero, in metres; the default is 8.0",
            ));
        }
        if !self.deficit_cost.is_finite() || self.deficit_cost < 0.0 {
            return Err(invalid(
                "/deficit_cost",
                format!(
                    "nav `deficit_cost` is {}, not a finite number >= 0",
                    self.deficit_cost
                ),
                "use 0 or more; the default is 1.0",
            ));
        }
        if self.classes.len() > MAX_CLASSES {
            return Err(invalid(
                "/classes",
                format!(
                    "nav `classes` has {} entries, more than the {MAX_CLASSES} allowed",
                    self.classes.len()
                ),
                "merge classes of similar size, or drop the ones no agent uses",
            ));
        }
        for (i, class) in self.classes.iter().enumerate() {
            if class.name.is_empty() {
                return Err(invalid(
                    &format!("/classes/{i}/name"),
                    format!("nav class {i} has an empty `name`"),
                    "name the class; agents, requests and links pick it by name",
                ));
            }
            if self.classes[..i].iter().any(|c| c.name == class.name) {
                return Err(invalid(
                    &format!("/classes/{i}/name"),
                    format!("nav class name `{}` is used twice", class.name),
                    "give every class its own name",
                ));
            }
            check_agent(&format!("/classes/{i}/"), class)?;
        }
        Ok(())
    }

    /// The classes grids are built for: `classes`, or the legacy agent fields as one class named `""`.
    pub fn resolved_classes(&self) -> Vec<NavClass> {
        if self.classes.is_empty() {
            vec![NavClass {
                name: String::new(),
                radius: self.agent_radius,
                height: self.agent_height,
                max_step: self.max_step,
                max_slope_deg: self.max_slope_deg,
                max_water_depth: self.max_water_depth,
            }]
        } else {
            self.classes.clone()
        }
    }

    /// The index of the class called `name`; `""` is the first class. `None` for a name no class has.
    pub fn class_index(&self, name: &str) -> Option<usize> {
        if name.is_empty() {
            return Some(0);
        }
        self.classes.iter().position(|c| c.name == name)
    }

    /// The class names, for a diagnostic's help.
    fn class_names(&self) -> String {
        if self.classes.is_empty() {
            "no classes are defined: leave the class empty".to_string()
        } else {
            self.classes
                .iter()
                .map(|c| format!("`{}`", c.name))
                .collect::<Vec<_>>()
                .join(", ")
        }
    }

    fn grid_params(&self, class: &NavClass) -> GridParams {
        GridParams {
            origin: self.origin,
            cell_size: self.cell_size,
            nx: self.nx,
            nz: self.nz,
            agent_height: class.height,
            max_step: class.max_step,
            max_slope_deg: class.max_slope_deg,
        }
    }
}

const WATER_HELP: &str = "use the deepest water the agent wades, in metres, or leave it out";

/// A `max_water_depth` that is set and is not a finite number >= 0.
fn refused_depth(depth: Option<f32>) -> Option<f32> {
    depth.filter(|v| !v.is_finite() || *v < 0.0)
}

fn invalid_config(path: &str, what: String, help: &str) -> Diagnostic {
    Diagnostic::new(code::NAV_CONFIG_INVALID, what)
        .with_path(path)
        .with_help(help)
}

/// Checks a class's numbers; `base` is the pointer prefix, `/classes/{i}/`.
fn check_agent(base: &str, class: &NavClass) -> Result<(), Diagnostic> {
    for (field, v) in [("radius", class.radius), ("height", class.height)] {
        if !v.is_finite() || v <= 0.0 {
            return Err(invalid_config(
                &format!("{base}{field}"),
                format!(
                    "nav class `{}` `{field}` is {v}, not a positive finite number",
                    class.name
                ),
                "use a finite value above zero, in metres",
            ));
        }
    }
    if !class.max_step.is_finite() || class.max_step < 0.0 {
        return Err(invalid_config(
            &format!("{base}max_step"),
            format!(
                "nav class `{}` `max_step` is {}, not a finite number >= 0",
                class.name, class.max_step
            ),
            "use the tallest step the agent climbs, in metres",
        ));
    }
    if !(class.max_slope_deg > 0.0 && class.max_slope_deg < 90.0) {
        return Err(invalid_config(
            &format!("{base}max_slope_deg"),
            format!(
                "nav class `{}` `max_slope_deg` is {}, outside (0, 90)",
                class.name, class.max_slope_deg
            ),
            "use the steepest walkable angle in degrees, e.g. 45.0",
        ));
    }
    if let Some(v) = refused_depth(class.max_water_depth) {
        return Err(invalid_config(
            &format!("{base}max_water_depth"),
            format!(
                "nav class `{}` `max_water_depth` is {v}, not a finite number >= 0",
                class.name
            ),
            WATER_HELP,
        ));
    }
    Ok(())
}

/// The nav resource: config, one grid per agent class once built, and per class the flow-field cache
/// that shares one field per target cell and the off-mesh link table.
///
/// Installed by the engine when the builder is given `.nav(..)`. The unqualified accessors
/// ([`grid`](Nav::grid), [`cache`](Nav::cache), [`links`](Nav::links)) read the **first class**;
/// [`grid_for`](Nav::grid_for) reads a class by name.
pub struct Nav {
    config: NavConfig,
    classes: Vec<NavClass>,
    grids: Vec<NavGrid>,
    caches: Vec<FlowCache>,
    last_statics: Vec<StaticBody>,
    full_rebuild: bool,
    rebuilds: u64,
    cells: Vec<[u32; 2]>,
    tables: Vec<LinkTable>,
    blocker_tables: Vec<BlockerTable>,
    coarse: Vec<Option<Coarse>>,
    coarse_builds: u64,
    /// A departed world's grid and coarse layer per class, adopted by the first coarse build of a class
    /// whose freshly sampled grid has the same content.
    inherited: Vec<Option<(NavGrid, Coarse)>>,
    group_plans: u64,
    group_windows: u64,
    /// `nav_steer`'s goal-route scratch, slot `i` for the tick's job `i`; derived, never carried over.
    route_scratch: Vec<PathScratch>,
}

/// One class's coarse layer for group routes: clearance, the sector graph, chokepoints and the search
/// scratch. Derived from the grid, never hashed or snapshotted; built by [`nav_update`] only while a
/// `NavGroup` exists, and kept current by each layer's own `update` against the grid's stamp.
pub(crate) struct Coarse {
    pub(crate) clearance: Clearance,
    pub(crate) graph: SectorGraph,
    pub(crate) chokepoints: Chokepoints,
    /// The sorted, distinct sectors holding a node of a chokepoint's span; rebuilt with
    /// `chokepoints`.
    pub(crate) span_sectors: Vec<u32>,
    pub(crate) plan: CoarseScratch,
    pub(crate) window: WindowScratch,
}

impl Coarse {
    fn build(grid: &NavGrid, config: &NavConfig) -> Self {
        let clearance = Clearance::compute(grid, config.sector_cells);
        let chokepoints = Chokepoints::compute(grid, &clearance, config.chokepoint_width);
        let graph = SectorGraph::build(grid, config.sector_cells);
        Self {
            span_sectors: span_sectors(grid, &graph, &chokepoints),
            graph,
            clearance,
            chokepoints,
            plan: CoarseScratch::default(),
            window: WindowScratch::default(),
        }
    }

    /// Brings every layer up to date with `grid`; stale chokepoints are updated partially, which
    /// equals a whole compute.
    fn update(&mut self, grid: &NavGrid) {
        self.clearance.update(grid);
        self.graph.update(grid);
        if self.chokepoints.generation() != grid.generation()
            || self.chokepoints.stamp() != grid.stamp()
        {
            self.chokepoints.update(grid, &self.clearance);
            self.span_sectors = span_sectors(grid, &self.graph, &self.chokepoints);
        }
    }

    fn is_current(&self, grid: &NavGrid) -> bool {
        let at =
            |generation: u64, stamp: u64| (generation, stamp) == (grid.generation(), grid.stamp());
        at(self.clearance.generation(), self.clearance.stamp())
            && at(self.graph.generation(), self.graph.stamp())
            && at(self.chokepoints.generation(), self.chokepoints.stamp())
    }
}

/// The sorted, distinct sectors holding a node of a span in `chokepoints`, from the spans' own keys:
/// a key's `cell` is its node's column, so no node is looked up.
pub(crate) fn span_sectors(
    grid: &NavGrid,
    graph: &SectorGraph,
    chokepoints: &Chokepoints,
) -> Vec<u32> {
    let nx = grid.params().nx;
    let mut sectors: Vec<u32> = chokepoints
        .span_keys()
        .map(|k| graph.sector_of_cell(k.cell % nx, k.cell / nx))
        .collect();
    sectors.sort_unstable();
    sectors.dedup();
    sectors
}

/// One enabled `NavLink` as the table holds it; its index in [`LinkTable::entries`] is the edge's tag.
struct LinkEntry {
    entity: EntityId,
    from: NodeId,
    to: NodeId,
    bidirectional: bool,
}

/// The derived off-mesh link table: the search edges and the link entity behind each. Rebuilt by every
/// [`nav_update`]; never hashed or snapshotted.
#[derive(Default)]
struct LinkTable {
    links: NavLinks,
    entries: Vec<LinkEntry>,
}

impl LinkTable {
    /// The lowest link entity whose snapped ends are the nodes under `start` and `end`, in either order
    /// for a bidirectional link.
    fn resolve(&self, grid: &NavGrid, start: [f32; 3], end: [f32; 3]) -> Option<EntityId> {
        let (a, b) = (grid.node_at(start)?, grid.node_at(end)?);
        self.entries
            .iter()
            .find(|e| (e.from, e.to) == (a, b) || (e.bidirectional && (e.to, e.from) == (a, b)))
            .map(|e| e.entity)
    }
}

impl Nav {
    /// A resource with no grid yet; the first [`nav_update`] builds it.
    ///
    /// # Errors
    /// `L4032` if the config is invalid.
    pub fn new(config: NavConfig) -> Result<Self, Diagnostic> {
        config.validate()?;
        let classes = config.resolved_classes();
        Ok(Self {
            caches: classes
                .iter()
                .map(|_| FlowCache::new(config.flow_radius))
                .collect(),
            tables: classes.iter().map(|_| LinkTable::default()).collect(),
            blocker_tables: classes.iter().map(|_| BlockerTable::default()).collect(),
            coarse: classes.iter().map(|_| None).collect(),
            coarse_builds: 0,
            inherited: Vec::new(),
            group_plans: 0,
            group_windows: 0,
            route_scratch: Vec::new(),
            classes,
            config,
            grids: Vec::new(),
            last_statics: Vec::new(),
            full_rebuild: true,
            rebuilds: 0,
            cells: Vec::new(),
        })
    }

    /// The config the grid is built from.
    pub fn config(&self) -> &NavConfig {
        &self.config
    }

    /// The first class's grid, `None` until the first [`nav_update`] with a physics world.
    pub fn grid(&self) -> Option<&NavGrid> {
        self.grids.first()
    }

    /// The grid of the class called `class` (`""` is the first); `None` for an unknown class or before
    /// the first [`nav_update`].
    pub fn grid_for(&self, class: &str) -> Option<&NavGrid> {
        self.grids.get(self.config.class_index(class)?)
    }

    /// The first class's off-mesh edges the last [`nav_update`] built from the enabled `NavLink`s; empty
    /// until then.
    pub fn links(&self) -> &NavLinks {
        &self.tables[0].links
    }

    /// The first class's flow-field cache, read-only: [`FlowCache::get`] answers only for a field already
    /// built.
    pub fn cache(&self) -> &FlowCache {
        &self.caches[0]
    }

    /// The first class's flow-field cache. Borrow the [`grid`](Nav::grid) separately; they are distinct
    /// fields when read through [`parts`](Nav::parts).
    pub fn cache_mut(&mut self) -> &mut FlowCache {
        &mut self.caches[0]
    }

    /// The first class's grid and cache together, so a field can be asked for from the cache against
    /// the grid.
    pub fn parts(&mut self) -> (Option<&NavGrid>, &mut FlowCache) {
        (self.grids.first(), &mut self.caches[0])
    }

    fn split_class(&mut self, i: usize) -> (Option<&NavGrid>, &mut FlowCache, &LinkTable) {
        (self.grids.get(i), &mut self.caches[i], &self.tables[i])
    }

    /// Class `i`'s grid, link table and coarse layer (`None` while no `NavGroup` asked for it), for
    /// member rejoin plans.
    fn member_parts(&mut self, i: usize) -> (Option<&NavGrid>, &LinkTable, Option<&mut Coarse>) {
        (
            self.grids.get(i),
            &self.tables[i],
            self.coarse.get_mut(i).and_then(Option::as_mut),
        )
    }

    /// Replaces the config and schedules a full rebuild at the next [`nav_update`].
    ///
    /// # Errors
    /// `L4032` if the config is invalid; the old config stays.
    pub fn set_config(&mut self, config: NavConfig) -> Result<(), Diagnostic> {
        config.validate()?;
        self.classes = config.resolved_classes();
        let n = self.classes.len();
        self.caches = (0..n).map(|_| FlowCache::new(config.flow_radius)).collect();
        self.grids.truncate(n);
        self.tables.truncate(n);
        self.tables.resize_with(n, LinkTable::default);
        self.blocker_tables.clear();
        self.blocker_tables.resize_with(n, BlockerTable::default);
        self.coarse.clear();
        self.coarse.resize_with(n, || None);
        self.config = config;
        self.full_rebuild = true;
        Ok(())
    }

    /// Asks the next [`nav_update`] to rebuild the whole grid, e.g. after a change the static diff
    /// cannot see (a layer table edit).
    pub fn request_full_rebuild(&mut self) {
        self.full_rebuild = true;
    }

    /// How many times the grid was built or rebuilt. A checkpoint restore that keeps the nav keeps
    /// the count.
    pub fn rebuilds(&self) -> u64 {
        self.rebuilds
    }

    /// How many times a class's coarse layer was built from scratch. A checkpoint restore that
    /// keeps the nav keeps the count.
    pub fn coarse_builds(&self) -> u64 {
        self.coarse_builds
    }

    /// Keeps `departed`'s grids and coarse layers for the first [`nav_update`] to adopt where the freshly
    /// sampled grid has the same content; a no-op once grids exist or when the configs differ.
    pub(crate) fn inherit(&mut self, departed: Nav) {
        if !self.grids.is_empty() || departed.config != self.config {
            return;
        }
        let mut grids = departed.grids.into_iter();
        self.inherited = departed
            .coarse
            .into_iter()
            .map(|coarse| grids.next().zip(coarse))
            .collect();
    }

    /// This nav with the scratch that is never carried over cleared, for a world that keeps it.
    pub(crate) fn carried(mut self) -> Self {
        self.route_scratch.clear();
        self.inherited.clear();
        self
    }

    /// Drops everything built from the world, so the next [`nav_update`] builds it whole: for a
    /// panic that left part of it written.
    fn drop_derived(&mut self) {
        let n = self.classes.len();
        let radius = self.config.flow_radius;
        self.grids.clear();
        self.last_statics.clear();
        self.cells.clear();
        self.caches = (0..n).map(|_| FlowCache::new(radius)).collect();
        self.tables = (0..n).map(|_| LinkTable::default()).collect();
        self.blocker_tables = (0..n).map(|_| BlockerTable::default()).collect();
        self.coarse = (0..n).map(|_| None).collect();
        self.inherited.clear();
        self.route_scratch.clear();
        self.full_rebuild = true;
    }

    /// Empties the search scratch, which a panic may have left in the middle of a search.
    pub(crate) fn clear_scratch(&mut self) {
        self.route_scratch.clear();
        for coarse in self.coarse.iter_mut().flatten() {
            coarse.plan = CoarseScratch::default();
            coarse.window = WindowScratch::default();
        }
    }

    /// The sector graph of the class called `class` (`""` is the first); `None` for an unknown class or
    /// while no `NavGroup` has asked for that class's coarse layer.
    pub fn sector_graph(&self, class: &str) -> Option<&SectorGraph> {
        self.coarse
            .get(self.config.class_index(class)?)?
            .as_ref()
            .map(|c| &c.graph)
    }

    /// How many coarse group-route searches `nav_group_step` has run. A checkpoint restore that
    /// keeps the nav keeps the count.
    pub fn group_plans(&self) -> u64 {
        self.group_plans
    }

    /// How many group-route windows `nav_group_step` has refined. A checkpoint restore that keeps
    /// the nav keeps the count.
    pub fn group_windows(&self) -> u64 {
        self.group_windows
    }

    /// Class `class`'s grid, for readers that share `Nav` across threads.
    pub(crate) fn class_grid(&self, class: usize) -> Option<&NavGrid> {
        self.grids.get(class)
    }

    /// Class `class`'s grid and coarse layer, when both exist.
    pub(crate) fn group_layer(&mut self, class: usize) -> Option<(&NavGrid, &mut Coarse)> {
        Some((
            self.grids.get(class)?,
            self.coarse.get_mut(class)?.as_mut()?,
        ))
    }

    /// The class index of a class name (`""` is the first).
    pub(crate) fn class_of(&self, name: &str) -> Option<usize> {
        self.config.class_index(name)
    }

    /// The `interact` blocker entity behind stop tag `tag` on class `class`'s grid.
    pub(crate) fn blocker_entity(&self, class: usize, tag: u32) -> Option<EntityId> {
        self.blocker_tables
            .get(class)?
            .entries
            .get(tag as usize)
            .copied()
    }

    /// Counts a coarse group-route search.
    pub(crate) fn count_group_plan(&mut self) {
        self.group_plans += 1;
    }

    /// Counts a group-route window refinement.
    pub(crate) fn count_group_window(&mut self) {
        self.group_windows += 1;
    }
}

/// The nav class a `NavGroup` unit routes as: that of its first `GroupMember` (ascending) with a
/// [`NavAgent`]; `0` when it has none or names an unknown class.
pub(crate) fn group_class(world: &mut World, nav: &Nav, unit: EntityId) -> usize {
    world
        .query_ids::<(&GroupMember, &NavAgent)>()
        .filter(|(_, (member, _))| member.group == Some(unit))
        .min_by_key(|(id, _)| *id)
        .and_then(|(_, (_, agent))| nav.class_of(&agent.class))
        .unwrap_or(0)
}

/// Builds or updates the coarse layer of every class a `NavGroup` unit routes as, after the grids and
/// their overlays are final for this tick, so each layer updates once against the final grid.
fn update_coarse(world: &mut World, nav: &mut Nav) {
    if world.component_count::<NavGroup>() == 0 || nav.grids.len() != nav.classes.len() {
        return;
    }
    let units: Vec<EntityId> = world
        .query_ids::<(&NavGroup,)>()
        .map(|(unit, _)| unit)
        .collect();
    let mut demanded: Vec<usize> = units
        .into_iter()
        .map(|unit| group_class(world, nav, unit))
        .collect();
    demanded.sort_unstable();
    demanded.dedup();
    let Nav {
        config,
        grids,
        coarse,
        coarse_builds,
        inherited,
        ..
    } = nav;
    for class in demanded {
        match &mut coarse[class] {
            Some(layer) => layer.update(&grids[class]),
            slot @ None => match inherited.get_mut(class).and_then(Option::take) {
                Some((old_grid, old_coarse))
                    if old_coarse.is_current(&old_grid) && old_grid.same_content(&grids[class]) =>
                {
                    grids[class] = old_grid;
                    *slot = Some(old_coarse);
                }
                _ => {
                    *slot = Some(Coarse::build(&grids[class], config));
                    *coarse_builds += 1;
                }
            },
        }
        let grid = &grids[class];
        debug_assert!(
            coarse[class].as_ref().is_some_and(|c| c.is_current(grid)),
            "a coarse layer stands at the grid's generation and stamp after its update"
        );
    }
}

/// A column source over a pre-sampled rectangle of columns (one per class).
struct Presampled {
    min: [u32; 2],
    width: u32,
    columns: Vec<Vec<FloorSample>>,
}

impl ColumnSource for Presampled {
    fn column(&self, i: u32, j: u32, _center: [f32; 2], out: &mut Vec<FloorSample>) {
        let (di, dj) = (i.wrapping_sub(self.min[0]), j.wrapping_sub(self.min[1]));
        if di < self.width
            && let Some(samples) = self.columns.get((dj * self.width + di) as usize)
        {
            out.extend_from_slice(samples);
        }
    }
}

fn eps(y: f32) -> f32 {
    1e-3 * y.abs().max(1.0)
}

/// Samples the floors of the column centred on `(x, z)`, one list per class: the down-walk and the headroom
/// ray are shared, the water limit, the capsule overlap and the height derive are the class's own.
fn sample_column(
    physics: &PhysicsWorld,
    filter: &QueryFilter,
    config: &NavConfig,
    classes: &[NavClass],
    water: Option<&TerrainWater>,
    x: f32,
    z: f32,
) -> Result<Vec<Vec<FloorSample>>, PhysicsError> {
    let mut out: Vec<Vec<FloorSample>> = classes.iter().map(|_| Vec::new()).collect();
    let mut origin = config.y_max;
    for _ in 0..MAX_COLUMN_LAYERS {
        let reach = origin - config.y_min;
        if reach < 0.0 {
            break;
        }
        let hits = physics.ray_cast([x, origin, z], [0.0, -1.0, 0.0], reach, filter)?;
        // A zero distance is a solid containing the origin: not a surface to stand on.
        let Some(hit) = hits.iter().find(|h| h.distance > 0.0) else {
            break;
        };
        let y = hit.point[1];
        origin = y - eps(y);
        let mut normal = hit.normal;
        if normal == [0.0; 3] {
            continue;
        }
        if normal[1] < 0.0 {
            normal = normal.map(|c| -c);
        }
        let up = physics.ray_cast(
            [x, y + eps(y), z],
            [0.0, 1.0, 0.0],
            (config.y_max - y).max(0.0),
            filter,
        )?;
        let headroom = up.first().map_or(f32::INFINITY, |h| h.distance);
        // Only the terrain's own floors are under its water: a deck above it is another body.
        let depth = water
            .filter(|water| water.entity == hit.entity)
            .map(|water| water.depth_at(x, z));
        for (class, floors) in classes.iter().zip(&mut out) {
            if depth
                .zip(class.max_water_depth)
                .is_some_and(|(depth, limit)| depth > limit)
            {
                continue;
            }
            let bottom = y + class.max_step;
            let top = (bottom + 2.0 * class.radius).max(y + class.height);
            let shape = Shape::Capsule {
                half_height: ((top - bottom) * 0.5 - class.radius).max(1e-4),
                radius: class.radius,
            };
            let centre = [x, (top + bottom) * 0.5, z];
            if !physics
                .overlap(&shape, centre, [0.0, 0.0, 0.0, 1.0], filter)?
                .is_empty()
            {
                continue;
            }
            floors.push(FloorSample {
                y,
                normal,
                headroom,
            });
        }
    }
    Ok(out)
}

/// Samples every cell in `cells` in parallel, in cell order; one [`Presampled`] per class.
#[allow(clippy::too_many_arguments)]
fn presample(
    physics: &PhysicsWorld,
    filter: &QueryFilter,
    config: &NavConfig,
    classes: &[NavClass],
    water: Option<&TerrainWater>,
    cells: &[[u32; 2]],
    min: [u32; 2],
    width: u32,
) -> Result<Vec<Presampled>, PhysicsError> {
    let chunks = par::par_map_chunks(cells, SAMPLE_CHUNK, |_, chunk| {
        chunk
            .iter()
            .map(|&[i, j]| {
                let x = config.origin[0] + (i as f32 + 0.5) * config.cell_size;
                let z = config.origin[1] + (j as f32 + 0.5) * config.cell_size;
                sample_column(physics, filter, config, classes, water, x, z)
            })
            .collect::<Result<Vec<_>, _>>()
    });
    let mut sources: Vec<Presampled> = classes
        .iter()
        .map(|_| Presampled {
            min,
            width,
            columns: Vec::with_capacity(cells.len()),
        })
        .collect();
    for chunk in chunks {
        for column in chunk? {
            for (source, floors) in sources.iter_mut().zip(column) {
                source.columns.push(floors);
            }
        }
    }
    Ok(sources)
}

/// The inclusive cell rectangle the statics that differ between `old` and `new` can affect, or
/// `None` when nothing differs or the change lies off the grid. Both lists are sorted by entity. `radius`
/// is the widest class radius.
fn dirty_rect(
    old: &[StaticBody],
    new: &[StaticBody],
    config: &NavConfig,
    radius: f32,
) -> Option<([u32; 2], [u32; 2])> {
    let mut lo = [f32::INFINITY; 2];
    let mut hi = [f32::NEG_INFINITY; 2];
    let mut dirty = false;
    let mut add = |b: &StaticBody| {
        dirty = true;
        lo = [lo[0].min(b.min[0]), lo[1].min(b.min[2])];
        hi = [hi[0].max(b.max[0]), hi[1].max(b.max[2])];
    };
    let (mut a, mut b) = (0, 0);
    while a < old.len() || b < new.len() {
        match (old.get(a), new.get(b)) {
            (Some(o), Some(n)) if o.entity == n.entity => {
                if o.min != n.min || o.max != n.max || o.revision != n.revision {
                    add(o);
                    add(n);
                }
                a += 1;
                b += 1;
            }
            (Some(o), Some(n)) if o.entity < n.entity => {
                add(o);
                a += 1;
            }
            (Some(_), Some(n)) => {
                add(n);
                b += 1;
            }
            (Some(o), None) => {
                add(o);
                a += 1;
            }
            (None, Some(n)) => {
                add(n);
                b += 1;
            }
            (None, None) => break,
        }
    }
    if !dirty {
        return None;
    }
    let pad = radius + config.cell_size;
    let cell = |v: f32, axis: usize, n: u32| {
        ((v - config.origin[axis]) / config.cell_size)
            .floor()
            .clamp(-1.0, n as f32)
    };
    let (i0, i1) = (
        cell(lo[0] - pad, 0, config.nx),
        cell(hi[0] + pad, 0, config.nx),
    );
    let (j0, j1) = (
        cell(lo[1] - pad, 1, config.nz),
        cell(hi[1] + pad, 1, config.nz),
    );
    if i1 < 0.0 || j1 < 0.0 || i0 >= config.nx as f32 || j0 >= config.nz as f32 {
        return None;
    }
    Some((
        [i0.max(0.0) as u32, j0.max(0.0) as u32],
        [
            (i1 as u32).min(config.nx - 1),
            (j1 as u32).min(config.nz - 1),
        ],
    ))
}

/// Keeps the [`Nav`] grid current: a full build the first time (and after a config change or
/// [`Nav::request_full_rebuild`]), then one region rebuild per tick over the columns a static
/// collider that was added, removed, moved or edited can reach. A tick with no static change does no
/// work. A no-op in a game that configured no nav.
///
/// **Schedule it before the systems that read the grid.** It reads the physics state of the last
/// completed step (the physics systems run after the game's), so a static spawned at tick N shows in
/// the grid from tick N+1. Only static colliders are sampled and diffed, so kinematic and rigid
/// bodies, character motors included, never shape the grid. A bad layer name reports `L4032` once and
/// keeps the old grid.
///
/// # Example
/// ```
/// use ludion_engine::{Engine, NavConfig, nav_update};
///
/// let engine = Engine::builder()
///     .nav(NavConfig::default())
///     .system("nav_update", nav_update)
///     .build()
///     .unwrap();
/// # let _ = engine;
/// ```
pub fn nav_update(world: &mut World, _ctx: &SystemCtx) {
    run(world, false);
}

/// `nav_update`'s body for the built-in hosts, which extract over a world no schedule ticks: before
/// the first tick the grid samples the physics the scene's load primed, as a tick-0 cast does.
pub(crate) fn refresh(world: &mut World) {
    run(world, true);
}

fn run(world: &mut World, primed: bool) {
    let built = world.resource_scope(|world, nav: &mut Option<Nav>| {
        let nav = nav.as_mut()?;
        Some(reset_on_unwind(nav, Nav::drop_derived, |nav| {
            build(world, nav, primed)
        }))
    });
    let Some((unsnapped, unknown, unknown_blockers, names, outcome)) = built else {
        return;
    };
    report_build(world, unsnapped, unknown, unknown_blockers, names, outcome);
}

/// What one [`build`] has to report: links that snap to nothing, unknown classes of links and of
/// blockers, the class names, and whether sampling failed.
type Built = (
    Vec<Unsnapped>,
    Vec<UnknownClass>,
    Vec<UnknownClass>,
    String,
    Result<(), PhysicsError>,
);

/// Brings the grids and everything on them up to this tick.
fn build(world: &mut World, nav: &mut Nav, primed: bool) -> Built {
    let physics = if primed {
        crate::ground_marker_clip::physics_of(world)
    } else {
        world.resource::<PhysicsWorld>()
    };
    let limited = nav.classes.iter().any(|c| c.max_water_depth.is_some());
    let water = limited.then(|| TerrainWater::of(world)).flatten();
    let outcome = match physics {
        Some(physics) => update(nav, physics, water.as_ref()),
        None => Ok(()),
    };
    let (unsnapped, unknown, unknown_blockers) =
        if !nav.grids.is_empty() && nav.grids.len() == nav.classes.len() {
            let (overlays, blocker_tables, unknown_blockers) =
                build_blockers(world, &nav.grids, &nav.classes);
            for (grid, overlay) in nav.grids.iter_mut().zip(overlays) {
                grid.set_overlay(overlay);
            }
            nav.blocker_tables = blocker_tables;
            let (tables, unsnapped, unknown) = build_links(world, &nav.grids, &nav.classes);
            nav.tables = tables;
            update_coarse(world, nav);
            nav.inherited.clear();
            (unsnapped, unknown, unknown_blockers)
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
    let names = nav.config.class_names();
    (unsnapped, unknown, unknown_blockers, names, outcome)
}

fn report_build(
    world: &mut World,
    unsnapped: Vec<Unsnapped>,
    unknown: Vec<UnknownClass>,
    unknown_blockers: Vec<UnknownClass>,
    names: String,
    outcome: Result<(), PhysicsError>,
) {
    for (entity, index, name) in unknown {
        let key = format!("{}/classes/{index}", offender_key(world, entity));
        report_full(
            world,
            key,
            Diagnostic::new(
                code::NAV_CLASS_UNKNOWN,
                format!("the `NavLink` `classes` entry `{name}` is not a nav class, so it permits nothing"),
            )
            .with_path(format!("/components/NavLink/classes/{index}"))
            .with_help(format!("use one of: {names}; `ludion explain L4147`")),
        );
    }
    for (entity, index, name) in unknown_blockers {
        let key = format!("{}/blocker/classes/{index}", offender_key(world, entity));
        report_full(
            world,
            key,
            Diagnostic::new(
                code::NAV_CLASS_UNKNOWN,
                format!("the `NavBlocker` `classes` entry `{name}` is not a nav class, so it applies to nothing"),
            )
            .with_path(format!("/components/NavBlocker/classes/{index}"))
            .with_help(format!("use one of: {names}; `ludion explain L4147`")),
        );
    }
    for (entity, end, nearest) in unsnapped {
        let help = match nearest {
            Some(d) => format!(
                "the nearest walkable node is {d:.2} m away: move the `{end}` end onto walkable ground or raise `snap_radius`"
            ),
            None => format!("no walkable node is near: move the `{end}` end onto walkable ground"),
        };
        let key = offender_key(world, entity);
        report_full(
            world,
            key,
            Diagnostic::new(
                code::NAV_LINK_UNSNAPPED,
                format!("the `{end}` end of a `NavLink` snaps to no walkable node, so the link is left out"),
            )
            .with_path(format!("/components/NavLink/{end}"))
            .with_help(help),
        );
    }
    if let Err(error) = outcome {
        report_full(
            world,
            "ignore_layers",
            Diagnostic::new(
                code::NAV_CONFIG_INVALID,
                format!("nav sampling failed: {error}"),
            )
            .with_path("/ignore_layers")
            .with_help("name layers declared in the scene's `physics.layers`"),
        );
    }
}

/// A link end that snapped to nothing: its entity, `"from"` or `"to"`, and the nearest node's distance.
type Unsnapped = (EntityId, &'static str, Option<f32>);

/// A `NavLink` `classes` entry no class has: the link entity, the entry's index and its text.
type UnknownClass = (EntityId, usize, String);

/// Whether `link` serves `class`: an empty `classes` list serves every class, else the class must be named.
fn link_serves(link: &NavLink, class: &NavClass) -> bool {
    link.classes.is_empty() || link.classes.contains(&class.name)
}

/// The node of `grid` a posed link end `p` snaps to within `snap_radius`; a non-finite end snaps to nothing.
fn snap_link_end(grid: &NavGrid, p: [f32; 3], snap_radius: f32) -> Option<NodeId> {
    if p.iter().all(|c| c.is_finite()) {
        nearest_node(grid, p, snap_radius)
    } else {
        None
    }
}

/// The link tables from the enabled `NavLink`s, ascending by entity, one per class: each end snapped to the
/// class's grid, a link left out of a class its `classes` does not permit or where an end does not snap.
/// Also the ends that snapped on no permitted class as `(entity, "from" | "to", nearest node distance on
/// the first class's grid)`, and the `classes` entries naming no class.
fn build_links(
    world: &mut World,
    grids: &[NavGrid],
    classes: &[NavClass],
) -> (Vec<LinkTable>, Vec<Unsnapped>, Vec<UnknownClass>) {
    let mut found: Vec<(EntityId, NavLink)> = world
        .query_ids::<(&NavLink,)>()
        .map(|(id, (link,))| (id, link.clone()))
        .collect();
    found.sort_by_key(|(id, _)| *id);
    let mut tables: Vec<LinkTable> = grids.iter().map(|_| LinkTable::default()).collect();
    let mut edges: Vec<Vec<OffMeshLink>> = grids.iter().map(|_| Vec::new()).collect();
    let mut unsnapped = Vec::new();
    let mut unknown = Vec::new();
    for (entity, link) in found.into_iter().filter(|(_, l)| l.enabled) {
        let affine = crate::hierarchy::world_affine(world, entity);
        let posed = |p: [f32; 3]| affine.as_ref().map_or(p, |a| a.transform_point(p));
        for (i, name) in link.classes.iter().enumerate() {
            if !classes.iter().any(|c| c.name == *name) {
                unknown.push((entity, i, name.clone()));
            }
        }
        let ends = [posed(link.from), posed(link.to)];
        let mut permitted = false;
        let mut end_snapped = [false; 2];
        for (k, grid) in grids.iter().enumerate() {
            if !link_serves(&link, &classes[k]) {
                continue;
            }
            permitted = true;
            let (from, to) = (
                snap_link_end(grid, ends[0], link.snap_radius),
                snap_link_end(grid, ends[1], link.snap_radius),
            );
            end_snapped[0] |= from.is_some();
            end_snapped[1] |= to.is_some();
            let (Some(from), Some(to)) = (from, to) else {
                continue;
            };
            let (a, b) = (grid.node_pos(from), grid.node_pos(to));
            let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let table = &mut tables[k];
            edges[k].push(OffMeshLink {
                from,
                to,
                cost: sqrt(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]) + link.cost,
                bidirectional: link.bidirectional,
                tag: table.entries.len() as u32,
            });
            table.entries.push(LinkEntry {
                entity,
                from,
                to,
                bidirectional: link.bidirectional,
            });
        }
        if !permitted {
            continue;
        }
        for (end, p, snapped) in [
            ("from", ends[0], end_snapped[0]),
            ("to", ends[1], end_snapped[1]),
        ] {
            if snapped {
                continue;
            }
            let wide = if p.iter().all(|c| c.is_finite()) {
                nearest_node(&grids[0], p, 1.0e6)
            } else {
                None
            };
            let distance = wide.map(|n| {
                let q = grids[0].node_pos(n);
                let d = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
                sqrt(d[0] * d[0] + d[1] * d[1] + d[2] * d[2])
            });
            unsnapped.push((entity, end, distance));
        }
    }
    for (table, edges) in tables.iter_mut().zip(edges) {
        table.links = NavLinks::new(edges);
    }
    (tables, unsnapped, unknown)
}

fn update(
    nav: &mut Nav,
    physics: &PhysicsWorld,
    water: Option<&TerrainWater>,
) -> Result<(), PhysicsError> {
    let mut statics: Vec<StaticBody> = physics.static_bodies().collect();
    statics.sort_by_key(|s| s.entity);
    let config = nav.config.clone();
    let classes = nav.classes.clone();
    let radius = classes.iter().map(|c| c.radius).fold(0.0, f32::max);
    let filter = QueryFilter::new()
        .only_fixed()
        .ignore_set(&config.ignore_layers);
    let full = nav.full_rebuild || nav.grids.len() != classes.len();
    let (min, max) = if full {
        ([0, 0], [config.nx - 1, config.nz - 1])
    } else if let Some(rect) = dirty_rect(&nav.last_statics, &statics, &config, radius) {
        rect
    } else {
        nav.last_statics = statics;
        return Ok(());
    };
    let width = max[0] - min[0] + 1;
    nav.cells.clear();
    for j in min[1]..=max[1] {
        for i in min[0]..=max[0] {
            nav.cells.push([i, j]);
        }
    }
    let sources = presample(
        physics, &filter, &config, &classes, water, &nav.cells, min, width,
    )?;
    if full {
        nav.grids = classes
            .iter()
            .zip(&sources)
            .map(|(class, source)| NavGrid::build(config.grid_params(class), source))
            .collect();
        // A fresh grid restarts its generation, which would pass off stale fields as current.
        nav.caches = classes
            .iter()
            .map(|_| FlowCache::new(config.flow_radius))
            .collect();
    } else {
        for (grid, source) in nav.grids.iter_mut().zip(&sources) {
            grid.rebuild_region(source, min, max);
        }
    }
    fail_point("nav_update");
    nav.last_statics = statics;
    nav.full_rebuild = false;
    nav.rebuilds += 1;
    Ok(())
}

/// A point-to-point path request for [`nav_path`]. Build it with [`PathRequest::new`] and override
/// fields with struct-update syntax, so later fields stay additive.
///
/// # Example
/// ```
/// use ludion_engine::PathRequest;
///
/// let req = PathRequest { max_cost: 40.0, ..PathRequest::new([0.0, 0.0, 0.0], [9.0, 0.0, 3.0]) };
/// assert!(req.partial && req.snap_radius == 1.0 && req.class.is_empty());
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct PathRequest {
    /// World start; snapped to the nearest walkable node within `snap_radius`.
    pub from: [f32; 3],
    /// World goal; snapped the same way.
    pub to: [f32; 3],
    /// No node past this path cost is expanded (default infinite).
    pub max_cost: f32,
    /// Stop after this many node expansions, at least 1 (default 20000).
    pub max_expanded: u32,
    /// On a goal that cannot be reached, return the path to the reachable node nearest to it instead
    /// of [`PathStatus::Unreachable`] (default `true`).
    pub partial: bool,
    /// How far, in metres, an end off the walkable grid may snap to a node (default `1`).
    pub snap_radius: f32,
    /// The `NavConfig.classes` entry to plan for; empty is the first class (default empty).
    pub class: String,
}

impl PathRequest {
    /// A request from `from` to `to` with every limit at its default.
    pub fn new(from: [f32; 3], to: [f32; 3]) -> Self {
        let opts = PathOptions::default();
        Self {
            from,
            to,
            max_cost: opts.max_cost,
            max_expanded: opts.max_expanded,
            partial: opts.partial,
            snap_radius: 1.0,
            class: String::new(),
        }
    }
}

/// The answer to a [`PathRequest`].
#[derive(Clone, Debug, PartialEq)]
pub struct NavPath {
    /// Whether the goal was reached, only approached, or not at all.
    pub status: PathStatus,
    /// Path length in metres along the grid links; infinite when unreachable.
    pub cost: f32,
    /// The string-pulled route, start first; empty when unreachable. A complete route ends at the goal's
    /// own x and z when the goal lies on a walkable cell, else at the node it snapped to.
    pub waypoints: Vec<[f32; 3]>,
    /// Nodes the search expanded.
    pub expanded: u32,
    /// Waypoint indices where a `NavLink` traversal starts: waypoint `i` is the link start, `i + 1` its end.
    pub links: Vec<u32>,
    /// Waypoint indices whose next leg enters an `interact` `NavBlocker` region: a routed walker stops there.
    pub blockers: Vec<u32>,
}

impl NavPath {
    fn unreachable(expanded: u32) -> Self {
        Self {
            status: PathStatus::Unreachable,
            cost: f32::INFINITY,
            waypoints: Vec::new(),
            expanded,
            links: Vec::new(),
            blockers: Vec::new(),
        }
    }
}

/// The grid and link table of `class`: `L4140` before the grids exist, `L4147` for an unknown class.
fn nav_class<'a>(
    world: &'a World,
    class: &str,
) -> Result<(&'a NavGrid, &'a LinkTable), Diagnostic> {
    let nav = world
        .resource::<Nav>()
        .filter(|nav| !nav.grids.is_empty())
        .ok_or_else(|| {
            Diagnostic::new(
                code::NAV_NOT_READY,
                "a navigation query ran before the nav grid exists",
            )
            .with_help("opt in with `Engine::builder().nav(NavConfig::default())` and run `nav_update` before querying")
        })?;
    let index = nav
        .config
        .class_index(class)
        .filter(|&i| i < nav.grids.len())
        .ok_or_else(|| {
            Diagnostic::new(
                code::NAV_CLASS_UNKNOWN,
                format!("navigation class `{class}` is not defined"),
            )
            .with_path("/class")
            .with_help(format!(
                "use one of: {}; `ludion explain L4147`",
                nav.config.class_names()
            ))
        })?;
    Ok((&nav.grids[index], &nav.tables[index]))
}

/// The grid and links route queries search: `None` before the grids exist, the list of class names
/// for an unknown `class`, empty when the config defines none.
fn route_grid<'a>(
    world: &'a World,
    class: &str,
) -> Result<Option<(&'a NavGrid, &'a LinkTable)>, String> {
    match nav_class(world, class) {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.code == code::NAV_NOT_READY => Ok(None),
        Err(_) => Err(world
            .resource::<Nav>()
            .filter(|nav| !nav.config.classes.is_empty())
            .map_or_else(String::new, |nav| nav.config.class_names())),
    }
}

/// The cell size of the `class` grid, with [`route_costs`]' `None` and error.
pub(crate) fn route_cell_size(world: &World, class: &str) -> Result<Option<f32>, String> {
    Ok(route_grid(world, class)?.map(|(grid, _)| grid.params().cell_size))
}

thread_local! {
    // Safe on a deterministic path: a search reads only what it stamped itself, so its answer depends on
    // neither the thread nor what the scratch held. Per thread, because queries only take `&World`.
    static ROUTE_SCRATCH: RefCell<RouteScratch> = RefCell::new(RouteScratch::default());
}

/// How many nodes the last route search of the cover queries settled on this thread.
#[doc(hidden)]
pub fn route_search_settled() -> u32 {
    ROUTE_SCRATCH.with(|scratch| scratch.borrow().settled())
}

/// The route costs from `from` to each point of `to` along the `class` grid ([`ludion_nav::route_costs`],
/// with its `need`), ends snapping within one metre as [`nav_path`]'s do; a point with no node, or not
/// reached when the search stops, is `INFINITY`. `None` before the grids exist, the list of class names
/// for an unknown `class`.
pub(crate) fn route_costs(
    world: &World,
    class: &str,
    from: [f32; 3],
    to: &[[f32; 3]],
    need: usize,
    max_cost: f32,
) -> Result<Option<Vec<f32>>, String> {
    let Some((grid, table)) = route_grid(world, class)? else {
        return Ok(None);
    };
    let snap = |p: [f32; 3]| nearest_node(grid, p, 1.0);
    let Some(start) = snap(from) else {
        return Ok(Some(vec![f32::INFINITY; to.len()]));
    };
    let ends: Vec<Option<NodeId>> = to.iter().map(|&p| snap(p)).collect();
    // A point with no node has no route: left out, it never holds the search open.
    let goals: Vec<NodeId> = ends.iter().flatten().copied().collect();
    let search = |scratch: &mut RouteScratch| {
        ludion_nav::route_costs(grid, &table.links, start, &goals, need, max_cost, scratch)
    };
    let mut costs = ROUTE_SCRATCH
        .with(|scratch| match scratch.try_borrow_mut() {
            Ok(mut scratch) => search(&mut scratch),
            Err(_) => search(&mut RouteScratch::default()),
        })
        .into_iter();
    Ok(Some(
        ends.iter()
            .map(|end| end.and_then(|_| costs.next()).unwrap_or(f32::INFINITY))
            .collect(),
    ))
}

fn bad_request(path: &str, what: String, help: &str) -> Diagnostic {
    Diagnostic::new(code::NAV_PATH_REQUEST_INVALID, what)
        .with_path(path)
        .with_help(help)
}

fn check_point(name: &str, p: [f32; 3]) -> Result<(), Diagnostic> {
    match p.iter().position(|c| !c.is_finite()) {
        Some(i) => Err(bad_request(
            &format!("/{name}/{i}"),
            format!("navigation `{name}` component {i} is {}, not finite", p[i]),
            "pass finite world coordinates",
        )),
        None => Ok(()),
    }
}

fn check_radius(name: &str, v: f32) -> Result<(), Diagnostic> {
    if v.is_finite() && v >= 0.0 {
        Ok(())
    } else {
        Err(bad_request(
            &format!("/{name}"),
            format!("navigation `{name}` is {v}, not a finite number >= 0"),
            "use a distance in metres, 0 or more",
        ))
    }
}

fn check_request(req: &PathRequest) -> Result<(), Diagnostic> {
    check_point("from", req.from)?;
    check_point("to", req.to)?;
    check_radius("snap_radius", req.snap_radius)?;
    if req.max_cost.is_nan() || req.max_cost < 0.0 {
        return Err(bad_request(
            "/max_cost",
            format!(
                "navigation `max_cost` is {}, not a number >= 0",
                req.max_cost
            ),
            "use a cost in metres, or leave it infinite",
        ));
    }
    if req.max_expanded == 0 {
        return Err(bad_request(
            "/max_expanded",
            "navigation `max_expanded` is 0, so the search could not start".to_string(),
            "use at least 1; the default is 20000",
        ));
    }
    Ok(())
}

/// The walkable point for `p` on `node`: `p`'s own x and z when `p` lies in the node's column, else the
/// node's position (a point that snapped to a neighbouring cell).
fn project(grid: &NavGrid, p: [f32; 3], node: NodeId) -> [f32; 3] {
    let at = grid.node_pos(node);
    if grid.cell_of(p) == grid.cell_of(at) {
        [p[0], at[1], p[2]]
    } else {
        at
    }
}

/// Plans `req` over `grid`: the one planner `nav_path` and routed steering share.
fn plan(
    grid: &NavGrid,
    table: &LinkTable,
    req: &PathRequest,
    project_start: bool,
    scratch: &mut PathScratch,
) -> NavPath {
    let (Some(start), Some(goal)) = (
        nearest_node(grid, req.from, req.snap_radius),
        nearest_node(grid, req.to, req.snap_radius),
    ) else {
        return NavPath::unreachable(0);
    };
    let found = find_path_linked_with(
        grid,
        &table.links,
        start,
        goal,
        &PathOptions {
            max_cost: req.max_cost,
            max_expanded: req.max_expanded,
            partial: req.partial,
        },
        scratch,
    );
    if found.status == PathStatus::Unreachable {
        return NavPath::unreachable(found.expanded);
    }
    let pulled = string_pull_marked(grid, &found);
    let mut waypoints = pulled.points;
    if let Some(first) = waypoints.first_mut() {
        *first = if project_start {
            project(grid, req.from, start)
        } else {
            grid.node_pos(start)
        };
    }
    if found.status == PathStatus::Complete
        && let Some(last) = waypoints.last_mut()
    {
        *last = project(grid, req.to, goal);
    }
    NavPath {
        status: found.status,
        cost: found.cost,
        waypoints,
        expanded: found.expanded,
        links: pulled.links.into_iter().map(|(i, _)| i).collect(),
        blockers: pulled.stops.into_iter().map(|(i, _)| i).collect(),
    }
}

/// Plans a route from `req.from` to `req.to` over the walkable grid: A* with string pulling, so the
/// waypoints are the few corners a straight-line walker needs. Both ends snap to the nearest node within
/// `snap_radius`; an end with none is [`PathStatus::Unreachable`]. A goal that cannot be reached is
/// [`PathStatus::Partial`] (a path to the reachable node nearest it) unless `partial` is off. Pure
/// and deterministic; it reads the grid and changes nothing. Enabled `NavLink`s are edges of the search:
/// `links` on the answer lists the waypoints where a traversal starts.
///
/// # Errors
/// `L4140` before the grid exists (no `.nav(..)` opt-in, or `nav_update` has not run); `L4147` for a
/// `class` the config does not define; `L4141` for a non-finite point, a negative or NaN `max_cost`, a negative or non-finite `snap_radius`, or a zero
/// `max_expanded`.
///
/// # Example
/// ```
/// use ludion_engine::{Engine, NavConfig, PathRequest, nav_path};
///
/// let engine = Engine::builder().nav(NavConfig::default()).build().unwrap();
/// // No `nav_update` has run, so there is no grid to plan over yet.
/// let err = nav_path(engine.world(), &PathRequest::new([0.0; 3], [5.0, 0.0, 5.0])).unwrap_err();
/// assert_eq!(err.code.as_str(), "L4140");
/// ```
pub fn nav_path(world: &World, req: &PathRequest) -> Result<NavPath, Diagnostic> {
    let (grid, table) = nav_class(world, &req.class)?;
    check_request(req)?;
    Ok(plan(grid, table, req, true, &mut PathScratch::default()))
}

/// The walking distance in metres from `from` to `to` along the grid, or `None` when the goal cannot be
/// reached (either end off the grid, or no route). Ends snap within one metre. `class` names the agent
/// class (`""` is the first).
///
/// # Errors
/// As [`nav_path`].
///
/// # Example
/// ```
/// use ludion_engine::{Engine, NavConfig, nav_distance};
///
/// let engine = Engine::builder().nav(NavConfig::default()).build().unwrap();
/// assert!(nav_distance(engine.world(), [0.0; 3], [5.0, 0.0, 5.0], "").is_err());
/// ```
pub fn nav_distance(
    world: &World,
    from: [f32; 3],
    to: [f32; 3],
    class: &str,
) -> Result<Option<f32>, Diagnostic> {
    let req = PathRequest {
        partial: false,
        class: class.to_string(),
        ..PathRequest::new(from, to)
    };
    let path = nav_path(world, &req)?;
    Ok((path.status == PathStatus::Complete).then_some(path.cost))
}

/// Whether `to` can be walked to from `from` along the `class` grid. Ends snap within one metre.
///
/// # Errors
/// As [`nav_path`].
///
/// # Example
/// ```
/// use ludion_engine::{Engine, NavConfig, nav_reachable};
///
/// let engine = Engine::builder().nav(NavConfig::default()).build().unwrap();
/// assert!(nav_reachable(engine.world(), [0.0; 3], [5.0, 0.0, 5.0], "").is_err());
/// ```
pub fn nav_reachable(
    world: &World,
    from: [f32; 3],
    to: [f32; 3],
    class: &str,
) -> Result<bool, Diagnostic> {
    Ok(nav_distance(world, from, to, class)?.is_some())
}

/// The nearest walkable point to `p` within `max_dist` metres: `p` itself lifted or dropped onto the
/// floor when it is over walkable ground, else the centre of the nearest walkable cell; `None` when
/// nothing is that close. `class` names the agent class (`""` is the first).
///
/// # Errors
/// `L4140` before the grid exists; `L4147` for an unknown `class`; `L4141` for a non-finite `p` or a
/// negative or non-finite `max_dist`.
///
/// # Example
/// ```
/// use ludion_engine::{Engine, NavConfig, nav_project};
///
/// let engine = Engine::builder().nav(NavConfig::default()).build().unwrap();
/// assert!(nav_project(engine.world(), [0.0; 3], "", 2.0).is_err());
/// ```
pub fn nav_project(
    world: &World,
    p: [f32; 3],
    class: &str,
    max_dist: f32,
) -> Result<Option<[f32; 3]>, Diagnostic> {
    let (grid, _) = nav_class(world, class)?;
    check_point("p", p)?;
    check_radius("max_dist", max_dist)?;
    Ok(nearest_node(grid, p, max_dist).map(|node| project(grid, p, node)))
}

/// Where a straight walk from `from` toward `to` first leaves the `class` grid: the point on the line
/// where the next step has no link (a wall, a drop, a slope too steep for the class), at the floor height
/// of the last node reached. `None` when the whole line is walkable; `Some(from)` when `from` itself is
/// off the grid.
///
/// # Errors
/// `L4140` before the grid exists; `L4147` for an unknown `class`; `L4141` for a non-finite point.
///
/// # Example
/// ```
/// use ludion_engine::{Engine, NavConfig, nav_raycast};
///
/// let engine = Engine::builder().nav(NavConfig::default()).build().unwrap();
/// assert!(nav_raycast(engine.world(), [0.0; 3], [5.0, 0.0, 5.0], "").is_err());
/// ```
pub fn nav_raycast(
    world: &World,
    from: [f32; 3],
    to: [f32; 3],
    class: &str,
) -> Result<Option<[f32; 3]>, Diagnostic> {
    let (grid, _) = nav_class(world, class)?;
    check_point("from", from)?;
    check_point("to", to)?;
    Ok(line_exit(grid, from, to))
}

/// A uniformly random walkable point among the nodes within `radius` metres of walking distance of
/// `around` on the `class` grid (grid links only, no off-mesh links), drawn from `rng` with one
/// `gen_range_usize` call. `around` snaps to a node within one metre; `None` when it is off the grid.
/// The nodes are taken in ascending node order, so the answer is a pure function of the grid and the
/// generator state.
///
/// # Errors
/// `L4140` before the grid exists; `L4147` for an unknown `class`; `L4141` for a non-finite `around` or
/// a negative or non-finite `radius`.
///
/// # Example
/// ```
/// use ludion_core::rng::DeterministicRng;
/// use ludion_engine::{Engine, NavConfig, nav_random_point};
///
/// let engine = Engine::builder().nav(NavConfig::default()).build().unwrap();
/// let mut rng = DeterministicRng::new(7);
/// assert!(nav_random_point(engine.world(), [0.0; 3], 5.0, "", &mut rng).is_err());
/// ```
pub fn nav_random_point(
    world: &World,
    around: [f32; 3],
    radius: f32,
    class: &str,
    rng: &mut DeterministicRng,
) -> Result<Option<[f32; 3]>, Diagnostic> {
    let (grid, _) = nav_class(world, class)?;
    check_point("around", around)?;
    check_radius("radius", radius)?;
    let Some(start) = nearest_node(grid, around, 1.0) else {
        return Ok(None);
    };
    let nodes = reachable_within(grid, start, radius);
    if nodes.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        grid.node_pos(nodes[rng.gen_range_usize(0..nodes.len())]),
    ))
}

/// One agent as the steering phase sees it.
struct Steer {
    entity: EntityId,
    agent: NavAgent,
    /// The agent's class index; `None` for a name the config does not define.
    class: Option<usize>,
    pos: [f32; 3],
    /// The walking agent's target node, `None` for a flyer, a routed agent, or a target off the grid.
    node: Option<NodeId>,
    goal: Option<NavGoal>,
    route: Option<NavRoute>,
    route_write: RouteWrite,
    /// The agent's previous `NavSteering.velocity` (zero when absent): its own motion for avoidance.
    velocity: [f32; 3],
    /// The avoidance radius: `avoidance.radius`, else the class radius (0 for an unknown class).
    radius: f32,
    /// The agent's formation slot, when it is a formation member.
    slot: Option<FormationSlot>,
    /// How a walking member steers this tick, from the plan phase.
    member: MemberMode,
    /// The plan phase changed `slot`'s status or rejoin route: store it.
    slot_write: bool,
    /// The member's unit, from `GroupMember.group`; `None` for a non-member.
    unit: Option<EntityId>,
    /// The member's role toward its unit-mates' avoidance, set after the plan phase.
    mate: Option<Mate>,
    /// The trail point a `trail` member seeks.
    trail_target: [f32; 3],
    /// The agent's `AiRate.period_ticks` when its steering is gated; `None` steers every tick.
    gate: Option<u32>,
    /// The stored `NavSteering.steered`: the gameplay tick of its last gated steer.
    stamp: Option<u64>,
    /// Whether the agent is planned and steered this tick; a gated agent off its phase coasts.
    due: bool,
    flight: Flight,
    /// The first flyer-only setting a walker has: it walks as plain `seek` and is reported (`L1529`).
    flyer_only: Option<&'static str>,
}

/// How a walking formation member steers this tick.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MemberMode {
    /// Seek the slot's world point in a straight line.
    Direct,
    /// Walk the stored `FormationSlot.rejoin` route.
    Rejoin,
    /// Seek `Steer::trail_target`, the unit's trail point ahead of the member.
    Trail,
    /// Stand still: stranded, unassigned, no grid, or no plan budget left this tick.
    Stand,
}

/// A member that became stranded this tick, reported once the `Nav` resource is back.
struct Stranded {
    entity: EntityId,
    at: [f32; 3],
}

/// What [`steer_one`] decides for one agent.
struct SteerOut {
    velocity: [f32; 3],
    advance: Option<Advance>,
    /// A rejoining member's next `rejoin_index`.
    rejoin_index: Option<u32>,
}

/// A formation member's role toward its unit-mates' avoidance.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Mate {
    unit: EntityId,
    role: MateRole,
}

/// Where a formation member stands toward its slot, for the give-way rule.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MateRole {
    /// `in_slot`.
    Settled,
    /// Still closing on (or rejoining) its slot.
    Transit,
    /// `stranded`: plain priority avoidance toward slotted mates.
    Stranded,
    /// No slot: gives way fully to every slotted mate.
    Unassigned,
}

/// What decides who gives way to an agent.
#[derive(Clone, Copy)]
struct Peer {
    has_avoidance: bool,
    priority: u32,
    mate: Option<Mate>,
}

/// One walking agent as its neighbours' avoidance sees it: start-of-tick state only.
struct AvoidBody {
    radius: f32,
    velocity: [f32; 2],
    peer: Peer,
}

/// One flying agent as other flyers' avoidance sees it; without `avoidance` it is a point.
struct FlyerBody {
    radius: f32,
    velocity: [f32; 3],
    peer: Peer,
}

/// One enabled [`NavObstacle`] as avoiding agents see it: its pose and last-step motion.
struct ObstacleBody {
    position: [f32; 3],
    velocity: [f32; 3],
    radius: f32,
}

/// The walking agents, flying agents and enabled obstacles by ascending entity, built only when some agent has
/// `avoidance`. Walkers and flyers are apart: neither avoids the other.
struct AvoidTable<'a> {
    bodies: Vec<(EntityId, AvoidBody)>,
    flyers: Vec<(EntityId, FlyerBody)>,
    obstacles: Vec<ObstacleBody>,
    max_body_radius: f32,
    max_flyer_radius: f32,
    /// What flyers cast against for static colliders.
    physics: Option<&'a PhysicsWorld>,
    dt: f32,
}

/// Per-chunk scratch for [`steer_one`]'s avoidance, so the parallel phase does not allocate per agent.
#[derive(Default)]
struct AvoidScratch {
    lines: Vec<OrcaLine>,
    neighbors: Vec<AvoidNeighbor>,
    /// A flyer's static constraints, and the planar solver's copy of them.
    fixed: Vec<OrcaPlane>,
    fixed_lines: Vec<OrcaLine>,
    neighbors3: Vec<AvoidNeighbor3>,
    planes: Vec<OrcaPlane>,
    relaxed: Vec<OrcaPlane>,
}

/// What the serial write-back does to an agent's [`NavRoute`] before applying the steering result.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RouteWrite {
    /// Leave the stored route (a steering advance may still update it).
    Keep,
    /// The plan phase changed `route`: store it.
    Store,
    /// The agent has no walking goal: drop any stored route.
    Remove,
}

/// Whether the stored leg (the previous waypoint to the one being walked) is still walkable. It was at
/// plan time, so only a grid change can break it; the agent's own drift off the line never does.
///
/// With blockers on the grid every remaining leg is tested, since a blocker can close a leg anywhere ahead.
/// A leg that starts at a link or blocker waypoint is the traversal or the wait, not a line to walk.
fn leg_walkable(grid: &NavGrid, route: &NavRoute) -> bool {
    let index = route.index as usize;
    let last = route.waypoints.len().saturating_sub(1);
    let through = if grid.has_overlay() { last } else { index };
    // The route was pulled between node centres; the goal end sits off-centre, so test the centre.
    let centre = |p: [f32; 3]| grid.node_at(p).map_or(p, |n| grid.node_pos(n));
    (index.max(1)..=through.min(last)).all(|to| {
        let prev = to - 1;
        route.links.contains(&(prev as u32))
            || route.blockers.contains(&(prev as u32))
            || walkable_line(
                grid,
                centre(route.waypoints[prev]),
                centre(route.waypoints[to]),
            )
    })
}

/// Whether the first link traversal still ahead on `route` no longer resolves to an enabled link.
fn pending_link_missing(grid: &NavGrid, table: &LinkTable, route: &NavRoute) -> bool {
    let Some(&i) = route.links.iter().find(|&&i| i >= route.index) else {
        return false;
    };
    let i = i as usize;
    match (route.waypoints.get(i), route.waypoints.get(i + 1)) {
        (Some(&start), Some(&end)) => table.resolve(grid, start, end).is_none(),
        _ => true,
    }
}

/// Why a routed walker plans again; `as_str` is the `nav` trace channel's `reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanReason {
    New,
    Retry,
    GoalMoved,
    LinkMissing,
    BlockerClosed,
    LegBlocked,
}

impl PlanReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Retry => "retry",
            Self::GoalMoved => "goal_moved",
            Self::LinkMissing => "link_missing",
            Self::BlockerClosed => "blocker_closed",
            Self::LegBlocked => "leg_blocked",
        }
    }
}

/// What a planned route came out as, for the `nav` trace channel.
pub(crate) struct PlanOutcome {
    pub(crate) status: PathStatus,
    pub(crate) expanded: u32,
    pub(crate) cost: f32,
    pub(crate) waypoints: u32,
    pub(crate) links: u32,
    pub(crate) blockers: u32,
}

/// One route plan `nav_steer` attempted; `outcome` is `None` when the per-tick cap deferred it.
pub(crate) struct NavPlanLog {
    pub(crate) tick: u64,
    pub(crate) entity: EntityId,
    pub(crate) class: String,
    pub(crate) reason: PlanReason,
    pub(crate) from: [f32; 3],
    pub(crate) to: [f32; 3],
    pub(crate) outcome: Option<PlanOutcome>,
}

/// The opt-in `nav` trace sink: a plain resource, never hashed or snapshotted, present only while traced.
#[derive(Default)]
pub(crate) struct NavTrace {
    pub(crate) plans: Vec<NavPlanLog>,
}

impl NavTrace {
    pub(crate) fn take(&mut self) -> Vec<NavPlanLog> {
        std::mem::take(&mut self.plans)
    }
}

/// Why `route` must be planned again for `goal`, `None` when it stands.
fn plan_reason(
    grid: &NavGrid,
    table: &LinkTable,
    route: Option<&NavRoute>,
    goal: &NavGoal,
) -> Option<PlanReason> {
    let cell = |p| grid.cell_of(p);
    let Some(route) = route else {
        return Some(PlanReason::New);
    };
    match route.status {
        // A walker stopped at a link waits for `nav_link_done`; nothing replans it.
        NavRouteStatus::AtLink => None,
        // A walker stopped at a blocker waits for the game to open it; only a blocked region (or a goal
        // that moved on) plans again.
        NavRouteStatus::AtBlocker => {
            if cell(goal.at) != cell(route.goal) {
                Some(PlanReason::GoalMoved)
            } else if pending_blocker_blocked(grid, route) {
                Some(PlanReason::BlockerClosed)
            } else {
                None
            }
        }
        status => {
            let following = status == NavRouteStatus::Following;
            if status == NavRouteStatus::Planning {
                Some(PlanReason::Retry)
            } else if cell(goal.at) != cell(route.goal) {
                Some(PlanReason::GoalMoved)
            } else if following && pending_link_missing(grid, table, route) {
                Some(PlanReason::LinkMissing)
            } else if following && pending_blocker_blocked(grid, route) {
                Some(PlanReason::BlockerClosed)
            } else if goal.replan == NavReplan::OnChange
                && following
                && !route.partial
                && !leg_walkable(grid, route)
            {
                Some(PlanReason::LegBlocked)
            } else {
                None
            }
        }
    }
}

/// A routed walker whose route needs planning this tick: why, and whether the budget covered it.
struct Pick {
    reason: PlanReason,
    planned: bool,
}

/// The serial pick for one routed walker: decides from hashed state and the current grid whether the
/// route needs planning (a goal that moved inside its cell is followed without one), and spends the
/// per-tick `budget` on it while it lasts.
fn pick_route(
    grid: &NavGrid,
    table: &LinkTable,
    steer: &mut Steer,
    goal: NavGoal,
    budget: &mut u32,
) -> Option<Pick> {
    let reason = plan_reason(grid, table, steer.route.as_ref(), &goal);
    let Some(reason) = reason else {
        if let Some(route) = steer.route.as_mut()
            && route.status != NavRouteStatus::AtLink
            && route.goal != goal.at
        {
            // The goal moved inside its cell: follow it without planning again.
            route.goal = goal.at;
            if !route.partial
                && let Some(last) = route.waypoints.last_mut()
            {
                last[0] = goal.at[0];
                last[2] = goal.at[2];
            }
            if route.status == NavRouteStatus::Arrived {
                route.status = NavRouteStatus::Following;
                route.index = route.waypoints.len().saturating_sub(1) as u32;
            }
            steer.route_write = RouteWrite::Store;
        }
        return None;
    };
    let planned = *budget > 0;
    if planned {
        *budget -= 1;
    }
    Some(Pick { reason, planned })
}

/// The serial write-back for one picked walker: stores its route from `path` (`None` when the plan
/// was deferred, so the route waits in `planning`). Returns the attempt's log when `tick` is `Some`
/// (tracing).
fn apply_route(
    steer: &mut Steer,
    goal: NavGoal,
    reason: PlanReason,
    path: Option<NavPath>,
    tick: Option<u64>,
) -> Option<NavPlanLog> {
    let mut route = NavRoute {
        goal: goal.at,
        ..NavRoute::default()
    };
    let mut outcome = None;
    if let Some(path) = path {
        if tick.is_some() {
            outcome = Some(PlanOutcome {
                status: path.status,
                expanded: path.expanded,
                cost: path.cost,
                waypoints: path.waypoints.len() as u32,
                links: path.links.len() as u32,
                blockers: path.blockers.len() as u32,
            });
        }
        if path.status != PathStatus::Unreachable {
            // A route that opens on a link start or a blocker must stop there, not walk past it.
            route.index = if path.links.first() == Some(&0) || path.blockers.first() == Some(&0) {
                0
            } else {
                1.min(path.waypoints.len().saturating_sub(1)) as u32
            };
            route.links = path.links;
            route.blockers = path.blockers;
            route.status = NavRouteStatus::Following;
            route.partial = path.status == PathStatus::Partial;
            route.cost = path.cost;
            route.waypoints = path.waypoints;
        } else {
            route.status = NavRouteStatus::Unreachable;
        }
    }
    steer.route = Some(route);
    steer.route_write = RouteWrite::Store;
    tick.map(|tick| NavPlanLog {
        tick,
        entity: steer.entity,
        class: steer.agent.class.clone(),
        reason,
        from: steer.pos,
        to: goal.at,
        outcome,
    })
}

/// A routed unit's trail as its members see it: the passed waypoints then the anchor.
struct UnitTrail {
    unit: EntityId,
    points: Vec<[f32; 3]>,
    rejoin_distance: f32,
}

/// The trail of every unit with both a [`NavGroup`] and a [`NavGroupRoute`], by ascending unit.
fn unit_trails(world: &mut World) -> Vec<UnitTrail> {
    let mut out: Vec<UnitTrail> = world
        .query_ids::<(&NavGroupRoute, &NavGroup)>()
        .map(|(unit, (route, group))| UnitTrail {
            unit,
            points: route.trail.iter().copied().chain([route.anchor]).collect(),
            rejoin_distance: group.rejoin_distance,
        })
        .collect();
    out.sort_unstable_by_key(|t| t.unit);
    out
}

/// Sorted `(queued, holder)` unit pairs: both of one `side`, the first `queued`, the second holding
/// a span the first also records. The queued unit's members give way to the holder's.
fn yield_pairs(world: &mut World) -> Vec<(EntityId, EntityId)> {
    let units: Vec<YieldUnit> = world
        .query_ids::<(&NavGroupRoute, &NavGroup)>()
        .map(|(unit, (route, group))| {
            let records = route.chokepoints.iter().map(|r| r.id).collect();
            let holds = route
                .chokepoints
                .iter()
                .filter(|r| crate::nav_group::held(route, r, group.goal.entity.is_some()))
                .map(|r| r.id)
                .collect();
            let queued = route.status == GroupRouteStatus::Queued;
            let key = route
                .chokepoints
                .iter()
                .filter_map(|r| r.queued_since)
                .min()
                .unwrap_or(u64::MAX);
            (unit, group.side, queued, key, records, holds)
        })
        .collect();
    pairs_from(&units)
}

/// Per unit: its id, side, whether it is queued, its oldest `queued_since` (`u64::MAX` when none),
/// the spans it records and the spans it holds.
type YieldUnit = (EntityId, u32, bool, u64, Vec<[f32; 3]>, Vec<[f32; 3]>);

/// [`yield_pairs`] over plain unit rows. When two units would yield to each other, only the later
/// one (by the lock pass's chain-key order: oldest stamp, then unit id) yields.
fn pairs_from(units: &[YieldUnit]) -> Vec<(EntityId, EntityId)> {
    let mut out = Vec::new();
    for (queued, side, is_queued, _, records, _) in units {
        if !is_queued {
            continue;
        }
        for (holder, other_side, _, _, _, holds) in units {
            if holder != queued && other_side == side && holds.iter().any(|h| records.contains(h)) {
                out.push((*queued, *holder));
            }
        }
    }
    out.sort_unstable();
    let key = |unit: EntityId| {
        units
            .iter()
            .find(|u| u.0 == unit)
            .map(|u| (u.3, unit))
            .expect("a pair names known units")
    };
    let mutual = out.clone();
    out.retain(|&(q, h)| !(mutual.binary_search(&(h, q)).is_ok() && key(q) < key(h)));
    out
}

/// The sizes a member's rejoin route plans with: `sector_cells` and `group_window_sectors`.
#[derive(Clone, Copy)]
struct RejoinSizes {
    sector_cells: u32,
    window_sectors: u32,
    /// The most nodes an escape off a blocked node visits: `(2 · chokepoint_width / cell_size)²`.
    escape_nodes: usize,
    /// The gameplay frame this tick.
    now: u64,
    /// [`REJOIN_STALL_S`] in ticks; 0 disables the stall replan.
    stall_ticks: u64,
}

/// A kept rejoin with no half-cell progress for this long is planned again. Half a cell in 2 s is
/// 0.25 m/s, far below any walking member's speed; give-way pauses in avoidance last well under it;
/// a false positive costs one budgeted replan. A liveness timeout, not a tunable.
const REJOIN_STALL_S: f32 = 2.0;

/// The node of column `(i, j)` (when on the grid) whose floor is within `max_step` of height `y`,
/// the lowest such.
fn floor_within_step(grid: &NavGrid, i: i64, j: i64, y: f32) -> Option<NodeId> {
    let p = grid.params();
    if i < 0 || j < 0 || i >= i64::from(p.nx) || j >= i64::from(p.nz) {
        return None;
    }
    grid.column_nodes(i as u32, j as u32)
        .map(NodeId)
        .find(|&n| (grid.node_pos(n)[1] - y).abs() <= p.max_step)
}

/// Whether node `to` is one escape step from node `from`: an adjacent column, within `max_step` in
/// height, and on a diagonal both orthogonal columns hold a floor within `max_step` too, so no wall
/// corner is cut. `NavGrid::set_overlay` cuts every link into a `Block` node, so this column geometry
/// is the only way a member walks out of a closure.
fn escape_step(grid: &NavGrid, from: NodeId, to: NodeId) -> bool {
    let (a, b) = (grid.node_pos(from), grid.node_pos(to));
    let (Some((i, j)), Some((bi, bj))) = (grid.cell_of(a), grid.cell_of(b)) else {
        return false;
    };
    let (i, j, bi, bj) = (i64::from(i), i64::from(j), i64::from(bi), i64::from(bj));
    let (di, dj) = (bi - i, bj - j);
    if di.abs() > 1 || dj.abs() > 1 || (di == 0 && dj == 0) {
        return false;
    }
    (b[1] - a[1]).abs() <= grid.params().max_step
        && (di == 0
            || dj == 0
            || (floor_within_step(grid, bi, j, a[1]).is_some()
                && floor_within_step(grid, i, bj, a[1]).is_some()))
}

/// The floor nodes one [`escape_step`] from `n`, one per neighbouring column (its lowest floor within
/// `max_step`), ascending.
fn floor_neighbors(grid: &NavGrid, n: NodeId, out: &mut Vec<NodeId>) {
    out.clear();
    let p = grid.node_pos(n);
    let Some((i, j)) = grid.cell_of(p) else {
        return;
    };
    let (i, j) = (i64::from(i), i64::from(j));
    for ((di, dj), _) in ludion_nav::NEIGHBORS {
        let (di, dj) = (i64::from(di), i64::from(dj));
        out.extend(
            floor_within_step(grid, i + di, j + dj, p[1]).filter(|&m| escape_step(grid, n, m)),
        );
    }
    out.sort_unstable();
}

/// Whether `slot`'s rejoin is a live escape for a member at `pos` (on a blocked node): it is
/// rejoining with waypoints left, its goal is the route's last point and on an open node, every point
/// left is a node position, all but the last on blocked nodes, and each leg from the member's own
/// node on is one [`escape_step`]. An ordinary string-pulled rejoin or a used-up escape fails, so the
/// member plans a fresh escape instead of walking through the closure.
fn live_escape(grid: &NavGrid, pos: [f32; 3], slot: &FormationSlot) -> bool {
    let index = slot.rejoin_index as usize;
    if slot.status != SlotStatus::Rejoining || index >= slot.rejoin.len() {
        return false;
    }
    let Some(&last) = slot.rejoin.last() else {
        return false;
    };
    if slot.rejoin_goal != Some(last) {
        return false;
    }
    let Some(mut at) = grid.node_at(pos) else {
        return false;
    };
    let left = &slot.rejoin[index..];
    for (k, &p) in left.iter().enumerate() {
        let Some(n) = grid.node_at(p).filter(|&n| grid.node_pos(n) == p) else {
            return false;
        };
        let open_end = k + 1 == left.len();
        if grid.is_blocked(n) == open_end {
            return false;
        }
        // The member may already stand on the first node left (it advances on reaching it).
        if !(k == 0 && n == at || escape_step(grid, at, n)) {
            return false;
        }
        at = n;
    }
    true
}

/// Whether a member standing on a blocked node may step from `pos` to `ahead`: `ahead`'s column holds
/// a floor within `max_step`, and a diagonal step has floor in both orthogonal columns too (the
/// [`floor_neighbors`] rule; links into blocked nodes are cut).
fn floor_step(grid: &NavGrid, pos: [f32; 3], ahead: [f32; 3]) -> bool {
    let (Some((i, j)), Some((ai, aj))) = (grid.cell_of(pos), grid.cell_of(ahead)) else {
        return false;
    };
    let (i, j, ai, aj) = (i64::from(i), i64::from(j), i64::from(ai), i64::from(aj));
    let y = pos[1];
    floor_within_step(grid, ai, aj, y).is_some()
        && (i == ai
            || j == aj
            || (floor_within_step(grid, ai, j, y).is_some()
                && floor_within_step(grid, i, aj, y).is_some()))
}

/// The way off blocked node `from` to the nearest unblocked node: a breadth-first walk over
/// [`floor_neighbors`] through blocked nodes only, each layer in ascending node order, visiting at most
/// `cap` nodes; the nearest layer's smallest unblocked node wins. Returns the nodes after `from`.
fn escape_path(grid: &NavGrid, from: NodeId, cap: usize) -> Option<Vec<NodeId>> {
    // (node, the node it was reached from), sorted by node.
    let mut seen: Vec<(NodeId, NodeId)> = vec![(from, from)];
    let mut frontier = vec![from];
    let mut around = Vec::new();
    while !frontier.is_empty() {
        let mut next = Vec::new();
        let mut found: Option<NodeId> = None;
        for &n in &frontier {
            floor_neighbors(grid, n, &mut around);
            for &m in &around {
                let Err(k) = seen.binary_search_by_key(&m, |e| e.0) else {
                    continue;
                };
                if seen.len() >= cap {
                    return None;
                }
                seen.insert(k, (m, n));
                if grid.is_blocked(m) {
                    next.push(m);
                } else {
                    found = Some(found.map_or(m, |f| f.min(m)));
                }
            }
        }
        if let Some(escape) = found {
            let mut path = vec![escape];
            let mut at = escape;
            loop {
                let k = seen.binary_search_by_key(&at, |e| e.0).ok()?;
                let parent = seen[k].1;
                if parent == from {
                    break;
                }
                path.push(parent);
                at = parent;
            }
            path.reverse();
            return Some(path);
        }
        next.sort_unstable();
        frontier = next;
    }
    None
}

/// The serial plan phase for one walking formation member (`steer.slot` is `Some`): picks its
/// [`MemberMode`] from hashed state and the current grid, planning a rejoin route while the per-tick
/// `budget` lasts. A member of a unit with a `trail` rejoins the trail point ahead of it; any other
/// rejoins its slot. A member whose unit is `yielding` to a span's holder keeps no stall window, so
/// it never takes the stall replan. Returns the member when it has just become stranded.
#[allow(clippy::too_many_arguments)]
fn member_plan(
    grid: &NavGrid,
    table: &LinkTable,
    coarse: Option<&mut Coarse>,
    trail: Option<&UnitTrail>,
    sizes: RejoinSizes,
    yielding: bool,
    steer: &mut Steer,
    budget: &mut u32,
) -> Option<Stranded> {
    let pos = steer.pos;
    let slot = steer.slot.as_mut()?;
    if slot.status == SlotStatus::Unassigned {
        steer.member = MemberMode::Stand;
        return None;
    }
    // A member on a blocked node walks off it first, as a rejoin with no path budget; from there it
    // plans as usual. Only a live escape is kept; any other rejoin is replaced by a fresh escape.
    if let Some(here) = grid.node_at(pos).filter(|&n| grid.is_blocked(n)) {
        if live_escape(grid, pos, slot) {
            steer.member = MemberMode::Rejoin;
            return None;
        }
        if let Some(path) = escape_path(grid, here, sizes.escape_nodes) {
            let escape = grid.node_pos(path[path.len() - 1]);
            let rejoin: Vec<[f32; 3]> = core::iter::once(pos)
                .chain(path.iter().map(|&n| grid.node_pos(n)))
                .collect();
            if slot.status != SlotStatus::Rejoining
                || slot.rejoin != rejoin
                || slot.rejoin_goal != Some(escape)
            {
                slot.status = SlotStatus::Rejoining;
                slot.rejoin = rejoin;
                slot.rejoin_index = 1;
                slot.rejoin_goal = Some(escape);
                slot.stall = None;
                steer.slot_write = true;
            }
            steer.member = MemberMode::Rejoin;
            return None;
        }
    }
    let direct = walkable_line(grid, pos, slot.at);
    if direct {
        steer.member = MemberMode::Direct;
        if matches!(slot.status, SlotStatus::Rejoining | SlotStatus::Stranded) {
            slot.status = SlotStatus::Closing;
            clear_rejoin(slot);
            steer.slot_write = true;
        }
        return None;
    }
    let target = match trail {
        Some(trail) => {
            let (ahead, off) = trail_ahead(&trail.points, pos);
            if off <= trail.rejoin_distance && walkable_line(grid, pos, ahead) {
                steer.member = MemberMode::Trail;
                steer.trail_target = ahead;
                if slot.status != SlotStatus::Trail {
                    if matches!(slot.status, SlotStatus::Rejoining | SlotStatus::Stranded) {
                        clear_rejoin(slot);
                    }
                    slot.status = SlotStatus::Trail;
                    steer.slot_write = true;
                }
                return None;
            }
            ahead
        }
        None => slot.at,
    };
    // The same-cell check is the staleness rule: a rejoin planned for another cell is planned again.
    let same_goal = slot
        .rejoin_goal
        .is_some_and(|g| grid.cell_of(g) == grid.cell_of(target));
    if slot.status == SlotStatus::Rejoining
        && same_goal
        && (slot.rejoin_index as usize) < slot.rejoin.len()
    {
        let moved = |at: [f32; 3]| {
            let (dx, dz) = (pos[0] - at[0], pos[2] - at[2]);
            sqrt(dx * dx + dz * dz) > 0.5 * grid.params().cell_size
        };
        // A member giving way to a span's holder has no window: one opens when the yield ends.
        if yielding {
            if slot.stall.take().is_some() {
                steer.slot_write = true;
            }
            steer.member = MemberMode::Rejoin;
            return None;
        }
        match slot.stall {
            Some(stall)
                if !moved(stall.at)
                    && sizes.stall_ticks > 0
                    && sizes.now.saturating_sub(stall.since) >= sizes.stall_ticks =>
            {
                // No progress for the whole window: plan afresh from here.
                clear_rejoin(slot);
                steer.slot_write = true;
            }
            Some(stall) if !moved(stall.at) => {
                steer.member = MemberMode::Rejoin;
                return None;
            }
            _ => {
                slot.stall = Some(RejoinStall {
                    at: pos,
                    since: sizes.now,
                });
                steer.slot_write = true;
                steer.member = MemberMode::Rejoin;
                return None;
            }
        }
    }
    steer.member = MemberMode::Stand;
    if slot.status == SlotStatus::Stranded && same_goal {
        return None;
    }
    if *budget == 0 {
        return None;
    }
    *budget -= 1;
    let points = match (trail, coarse) {
        (Some(_), Some(coarse)) => trail_rejoin(grid, coarse, pos, target, sizes),
        _ => {
            let path = plan(
                grid,
                table,
                &PathRequest {
                    partial: false,
                    ..PathRequest::new(pos, target)
                },
                false,
                &mut PathScratch::default(),
            );
            (path.status != PathStatus::Unreachable
                && path.links.is_empty()
                && path.blockers.is_empty())
            .then_some(path.waypoints)
        }
    };
    steer.slot_write = true;
    slot.rejoin_goal = Some(target);
    slot.stall = None;
    if let Some(points) = points {
        slot.status = SlotStatus::Rejoining;
        slot.rejoin_index = 1.min(points.len().saturating_sub(1)) as u32;
        slot.rejoin = points;
        steer.member = MemberMode::Rejoin;
        return None;
    }
    let was_stranded = slot.status == SlotStatus::Stranded;
    slot.status = SlotStatus::Stranded;
    slot.rejoin.clear();
    slot.rejoin_index = 0;
    (!was_stranded).then_some(Stranded {
        entity: steer.entity,
        at: slot.at,
    })
}

fn clear_rejoin(slot: &mut FormationSlot) {
    slot.rejoin.clear();
    slot.rejoin_index = 0;
    slot.rejoin_goal = None;
    slot.stall = None;
}

/// The trail vertex ahead of `pos` and `pos`'s planar distance to the trail: `pos` projects onto the
/// closest segment (ties to the earlier one), and the vertex ending it is ahead. A one-point trail
/// is its own answer.
fn trail_ahead(points: &[[f32; 3]], pos: [f32; 3]) -> ([f32; 3], f32) {
    let planar = |a: [f32; 3], b: [f32; 3]| {
        let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
        sqrt(dx * dx + dz * dz)
    };
    let mut best = (
        points[points.len() - 1],
        planar(pos, points[points.len() - 1]),
    );
    let mut best_d = f32::INFINITY;
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        let (ex, ez) = (b[0] - a[0], b[2] - a[2]);
        let len2 = ex * ex + ez * ez;
        let t = if len2 > 0.0 {
            (((pos[0] - a[0]) * ex + (pos[2] - a[2]) * ez) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let d = planar(pos, [a[0] + ex * t, 0.0, a[2] + ez * t]);
        if d < best_d {
            best_d = d;
            best = (b, d);
        }
    }
    best
}

/// The cell rect around the columns of `a` and `b`, grown by `grow` cells and clamped to the grid.
fn rejoin_rect(grid: &NavGrid, a: [f32; 3], b: [f32; 3], grow: u32) -> Option<CellRect> {
    let ((ai, aj), (bi, bj)) = (grid.cell_of(a)?, grid.cell_of(b)?);
    let p = grid.params();
    Some(CellRect {
        min: [
            ai.min(bi).saturating_sub(grow),
            aj.min(bj).saturating_sub(grow),
        ],
        max: [
            (ai.max(bi) + grow).min(p.nx.saturating_sub(1)),
            (aj.max(bj) + grow).min(p.nz.saturating_sub(1)),
        ],
    })
}

/// A member's rejoin route from `pos` to the trail point `to`: a window search in the rect around
/// both grown by a sector, else the coarse search and its first window (whose points may end at the
/// window's edge). `None` when neither completes or the way enters a blocker.
fn trail_rejoin(
    grid: &NavGrid,
    coarse: &mut Coarse,
    pos: [f32; 3],
    to: [f32; 3],
    sizes: RejoinSizes,
) -> Option<Vec<[f32; 3]>> {
    let (from, end) = (grid.node_at(pos)?, grid.node_at(to)?);
    let opts = PathOptions {
        partial: false,
        ..PathOptions::default()
    };
    let query = WindowQuery {
        rect: rejoin_rect(grid, pos, to, sizes.sector_cells)?,
        clearance: None,
        clearance_need: 0.0,
        deficit_cost: 0.0,
        opts,
    };
    if find_path_window(grid, from, end, &query, &mut coarse.window).status == PathStatus::Complete
    {
        let pulled = string_pull_window(grid, coarse.window.path(), None);
        return pulled.stops.is_empty().then_some(pulled.points);
    }
    let plan = coarse
        .graph
        .plan(grid, from, end, &query.opts, &mut coarse.plan);
    if plan.status != PathStatus::Complete {
        return None;
    }
    let portals = coarse.plan.portals().to_vec();
    let query = WindowQuery {
        rect: CellRect::whole(grid),
        ..query
    };
    let window = coarse.graph.refine_window(
        grid,
        from,
        end,
        &portals,
        sizes.window_sectors,
        &query,
        &mut coarse.window,
    );
    (window.path.status == PathStatus::Complete && window.pulled.stops.is_empty())
        .then_some(window.pulled.points)
}

/// Writes every [`NavAgent`]'s desired velocity into its [`NavSteering`], in ascending entity order.
///
/// A walker follows the shared flow field toward its target (one field per target cell, whatever
/// the agent count) and falls back to a straight line where the field has no direction; with no
/// grid yet its seek is zero. A flyer seeks its target in 3D and never reads the grid. Both add a
/// push away from their nearest [`Index3d`] neighbours on `neighbor_layers` (the walker's flat,
/// the flyer's in 3D). Inside `arrive_radius` the seek is zero. The velocity is the whole result:
/// the game's mover applies it.
///
/// A walker with `NavAgent.avoidance` gets an ORCA velocity (`ludion_nav::avoid_velocity`) in place of that
/// push: its neighbours are the walking agents in the index, each at its previous `NavSteering.velocity`. The
/// result is kept only if a cell-length walk along it stays on the class grid (blocker overlay included);
/// otherwise the seek stands. An agent at a link or blocker does not avoid.
///
/// An agent that also carries a [`NavGoal`] takes precedence over `target`: a walker plans a route to
/// `goal.at` (picked serially in ascending entity order and planned in parallel, identical at any
/// thread count; at most `max_path_requests_per_tick` per tick; the rest wait in `planning`; goal
/// routes take the budget first, then member rejoins) and walks it waypoint by waypoint, writing the
/// [`NavRoute`] component; a flyer seeks `goal.at` in 3D and gets no route. A route is planned again
/// when the goal moves to another cell or, under `replan: on_change`, when the leg being walked is no
/// longer walkable; it never depends on the grid's rebuild count, so a restored world resumes its
/// route.
///
/// A formation member — an agent with a [`FormationSlot`] and no `NavGoal` (a goal still wins) — steers to
/// its slot's point `at` in place of `target`, and never builds a flow field. A walking member seeks `at`
/// directly while the straight line to it is walkable; otherwise it walks one rejoin route to the slot
/// (`FormationSlot.rejoin`, planned under the same `max_path_requests_per_tick` budget, status `rejoining`)
/// and, when none exists without a link or blocker, stands `stranded` and reports `L4404` once per strand,
/// planning again only when the slot moves to another cell; a rejoin that makes no half-cell progress
/// for 2 s is planned again. A member standing on a node a
/// `NavBlocker` blocks first walks to the nearest unblocked node (`rejoining`, no path budget; a
/// bounded search over neighbouring floor), then plans as usual; with none near it stands `stranded`. A member of a unit with a `NavGroup` route
/// rejoins the unit's trail instead: within `rejoin_distance` of the trail with a walkable line to the
/// trail point ahead of it, it seeks that point (`trail`); otherwise its rejoin route goes to that
/// point, a window search around both ends grown by a sector, else the coarse search's first window. Every member seek must pass a one-cell walk on
/// the class grid, or it is zeroed. A flying member seeks `at` in 3D. An `unassigned` member (no slot)
/// seeks nothing and stands, still in avoidance. Under avoidance, a settled member
/// (`in_slot`) gives way fully to a unit-mate still closing on its slot, which does not avoid it, and
/// an unassigned member gives way fully to its unit's slotted members.
///
/// Each agent is a pure function of the state at the start of the tick (neighbour centres come
/// frozen from the index), computed over [`ludion_core::par`], so the result is identical at any
/// thread count. **Schedule it** `spatial3d_rebuild` → [`nav_update`] → `nav_steer` → the game's
/// mover. An agent with no world pose is skipped. A no-op for a game with no [`NavAgent`].
///
/// A flying agent's velocity comes from its `behaviour` toward its aim (see [`NavAgent`]), in the
/// plane of its own `ThrustMotor` when that has one, then separation, then the `turn_rate_deg` cap
/// on the change of direction. With `NavAgent.avoidance`, ORCA replaces separation
/// (`ludion_nav::avoid_velocity_3d`, or the 2D solver in the motor's plane) among the other flyers and
/// the obstacles, and sphere casts along its way keep it off static colliders and turn it toward a
/// clear line. Flyers and walkers do not avoid each other, and the turn cap wins over avoidance. A target entity's velocity is read from its motion between steers. A
/// walker with a flyer-only setting walks as plain `seek` and reports `L1529` once.
///
/// An agent whose `AiRate` is `reduced` or `group_only` is planned and steered only on its cadence
/// (`ludion_ai::rate_due` over the gameplay tick, the rule `ai_tick` uses), or off-phase when its next
/// point is within one period's travel; between steers it keeps its `NavSteering.velocity` and the
/// gameplay tick of its last steer is stored in `NavSteering.steered`. Formation members and members
/// of a `NavGroup` or `Formation` unit steer every tick whatever their rate.
///
/// # Example
/// ```
/// use ludion_engine::{Engine, NavConfig, nav_steer, nav_update};
///
/// let engine = Engine::builder()
///     .nav(NavConfig::default())
///     .system("nav_update", nav_update)
///     .system("nav_steer", nav_steer)
///     .build()
///     .unwrap();
/// # let _ = engine;
/// ```
pub fn nav_steer(world: &mut World, ctx: &SystemCtx) {
    let obstacles = update_obstacles(world, ctx);
    let mut agents: Vec<(EntityId, NavAgent)> = world
        .query_ids::<(&NavAgent,)>()
        .map(|(id, (agent,))| (id, agent.clone()))
        .collect();
    if agents.is_empty() {
        return;
    }
    agents.sort_by_key(|(entity, _)| *entity);
    let now = ctx.game_time.ticks();
    let mut steers: Vec<Steer> = agents
        .into_iter()
        .filter_map(|(entity, agent)| {
            let pos = world_transform(world, entity)?.trs.translation;
            let class = world
                .resource::<Nav>()
                .map_or(Some(0), |nav| nav.config.class_index(&agent.class));
            let radius = agent.avoidance.and_then(|a| a.radius).unwrap_or_else(|| {
                world
                    .resource::<Nav>()
                    .zip(class)
                    .and_then(|(nav, c)| nav.classes.get(c))
                    .map_or(0.0, |c| c.radius)
            });
            let slot = world
                .has::<FormationSlot>(entity)
                .then(|| world.get::<FormationSlot>(entity).ok().flatten().cloned())
                .flatten();
            let unit = slot
                .as_ref()
                .and_then(|_| world.get::<GroupMember>(entity).ok().flatten())
                .and_then(|g| g.group);
            let gate = world
                .get::<AiRate>(entity)
                .ok()
                .flatten()
                .filter(|rate| rate.level != AiLevel::Full && !steer_exempt(world, entity, &slot))
                .map(|rate| rate.period_ticks);
            let stored = world.get::<NavSteering>(entity).ok().flatten().copied();
            let goal = world.get::<NavGoal>(entity).ok().flatten().copied();
            // Ticks since the last steer: one, unless a gated steer left a stamp.
            let ticks = stored
                .and_then(|s| s.steered)
                .map_or(1, |last| now.saturating_sub(last).max(1));
            let flight = flight_of(world, entity, &agent, goal, slot.as_ref(), stored, {
                ctx.dt * ticks as f32
            });
            let flyer_only = [
                ("behaviour", agent.behaviour != NavBehaviour::Seek),
                ("target_entity", agent.target_entity.is_some()),
                ("turn_rate_deg", agent.turn_rate_deg.is_some()),
            ]
            .into_iter()
            .find_map(|(field, set)| (set && !agent.flying).then_some(field));
            Some(Steer {
                entity,
                agent,
                class,
                pos,
                node: None,
                goal,
                route: world.get::<NavRoute>(entity).ok().flatten().cloned(),
                route_write: RouteWrite::Keep,
                velocity: stored.map_or([0.0; 3], |s| s.velocity),
                radius,
                slot,
                member: MemberMode::Stand,
                slot_write: false,
                unit,
                mate: None,
                trail_target: [0.0; 3],
                gate,
                stamp: stored.and_then(|s| s.steered),
                due: true,
                flight,
                flyer_only,
            })
        })
        .collect();
    // A route belongs to a walking agent with a goal; anything else loses a stale one.
    for steer in steers
        .iter_mut()
        .filter(|s| s.route.is_some() && (s.goal.is_none() || s.agent.flying))
    {
        steer.route = None;
        steer.route_write = RouteWrite::Remove;
    }
    let nav_ref = world.resource::<Nav>();
    for steer in &mut steers {
        if let Some(period) = steer.gate {
            let grid = nav_ref.zip(steer.class).and_then(|(n, c)| n.grids.get(c));
            steer.due = steer.stamp.is_none()
                || rate_due(period, steer.entity.index(), now, steer.stamp)
                || wake(steer, grid, period, ctx.dt);
        }
    }

    let tick = world
        .resource::<NavTrace>()
        .is_some()
        .then(|| ctx.frame.as_u64());
    let mut plan_logs: Vec<NavPlanLog> = Vec::new();
    let mut stranded: Vec<Stranded> = Vec::new();
    let (trails, yields) = if steers.iter().any(|s| s.unit.is_some()) {
        (unit_trails(world), yield_pairs(world))
    } else {
        (Vec::new(), Vec::new())
    };
    let names = world.resource_scope(|world, nav: &mut Option<Nav>| {
        if let Some(nav) = nav.as_mut() {
            reset_on_unwind(nav, Nav::clear_scratch, |nav| {
                let mut budget = nav.config.max_path_requests_per_tick;
                let escape_side = (2.0 * nav.config.chokepoint_width / nav.config.cell_size).ceil();
                let sizes = RejoinSizes {
                    sector_cells: nav.config.sector_cells,
                    window_sectors: nav.config.group_window_sectors,
                    escape_nodes: (escape_side * escape_side) as usize,
                    now: ctx.game_frame.as_u64(),
                    stall_ticks: if ctx.dt > 0.0 {
                        (REJOIN_STALL_S / ctx.dt).round() as u64
                    } else {
                        0
                    },
                };
                // Goal routes take the budget first, so member rejoins never starve them. The pick and the
                // write-back run serially in ascending entity order; only the pure `plan` calls run in parallel.
                let mut picks: Vec<(usize, NavGoal, Pick)> = Vec::new();
                let mut jobs: Vec<(usize, [f32; 3], [f32; 3])> = Vec::new();
                for (i, steer) in steers.iter_mut().enumerate() {
                    if steer.agent.flying || !steer.due {
                        continue;
                    }
                    let (Some(class), Some(goal)) = (steer.class, steer.goal) else {
                        continue;
                    };
                    let Some(grid) = nav.grids.get(class) else {
                        continue;
                    };
                    let Some(pick) = pick_route(grid, &nav.tables[class], steer, goal, &mut budget)
                    else {
                        continue;
                    };
                    if pick.planned {
                        jobs.push((class, steer.pos, goal.at));
                    }
                    picks.push((i, goal, pick));
                }
                // Job `i` plans with scratch slot `i`, whatever thread runs it.
                let mut pool = std::mem::take(&mut nav.route_scratch);
                if pool.len() < jobs.len() {
                    pool.resize_with(jobs.len(), PathScratch::default);
                }
                let spare = pool.split_off(jobs.len());
                let mut work: Vec<_> = jobs
                    .into_iter()
                    .zip(pool)
                    .map(|(job, scratch)| (job, scratch, None))
                    .collect();
                let (grids, tables) = (&nav.grids, &nav.tables);
                par::par_chunks(&mut work, ROUTE_PLAN_CHUNK, |_, chunk| {
                    for ((class, from, to), scratch, path) in chunk {
                        *path = Some(plan(
                            &grids[*class],
                            &tables[*class],
                            &PathRequest::new(*from, *to),
                            false,
                            scratch,
                        ));
                    }
                });
                let mut pool = Vec::with_capacity(work.len() + spare.len());
                let mut paths = Vec::with_capacity(work.len());
                for (_, scratch, path) in work {
                    pool.push(scratch);
                    paths.push(path);
                }
                pool.extend(spare);
                nav.route_scratch = pool;
                let mut paths = paths.into_iter().flatten();
                for (i, goal, pick) in picks {
                    let path = if pick.planned { paths.next() } else { None };
                    plan_logs.extend(apply_route(&mut steers[i], goal, pick.reason, path, tick));
                }
                for steer in steers
                    .iter_mut()
                    .filter(|s| !s.agent.flying && s.goal.is_none() && s.due)
                {
                    let Some(class) = steer.class else {
                        continue;
                    };
                    if steer.slot.is_some() {
                        let (grid, table, coarse) = nav.member_parts(class);
                        let Some(grid) = grid else {
                            continue;
                        };
                        let trail = steer.unit.and_then(|unit| {
                            trails
                                .binary_search_by_key(&unit, |t| t.unit)
                                .ok()
                                .map(|i| &trails[i])
                        });
                        let yielding = steer
                            .unit
                            .is_some_and(|u| yields.binary_search_by_key(&u, |p| p.0).is_ok());
                        stranded.extend(member_plan(
                            grid,
                            table,
                            coarse,
                            trail,
                            sizes,
                            yielding,
                            steer,
                            &mut budget,
                        ));
                        continue;
                    }
                    let (grid, cache, _) = nav.split_class(class);
                    let Some(grid) = grid else {
                        continue;
                    };
                    steer.node = grid.node_at(steer.agent.target);
                    if let Some(node) = steer.node {
                        cache.field(grid, node);
                    }
                }
                fail_point("nav_steer");
            });
        }
        if tick.is_some()
            && let Some(sink) = world.resource_mut::<NavTrace>()
        {
            sink.plans.append(&mut plan_logs);
        }
        for steer in steers.iter_mut().filter(|s| s.unit.is_some()) {
            steer.mate = match (&steer.slot, steer.goal, steer.agent.flying, steer.unit) {
                (Some(slot), None, false, Some(unit)) => Some(Mate {
                    unit,
                    role: match slot.status {
                        SlotStatus::InSlot => MateRole::Settled,
                        SlotStatus::Stranded => MateRole::Stranded,
                        SlotStatus::Unassigned => MateRole::Unassigned,
                        _ => MateRole::Transit,
                    },
                }),
                _ => None,
            };
        }

        let empty;
        let index = match world.resource::<Index3d>() {
            Some(index) => index,
            None => {
                let mut fallback = Index3d::new();
                fallback.build();
                empty = fallback;
                &empty
            }
        };
        let views: Vec<ClassView> = nav.as_ref().map_or_else(Vec::new, |n| {
            (0..n.classes.len())
                .map(|i| ClassView {
                    grid: n.grids.get(i),
                    cache: &n.caches[i],
                    table: &n.tables[i],
                    blockers: &n.blocker_tables[i],
                    height: n.classes[i].height,
                })
                .collect()
        });
        let avoid_table = steers.iter().any(|s| s.agent.avoidance.is_some()).then(|| {
            let peer = |s: &Steer| Peer {
                has_avoidance: s.agent.avoidance.is_some(),
                priority: s.agent.avoidance.map_or(0, |a| a.priority),
                mate: s.mate,
            };
            let bodies: Vec<(EntityId, AvoidBody)> = steers
                .iter()
                .filter(|s| !s.agent.flying && s.class.is_some())
                .map(|s| {
                    (
                        s.entity,
                        AvoidBody {
                            radius: s.radius,
                            velocity: [s.velocity[0], s.velocity[2]],
                            peer: peer(s),
                        },
                    )
                })
                .collect();
            let flyers: Vec<(EntityId, FlyerBody)> = steers
                .iter()
                .filter(|s| s.agent.flying)
                .map(|s| {
                    (
                        s.entity,
                        FlyerBody {
                            radius: s.agent.avoidance.and_then(|a| a.radius).unwrap_or(0.0),
                            velocity: s.velocity,
                            peer: peer(s),
                        },
                    )
                })
                .collect();
            let widest = |agents: f32| obstacles.iter().map(|o| o.radius).fold(agents, f32::max);
            let max_body_radius = widest(bodies.iter().fold(0.0f32, |m, (_, b)| m.max(b.radius)));
            let max_flyer_radius = widest(flyers.iter().fold(0.0f32, |m, (_, b)| m.max(b.radius)));
            AvoidTable {
                bodies,
                flyers,
                obstacles,
                max_body_radius,
                max_flyer_radius,
                physics: world.resource::<PhysicsWorld>(),
                dt: ctx.dt.max(1e-4),
            }
        });
        let due_ix: Vec<usize> = (0..steers.len()).filter(|&i| steers[i].due).collect();
        let chunks = par::par_map_chunks(&due_ix, STEER_CHUNK, |_, chunk| {
            let mut scratch: Vec<Neighbor> = Vec::new();
            let mut avoid_scratch = AvoidScratch::default();
            chunk
                .iter()
                .map(|&i| {
                    let steer = &steers[i];
                    let view = steer.class.and_then(|c| views.get(c));
                    steer_one(
                        steer,
                        view,
                        index,
                        avoid_table.as_ref(),
                        &yields,
                        &mut scratch,
                        &mut avoid_scratch,
                    )
                })
                .collect::<Vec<SteerOut>>()
        });

        let mut outs = due_ix
            .into_iter()
            .zip(chunks.into_iter().flatten())
            .peekable();
        for (i, steer) in steers.iter_mut().enumerate() {
            let Some((_, out)) = outs.next_if(|(j, _)| *j == i) else {
                write_route(world, steer, None);
                continue;
            };
            let steering = NavSteering {
                velocity: out.velocity,
                steered: steer.gate.map(|_| now),
                tracked: steer.flight.track.map(|(target, _)| target),
                tracked_at: steer.flight.track.map_or([0.0; 3], |(_, at)| at),
            };
            match world.get_mut::<NavSteering>(steer.entity) {
                Ok(Some(stored)) => *stored = steering,
                _ => {
                    let _ = world.insert(steer.entity, steering);
                }
            }
            write_route(world, steer, out.advance);
            write_slot(world, steer, out.rejoin_index);
        }
        let names = nav.as_ref().map(|n| n.config.class_names());
        if let Some(nav) = nav {
            for cache in &mut nav.caches {
                cache.end_frame();
            }
        }
        names
    });
    for strand in stranded {
        let key = format!(
            "{}:{}",
            offender_key(world, strand.entity),
            ctx.frame.as_u64()
        );
        let [x, y, z] = strand.at;
        report_full(
            world,
            key,
            Diagnostic::new(
                code::FORMATION_MEMBER_STRANDED,
                format!(
                    "formation member {:?} cannot reach its slot at [{x}, {y}, {z}], so it stands",
                    strand.entity
                ),
            )
            .with_path("/components/FormationSlot/status")
            .with_help(
                "move the unit, clear the way, or remove the member from the group; `ludion explain L4404`",
            ),
        );
    }
    for steer in steers
        .iter()
        .filter(|s| s.class.is_none() && !s.agent.flying)
    {
        let key = offender_key(world, steer.entity);
        report_full(
            world,
            key,
            Diagnostic::new(
                code::NAV_CLASS_UNKNOWN,
                format!(
                    "the `NavAgent` class `{}` is not a nav class, so the agent stands still",
                    steer.agent.class
                ),
            )
            .with_path("/components/NavAgent/class")
            .with_help(format!(
                "use one of: {}; `ludion explain L4147`",
                names.as_deref().unwrap_or("none")
            )),
        );
    }
    for (steer, field) in steers
        .iter()
        .filter_map(|s| s.flyer_only.map(|field| (s, field)))
    {
        let key = offender_key(world, steer.entity);
        report_full(
            world,
            key,
            Diagnostic::new(
                code::NAV_FLYER_ONLY,
                format!(
                    "a walking `NavAgent` sets the flyer-only `{field}`, so it walks as plain `seek`"
                ),
            )
            .with_path(format!("/components/NavAgent/{field}"))
            .with_help(
                "set `flying: true`, or write `target` or a `NavGoal`; `ludion explain L1529`",
            ),
        );
    }
}

/// Where a flying agent is heading this steer, and in what space. Unused by walkers.
#[derive(Clone, Copy, Default)]
struct Flight {
    /// The plane of the agent's own `ThrustMotor`; `None` is free 3D.
    plane: Option<Plane>,
    aim: [f32; 3],
    /// The aim's velocity, zero unless the aim is a target entity seen on the last steer too.
    aim_velocity: [f32; 3],
    /// Seconds since the last steer.
    elapsed: f32,
    /// An `evade` whose target is lost: there is nothing to run from.
    held: bool,
    /// The target entity and pose to store for the next steer's velocity.
    track: Option<(EntityId, [f32; 3])>,
}

fn flight_of(
    world: &World,
    entity: EntityId,
    agent: &NavAgent,
    goal: Option<NavGoal>,
    slot: Option<&FormationSlot>,
    stored: Option<NavSteering>,
    elapsed: f32,
) -> Flight {
    if !agent.flying {
        return Flight::default();
    }
    let plane = world
        .get::<ThrustMotor>(entity)
        .ok()
        .flatten()
        .and_then(|motor| motor.plane)
        .map(|plane| plane.axes);
    let fixed = goal.map(|g| g.at).or(slot.map(|s| s.at));
    let chases = matches!(
        agent.behaviour,
        NavBehaviour::Pursue | NavBehaviour::Evade | NavBehaviour::Orbit
    );
    let track = agent
        .target_entity
        .filter(|&target| fixed.is_none() && chases && target != entity && world.is_alive(target))
        .and_then(|target| Some((target, world_transform(world, target)?.trs.translation)));
    let aim_velocity = match (track, stored) {
        (Some((target, at)), Some(stored)) if stored.tracked == Some(target) && elapsed > 0.0 => {
            std::array::from_fn(|i| (at[i] - stored.tracked_at[i]) / elapsed)
        }
        _ => [0.0; 3],
    };
    Flight {
        plane,
        aim: fixed.or(track.map(|(_, at)| at)).unwrap_or(agent.target),
        aim_velocity,
        elapsed,
        held: agent.behaviour == NavBehaviour::Evade && fixed.is_none() && track.is_none(),
        track,
    }
}

/// One class's derived state as the parallel steering phase reads it.
struct ClassView<'a> {
    grid: Option<&'a NavGrid>,
    cache: &'a FlowCache,
    table: &'a LinkTable,
    blockers: &'a BlockerTable,
    height: f32,
}

/// Tells a routed agent its game-played link traversal is finished: the route continues from the link's
/// end (`index` moves to the waypoint after the link start, `status` back to `following`, `link` clears).
/// The game moves the body to the link's end first; the engine never does.
///
/// # Errors
/// `L4146` when the entity has no `NavRoute`, or its route is not `at_link`.
///
/// # Example
/// ```
/// use ludion_engine::{Engine, nav_link_done};
///
/// let mut engine = Engine::builder().build().unwrap();
/// let agent = engine.world_mut().spawn();
/// // No route, so nothing is waiting at a link.
/// let err = nav_link_done(engine.world_mut(), agent).unwrap_err();
/// assert_eq!(err.code.as_str(), "L4146");
/// ```
pub fn nav_link_done(world: &mut World, agent: EntityId) -> Result<(), Diagnostic> {
    let not_at_link = || {
        Diagnostic::new(
            code::NAV_NOT_AT_LINK,
            format!("entity {agent:?} is not stopped at a nav link"),
        )
        .with_help("call `nav_link_done` only while its `NavRoute.status` is `at_link`; `ludion explain L4146`")
    };
    let Ok(Some(route)) = world.get_mut::<NavRoute>(agent) else {
        return Err(not_at_link());
    };
    if route.status != NavRouteStatus::AtLink {
        return Err(not_at_link());
    }
    let last = route.waypoints.len().saturating_sub(1) as u32;
    route.index = (route.index + 1).min(last);
    route.status = NavRouteStatus::Following;
    route.link = None;
    Ok(())
}

/// A route's `index`, `status`, `link` and `blocker` after this tick's steering.
#[derive(Clone, Copy, PartialEq)]
struct Advance {
    index: u32,
    status: NavRouteStatus,
    link: Option<EntityId>,
    blocker: Option<EntityId>,
}

/// The lowest `interact` blocker whose region the leg from waypoint `at` enters, `None` once the waypoint after
/// `at` is no longer inside one.
fn blocker_at(
    grid: &NavGrid,
    table: &BlockerTable,
    route: &NavRoute,
    at: usize,
) -> Option<EntityId> {
    let node = grid.node_at(*route.waypoints.get(at + 1)?)?;
    table.entries.get(grid.stop_tag(node)? as usize).copied()
}

/// Whether the first blocker stop still ahead on `route` now enters a blocked region.
fn pending_blocker_blocked(grid: &NavGrid, route: &NavRoute) -> bool {
    route
        .blockers
        .iter()
        .find(|&&i| i >= route.index)
        .and_then(|&i| route.waypoints.get(i as usize + 1))
        .and_then(|&p| grid.node_at(p))
        .is_some_and(|n| grid.mark(n) == NodeMark::Block)
}

/// Applies the plan phase's change and the steering advance to the stored [`NavRoute`].
fn write_route(world: &mut World, steer: &mut Steer, advance: Option<Advance>) {
    if steer.route_write == RouteWrite::Remove {
        let _ = world.remove::<NavRoute>(steer.entity);
        return;
    }
    let Some(route) = steer.route.as_mut() else {
        return;
    };
    let mut store = steer.route_write == RouteWrite::Store;
    if let Some(next) = advance
        && (route.index, route.status, route.link, route.blocker)
            != (next.index, next.status, next.link, next.blocker)
    {
        (route.index, route.status, route.link, route.blocker) =
            (next.index, next.status, next.link, next.blocker);
        store = true;
    }
    if !store {
        return;
    }
    match world.get_mut::<NavRoute>(steer.entity) {
        Ok(Some(slot)) => *slot = route.clone(),
        _ => {
            let _ = world.insert(steer.entity, route.clone());
        }
    }
}

/// Stores a member's [`FormationSlot`] status and rejoin route when the plan phase or its steering changed
/// them; `slot` and `at` stay `formation_step`'s.
fn write_slot(world: &mut World, steer: &mut Steer, rejoin_index: Option<u32>) {
    let Some(slot) = steer.slot.as_mut() else {
        return;
    };
    let mut store = steer.slot_write;
    if let Some(index) = rejoin_index
        && index != slot.rejoin_index
    {
        slot.rejoin_index = index;
        store = true;
    }
    if !store {
        return;
    }
    if let Ok(Some(out)) = world.get_mut::<FormationSlot>(steer.entity) {
        out.status = slot.status;
        out.rejoin.clone_from(&slot.rejoin);
        out.rejoin_index = slot.rejoin_index;
        out.rejoin_goal = slot.rejoin_goal;
        out.stall = slot.stall;
    }
}

/// Reads every [`NavObstacle`] pose (ascending entity, enabled or not) into its [`NavObstacleState`] and returns
/// the enabled ones. Velocity is the motion since the last tick, zero on the first.
fn update_obstacles(world: &mut World, ctx: &SystemCtx) -> Vec<ObstacleBody> {
    let mut found: Vec<(EntityId, NavObstacle)> = world
        .query_ids::<(&NavObstacle,)>()
        .map(|(id, (obstacle,))| (id, *obstacle))
        .collect();
    found.sort_by_key(|(entity, _)| *entity);
    let mut out = Vec::new();
    for (entity, obstacle) in found {
        let Some(position) = world_transform(world, entity).map(|t| t.trs.translation) else {
            continue;
        };
        let previous = world
            .get::<NavObstacleState>(entity)
            .ok()
            .flatten()
            .copied();
        let velocity = match previous {
            Some(state) if ctx.dt > 0.0 => {
                let mut v = [0.0f32; 3];
                for (axis, c) in v.iter_mut().enumerate() {
                    *c = (position[axis] - state.position[axis]) / ctx.dt;
                }
                v
            }
            _ => [0.0; 3],
        };
        let _ = world.insert(entity, NavObstacleState { position, velocity });
        if obstacle.enabled {
            out.push(ObstacleBody {
                position,
                velocity,
                radius: obstacle.radius,
            });
        }
    }
    out
}

/// The share of the avoidance `me` takes toward the agent `other`: a member of a queued unit gives way fully to
/// a member of a unit holding a span it waits for (`yields`, from [`yield_pairs`]), whatever either
/// member's role, unassigned included, and is ignored by it; within one unit, an unassigned member
/// gives way fully to a slotted mate and a settled member to a transiting mate (each ignored by the
/// other); otherwise the higher priority keeps its course.
fn responsibility(
    me: Option<Mate>,
    priority: u32,
    other: &Peer,
    yields: &[(EntityId, EntityId)],
) -> f32 {
    if let (Some(me), Some(mate)) = (me, other.mate)
        && me.unit != mate.unit
    {
        if yields.binary_search(&(me.unit, mate.unit)).is_ok() {
            return 1.0;
        }
        if yields.binary_search(&(mate.unit, me.unit)).is_ok() {
            return 0.0;
        }
    }
    if let (Some(me), Some(mate)) = (me, other.mate)
        && me.unit == mate.unit
    {
        use MateRole::{Settled, Transit, Unassigned};
        match (me.role, mate.role) {
            (Unassigned, Unassigned) => {}
            (Unassigned, _) | (Settled, Transit) => return 1.0,
            (_, Unassigned) | (Transit, Settled) => return 0.0,
            _ => {}
        }
    }
    if !other.has_avoidance || other.priority > priority {
        1.0
    } else if other.priority == priority {
        0.5
    } else {
        0.0
    }
}

fn steer_one(
    steer: &Steer,
    view: Option<&ClassView>,
    index: &Index3d,
    avoid: Option<&AvoidTable>,
    yields: &[(EntityId, EntityId)],
    scratch: &mut Vec<Neighbor>,
    avoid_scratch: &mut AvoidScratch,
) -> SteerOut {
    let Steer {
        entity, agent, pos, ..
    } = steer;
    // A walker of an unknown class stands still.
    if !agent.flying && steer.class.is_none() {
        return SteerOut {
            velocity: [0.0; 3],
            advance: None,
            rejoin_index: None,
        };
    }
    let grid = view.and_then(|v| v.grid);
    let table = view.map(|v| v.table);
    let cache = view.map(|v| v.cache);
    let mut advance = None;
    let mut rejoin_index = None;
    let unassigned = steer.goal.is_none()
        && steer
            .slot
            .as_ref()
            .is_some_and(|s| s.status == SlotStatus::Unassigned);
    let flight = &steer.flight;
    let mut velocity = if unassigned || (agent.flying && flight.held) {
        [0.0; 3]
    } else if agent.flying {
        behaviour_velocity(agent, *pos, flight.aim, flight.aim_velocity, flight.plane)
    } else if steer.goal.is_some() {
        let (velocity, adv) = seek_routed(steer, grid, table, view.map(|v| v.blockers));
        advance = adv;
        velocity
    } else if let Some(slot) = &steer.slot {
        let (velocity, index) = seek_member(steer, slot, grid);
        rejoin_index = index;
        velocity
    } else {
        seek_walking(steer, grid, cache)
    };
    // An agent traversing a link, or waiting at a blocker, stands exactly still.
    let waiting = |status| matches!(status, NavRouteStatus::AtLink | NavRouteStatus::AtBlocker);
    let at_link = match advance {
        Some(a) => waiting(a.status),
        None => steer.route.as_ref().is_some_and(|r| waiting(r.status)),
    };
    if let (Some(avoidance), Some(table), true) = (agent.avoidance, avoid, agent.flying) {
        velocity = avoid_flyer(
            steer,
            &avoidance,
            table,
            index,
            yields,
            velocity,
            scratch,
            avoid_scratch,
        );
    } else if let (Some(avoidance), Some(table), false, false) =
        (agent.avoidance, avoid, agent.flying, at_link)
    {
        let height = view.map_or(0.0, |v| v.height);
        let filter = Filter::new(agent.neighbor_layers).excluding(Handle::entity(*entity));
        // Flyers are dropped inside the query, so one never takes a `max_neighbors` slot.
        index.k_nearest_where(
            *pos,
            avoidance.max_neighbors as usize,
            steer.radius + table.max_body_radius + agent.speed * avoidance.horizon_s,
            &filter,
            |h, _| {
                !h.as_entity().is_some_and(|e| {
                    let found = table.flyers.binary_search_by_key(&e, |(id, _)| *id);
                    found.is_ok()
                })
            },
            scratch,
        );
        avoid_scratch.neighbors.clear();
        for n in scratch.iter() {
            let Some(other) = n.handle.as_entity() else {
                continue;
            };
            let Ok(slot) = table.bodies.binary_search_by_key(&other, |(e, _)| *e) else {
                continue;
            };
            let body = &table.bodies[slot].1;
            if (n.center[1] - pos[1]).abs() > height {
                continue;
            }
            let responsibility = responsibility(steer.mate, avoidance.priority, &body.peer, yields);
            avoid_scratch.neighbors.push(AvoidNeighbor {
                position: [n.center[0], n.center[2]],
                velocity: body.velocity,
                radius: body.radius,
                responsibility,
            });
        }
        let reach = steer.radius + table.max_body_radius + agent.speed * avoidance.horizon_s;
        for obstacle in &table.obstacles {
            let dx = obstacle.position[0] - pos[0];
            let dz = obstacle.position[2] - pos[2];
            if dx * dx + dz * dz > reach * reach || (obstacle.position[1] - pos[1]).abs() > height {
                continue;
            }
            avoid_scratch.neighbors.push(AvoidNeighbor {
                position: [obstacle.position[0], obstacle.position[2]],
                velocity: [obstacle.velocity[0], obstacle.velocity[2]],
                radius: obstacle.radius,
                responsibility: 1.0,
            });
        }
        let me = AvoidAgent {
            position: [pos[0], pos[2]],
            velocity: [steer.velocity[0], steer.velocity[2]],
            preferred: [velocity[0], velocity[2]],
            radius: steer.radius,
            max_speed: agent.speed,
            horizon_s: avoidance.horizon_s,
            dt: table.dt,
        };
        let avoided = avoid_velocity(&me, &avoid_scratch.neighbors, &mut avoid_scratch.lines);
        let speed = sqrt(avoided[0] * avoided[0] + avoided[1] * avoided[1]);
        let on_grid = grid.is_some_and(|g| {
            speed <= 1e-6 || {
                let step = g.params().cell_size / speed;
                walkable_line(
                    g,
                    *pos,
                    [
                        pos[0] + avoided[0] * step,
                        pos[1],
                        pos[2] + avoided[1] * step,
                    ],
                )
            }
        });
        if on_grid {
            velocity = [avoided[0], 0.0, avoided[1]];
        }
    } else if agent.neighbor_layers != 0 && agent.separation_neighbors > 0 && !at_link {
        let filter = Filter::new(agent.neighbor_layers).excluding(Handle::entity(*entity));
        index.k_nearest(
            *pos,
            agent.separation_neighbors as usize,
            agent.separation_radius,
            &filter,
            scratch,
        );
        let mut push = [0.0f32; 3];
        for n in scratch.iter() {
            for (axis, p) in push.iter_mut().enumerate() {
                *p += pos[axis] - n.center[axis];
            }
        }
        if !agent.flying {
            push[1] = 0.0;
        }
        for (v, p) in velocity.iter_mut().zip(push) {
            *v += p * agent.separation_strength;
        }
    }
    if agent.flying {
        velocity = onto_plane(velocity, flight.plane);
        if let Some(rate) = agent.turn_rate_deg {
            let max_angle = rate.to_radians() * flight.elapsed;
            velocity = limit_turn(steer.velocity, velocity, max_angle, flight.plane);
        }
    }
    SteerOut {
        velocity,
        advance,
        rejoin_index,
    }
}

/// An avoiding flyer's velocity for `preferred`, its behaviour's velocity: ORCA among the flyers in its
/// index neighbourhood and the obstacles, under the static faces it looks ahead to. A planar flyer
/// solves in its plane, ignoring what passes over or under it.
#[allow(clippy::too_many_arguments)]
fn avoid_flyer(
    steer: &Steer,
    avoidance: &NavAvoidance,
    table: &AvoidTable,
    index: &Index3d,
    yields: &[(EntityId, EntityId)],
    preferred: [f32; 3],
    scratch: &mut Vec<Neighbor>,
    avoid_scratch: &mut AvoidScratch,
) -> [f32; 3] {
    let Steer {
        entity, agent, pos, ..
    } = steer;
    let plane = steer.flight.plane;
    let radius = avoidance.radius.unwrap_or(0.0);
    let reach = radius + table.max_flyer_radius + agent.speed * avoidance.horizon_s;
    let preferred = onto_plane(preferred, plane);
    let level = |at: [f32; 3], other: f32| {
        plane.is_none_or(|plane| {
            let off = sub3(
                sub3(at, *pos),
                from_plane(in_plane(sub3(at, *pos), plane), plane),
            );
            off.iter().all(|c| c.abs() <= radius + other)
        })
    };

    // Coincident centres give a solver no way out, so the pair is told apart by entity order along X,
    // which lies in both planes. An obstacle counts as the greater.
    let apart = |at: [f32; 3], greater: bool| {
        let off = sub3(at, *pos);
        if off[0] * off[0] + off[1] * off[1] + off[2] * off[2] > COINCIDENT * COINCIDENT {
            return at;
        }
        let side = if greater { 1.0 } else { -1.0 };
        [pos[0] + side * COINCIDENT_NUDGE, pos[1], pos[2]]
    };

    let neighbors = &mut avoid_scratch.neighbors3;
    neighbors.clear();
    let filter = Filter::new(agent.neighbor_layers).excluding(Handle::entity(*entity));
    let find = |id: EntityId| table.flyers.binary_search_by_key(&id, |(e, _)| *e);
    index.k_nearest_where(
        *pos,
        avoidance.max_neighbors as usize,
        reach,
        &filter,
        |h, center| {
            let flyer = h.as_entity().and_then(|e| find(e).ok());
            flyer.is_some_and(|i| level(center, table.flyers[i].1.radius))
        },
        scratch,
    );
    for n in scratch.iter() {
        let Some(other) = n.handle.as_entity() else {
            continue;
        };
        let Ok(found) = find(other) else {
            continue;
        };
        let body = &table.flyers[found].1;
        neighbors.push(AvoidNeighbor3 {
            position: apart(n.center, other > *entity),
            velocity: body.velocity,
            radius: body.radius,
            responsibility: responsibility(steer.mate, avoidance.priority, &body.peer, yields),
        });
    }
    for obstacle in &table.obstacles {
        let away = onto_plane(sub3(obstacle.position, *pos), plane);
        let far = away[0] * away[0] + away[1] * away[1] + away[2] * away[2] > reach * reach;
        if !far && level(obstacle.position, obstacle.radius) {
            neighbors.push(AvoidNeighbor3 {
                position: apart(obstacle.position, true),
                velocity: obstacle.velocity,
                radius: obstacle.radius,
                responsibility: 1.0,
            });
        }
    }

    avoid_scratch.fixed.clear();
    let preferred = match table.physics {
        Some(physics) => look_ahead(
            physics,
            &LookAhead {
                entity: *entity,
                pos: *pos,
                radius,
                speed: agent.speed,
                horizon_s: avoidance.horizon_s,
                plane,
            },
            preferred,
            steer.velocity,
            &mut avoid_scratch.fixed,
        ),
        None => preferred,
    };

    let Some(plane) = plane else {
        let me = AvoidAgent3 {
            position: *pos,
            velocity: steer.velocity,
            preferred,
            radius,
            max_speed: agent.speed,
            horizon_s: avoidance.horizon_s,
            dt: table.dt,
        };
        return avoid_velocity_3d(
            &me,
            &avoid_scratch.fixed,
            neighbors,
            &mut avoid_scratch.planes,
            &mut avoid_scratch.relaxed,
        );
    };
    avoid_scratch.neighbors.clear();
    avoid_scratch
        .neighbors
        .extend(neighbors.iter().map(|n| AvoidNeighbor {
            position: in_plane(n.position, plane),
            velocity: in_plane(n.velocity, plane),
            radius: n.radius,
            responsibility: n.responsibility,
        }));
    avoid_scratch.fixed_lines.clear();
    avoid_scratch
        .fixed_lines
        .extend(avoid_scratch.fixed.iter().map(|c| line_in(c, plane)));
    let me = AvoidAgent {
        position: in_plane(*pos, plane),
        velocity: in_plane(steer.velocity, plane),
        preferred: in_plane(preferred, plane),
        radius,
        max_speed: agent.speed,
        horizon_s: avoidance.horizon_s,
        dt: table.dt,
    };
    from_plane(
        avoid_velocity_with(
            &me,
            &avoid_scratch.fixed_lines,
            &avoid_scratch.neighbors,
            &mut avoid_scratch.lines,
        ),
        plane,
    )
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// A walking formation member's seek under its [`MemberMode`], checked by a one-cell walk on the grid (a
/// failed check stands it still). Returns the velocity and, while rejoining, the route's next index.
fn seek_member(
    steer: &Steer,
    slot: &FormationSlot,
    grid: Option<&NavGrid>,
) -> ([f32; 3], Option<u32>) {
    let Some(grid) = grid else {
        return ([0.0; 3], None);
    };
    let (agent, pos) = (&steer.agent, steer.pos);
    let offset = |p: [f32; 3]| [p[0] - pos[0], p[2] - pos[2]];
    let dist = |o: [f32; 2]| sqrt(o[0] * o[0] + o[1] * o[1]);
    // A rejoining member on a blocked node is walking off it: links into blocked nodes are cut, so
    // its one-cell check is the floor-geometry step instead.
    let escaping =
        steer.member == MemberMode::Rejoin && grid.node_at(pos).is_some_and(|n| grid.is_blocked(n));
    // `arrive_radius` can exceed half a cell, which would stop an escaping member short of the open
    // node, still on the blocked one; strictly under half a cell, so a member on the edge the two
    // nodes share keeps stepping.
    let arrive = if escaping {
        agent.arrive_radius.min(0.49 * grid.params().cell_size)
    } else {
        agent.arrive_radius
    };
    let seek = |target: [f32; 3]| -> Option<[f32; 3]> {
        let o = offset(target);
        let d = dist(o);
        if d <= arrive || d <= 0.0 {
            return Some([0.0; 3]);
        }
        let dir = [o[0] / d, o[1] / d];
        let step = grid.params().cell_size;
        let ahead = [pos[0] + dir[0] * step, pos[1], pos[2] + dir[1] * step];
        let walkable = if escaping {
            floor_step(grid, pos, ahead)
        } else {
            walkable_line(grid, pos, ahead)
        };
        walkable.then_some([dir[0] * agent.speed, 0.0, dir[1] * agent.speed])
    };
    let here = grid.node_at(pos).map(|n| grid.node_pos(n));
    match steer.member {
        MemberMode::Stand => ([0.0; 3], None),
        // The plan phase found the line to `at` walkable; when the one-cell check toward `at` still
        // fails, the slot's node centre is the one to walk to.
        MemberMode::Direct => {
            let velocity = seek(slot.at)
                .or_else(|| grid.node_at(slot.at).and_then(|n| seek(grid.node_pos(n))))
                .unwrap_or([0.0; 3]);
            (velocity, None)
        }
        MemberMode::Rejoin => {
            // An escaping member stands on the open node before anything else steers it: it never
            // passes the escape's last point, nor falls through to the slot.
            let (pass, end) = if escaping {
                (
                    0.5 * grid.params().cell_size,
                    slot.rejoin.len().saturating_sub(1),
                )
            } else {
                (
                    agent.arrive_radius.max(0.5 * grid.params().cell_size),
                    slot.rejoin.len(),
                )
            };
            let mut at = slot.rejoin_index as usize;
            while at < end && dist(offset(slot.rejoin[at])) <= pass {
                at += 1;
            }
            // Past the last waypoint the member heads for the slot itself; the next tick goes direct.
            let target = slot.rejoin.get(at).copied().unwrap_or(slot.at);
            // Avoidance can push a member off a leg string-pulled from a node centre, so its one-cell
            // check fails at a corner: it steps back to its node centre, then the previous waypoint.
            let velocity = seek(target)
                .or_else(|| (!escaping).then(|| here.and_then(seek)).flatten())
                .or_else(|| {
                    (!escaping && at > 0)
                        .then(|| slot.rejoin.get(at - 1).copied().and_then(seek))
                        .flatten()
                })
                .unwrap_or([0.0; 3]);
            (velocity, Some(at as u32))
        }
        MemberMode::Trail => (
            seek(steer.trail_target)
                .or_else(|| here.and_then(seek))
                .unwrap_or([0.0; 3]),
            None,
        ),
    }
}

/// A routed walker seeks the waypoint it is on, advancing past the ones it reaches; only a `following`
/// route moves. Returns the velocity and the route's `(index, status)` after this tick.
fn seek_routed(
    steer: &Steer,
    grid: Option<&NavGrid>,
    table: Option<&LinkTable>,
    blockers: Option<&BlockerTable>,
) -> ([f32; 3], Option<Advance>) {
    let (Some(grid), Some(route)) = (grid, &steer.route) else {
        return ([0.0; 3], None);
    };
    let waypoints = &route.waypoints;
    if !matches!(
        route.status,
        NavRouteStatus::Following | NavRouteStatus::AtBlocker
    ) || waypoints.is_empty()
    {
        return ([0.0; 3], None);
    }
    let at_blocker = |at: usize| {
        let entity = blocker_at(grid, blockers?, route, at)?;
        Some(Advance {
            index: at as u32,
            status: NavRouteStatus::AtBlocker,
            link: None,
            blocker: Some(entity),
        })
    };
    // A walker stopped at a blocker stays while its region is still an `interact` blocker; otherwise it
    // continues as a following route from the same waypoint.
    if route.status == NavRouteStatus::AtBlocker
        && let Some(stay) = at_blocker((route.index as usize).min(waypoints.len() - 1))
    {
        return ([0.0; 3], Some(stay));
    }
    let (agent, pos) = (&steer.agent, steer.pos);
    let last = waypoints.len() - 1;
    let offset = |i: usize| [waypoints[i][0] - pos[0], waypoints[i][2] - pos[2]];
    let dist = |i: usize| {
        let o = offset(i);
        sqrt(o[0] * o[0] + o[1] * o[1])
    };
    let mut at = (route.index as usize).min(last);
    if at == last && dist(last) <= agent.arrive_radius {
        return (
            [0.0; 3],
            Some(Advance {
                index: at as u32,
                status: NavRouteStatus::Arrived,
                link: None,
                blocker: None,
            }),
        );
    }
    let pass = agent.arrive_radius.max(0.5 * grid.params().cell_size);
    while at < last && dist(at) <= pass {
        if route.links.contains(&(at as u32))
            && let Some(link) =
                table.and_then(|t| t.resolve(grid, waypoints[at], waypoints[at + 1]))
        {
            return (
                [0.0; 3],
                Some(Advance {
                    index: at as u32,
                    status: NavRouteStatus::AtLink,
                    link: Some(link),
                    blocker: None,
                }),
            );
        }
        if route.blockers.contains(&(at as u32))
            && let Some(stop) = at_blocker(at)
        {
            return ([0.0; 3], Some(stop));
        }
        at += 1;
    }
    let d = dist(at);
    let advance = Some(Advance {
        index: at as u32,
        status: NavRouteStatus::Following,
        link: None,
        blocker: None,
    });
    if d <= 0.0 {
        return ([0.0; 3], advance);
    }
    let o = offset(at);
    (
        [o[0] / d * agent.speed, 0.0, o[1] / d * agent.speed],
        advance,
    )
}

/// Whether a gated agent is exempt from its `AiRate`: a formation member, or a member of a movement unit
/// (a live group entity with a `NavGroup` or `Formation`). Members are coupled every tick through
/// slot status, rejoin stall timers and mate yields.
fn steer_exempt(world: &World, entity: EntityId, slot: &Option<FormationSlot>) -> bool {
    slot.is_some()
        || world
            .get::<GroupMember>(entity)
            .ok()
            .flatten()
            .and_then(|m| m.group)
            .is_some_and(|g| world.has::<NavGroup>(g) || world.has::<Formation>(g))
}

/// Whether an off-phase gated agent must steer anyway: its next point is within the distance it covers in
/// one period (plus the arrive radius), so coasting could overshoot a corner or orbit its target. A goal
/// walker wakes to plan at once when it has no route yet, its route is retrying, or its goal moved to
/// another cell (`plan_reason`'s test, so a goal nudged within a cell every tick does not wake it).
fn wake(steer: &Steer, grid: Option<&NavGrid>, period: u32, dt: f32) -> bool {
    let agent = &steer.agent;
    let reach = agent.arrive_radius + agent.speed * period.max(1) as f32 * dt;
    let pos = steer.pos;
    let next = if agent.flying {
        steer.flight.aim
    } else if let Some(goal) = &steer.goal {
        let Some(route) = &steer.route else {
            return true;
        };
        let goal_moved = grid.is_some_and(|g| g.cell_of(goal.at) != g.cell_of(route.goal));
        if route.status == NavRouteStatus::Planning || goal_moved {
            return true;
        }
        if route.status != NavRouteStatus::Following {
            return false;
        }
        let Some(last) = route.waypoints.len().checked_sub(1) else {
            return false;
        };
        route.waypoints[(route.index as usize).min(last)]
    } else {
        agent.target
    };
    let [dx, dy, dz] = onto_plane(
        [
            next[0] - pos[0],
            if agent.flying { next[1] - pos[1] } else { 0.0 },
            next[2] - pos[2],
        ],
        steer.flight.plane,
    );
    dx * dx + dy * dy + dz * dz <= reach * reach
}

fn seek_walking(steer: &Steer, grid: Option<&NavGrid>, cache: Option<&FlowCache>) -> [f32; 3] {
    let (agent, pos) = (&steer.agent, steer.pos);
    let Some(grid) = grid else {
        return [0.0; 3];
    };
    let to = [agent.target[0] - pos[0], agent.target[2] - pos[2]];
    let d = sqrt(to[0] * to[0] + to[1] * to[1]);
    if d <= agent.arrive_radius || d <= 0.0 {
        return [0.0; 3];
    }
    let dir = steer
        .node
        .and_then(|node| cache?.get(node))
        .and_then(|field| field.flow_at(grid, pos))
        .unwrap_or([to[0] / d, to[1] / d]);
    [dir[0] * agent.speed, 0.0, dir[1] * agent.speed]
}

/// Metres around the camera inside which the `nav` view draws grid nodes and flow arrows.
const NAV_VIEW_RADIUS: f32 = 30.0;
/// Most segments the `nav` view draws; the grid is drawn last, so it is what gets truncated.
const NAV_MAX_SEGMENTS: usize = 200_000;
/// Metres the `nav` lines sit above the floor.
pub(crate) const NAV_LIFT: f32 = 0.05;
/// Extra metres each class past the first sits higher, so overlapping class grids do not z-fight.
pub(crate) const CLASS_LIFT: f32 = 0.03;

/// Which `nav` parts [`debug_lines`] draws.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NavDebugParts {
    pub(crate) grid: bool,
    pub(crate) routes: bool,
    pub(crate) flow: bool,
    pub(crate) links: bool,
    pub(crate) blockers: bool,
}

const ROUTE_AHEAD: [f32; 4] = [0.0, 0.85, 0.85, 1.0];
const ROUTE_PARTIAL: [f32; 4] = [1.0, 0.55, 0.1, 1.0];
const ROUTE_UNREACHABLE: [f32; 4] = [1.0, 0.15, 0.15, 1.0];
pub(crate) const FLOW_COLOR: [f32; 4] = [1.0, 0.85, 0.1, 1.0];
pub(crate) const NODE_COLOR: [f32; 4] = [0.7, 0.7, 0.7, 1.0];
pub(crate) const LINK_FLAT_COLOR: [f32; 4] = [0.5, 0.5, 0.5, 1.0];
pub(crate) const LINK_STEP_COLOR: [f32; 4] = [0.3, 0.3, 0.3, 1.0];
pub(crate) const LINK_OFFMESH_COLOR: [f32; 4] = [1.0, 0.2, 0.9, 1.0];
pub(crate) const LINK_UNSNAPPED_COLOR: [f32; 4] = [1.0, 0.1, 0.1, 1.0];
pub(crate) const BLOCK_COLOR: [f32; 4] = [1.0, 0.15, 0.15, 1.0];
pub(crate) const COST_COLOR: [f32; 4] = [1.0, 0.6, 0.1, 1.0];
pub(crate) const INTERACT_COLOR: [f32; 4] = [0.2, 0.5, 1.0, 1.0];
/// Grid tints for the classes past the first, in class order, cycling.
pub(crate) const CLASS_PALETTE: [[f32; 3]; 6] = [
    [0.2, 0.6, 1.0],
    [1.0, 0.55, 0.1],
    [0.3, 0.9, 0.3],
    [0.8, 0.3, 1.0],
    [1.0, 0.9, 0.2],
    [0.2, 0.9, 0.9],
];
/// Segments of a link arc.
const LINK_ARC_SEGMENTS: usize = 12;
/// The 12 edges of a box whose corner `i` has bit 0/1/2 set for the max x/y/z side.
const BOX_EDGES: [[usize; 2]; 12] = [
    [0, 1],
    [2, 3],
    [4, 5],
    [6, 7],
    [0, 2],
    [1, 3],
    [4, 6],
    [5, 7],
    [0, 4],
    [1, 5],
    [2, 6],
    [3, 7],
];

fn lifted(p: [f32; 3], lift: f32) -> [f32; 3] {
    [p[0], p[1] + lift, p[2]]
}

pub(crate) fn dim(color: [f32; 4]) -> [f32; 4] {
    [color[0] * 0.4, color[1] * 0.4, color[2] * 0.4, color[3]]
}

fn within(eye: Option<[f32; 3]>, p: [f32; 3]) -> bool {
    eye.is_none_or(|e| {
        let d = [p[0] - e[0], p[1] - e[1], p[2] - e[2]];
        d[0] * d[0] + d[1] * d[1] + d[2] * d[2] <= NAV_VIEW_RADIUS * NAV_VIEW_RADIUS
    })
}

/// The entities with a `T`, ascending.
fn entities_with<T: ludion_ecs::Component>(world: &World) -> Vec<EntityId> {
    let mut ids: Vec<EntityId> = world.entities().filter(|id| world.has::<T>(*id)).collect();
    ids.sort_unstable();
    ids
}

/// The distinct nodes on class `k`'s grid that walking agents of class `k` without a `NavGoal` head for,
/// ascending: the flow fields they read.
fn flow_targets(world: &World, nav: &Nav, k: usize) -> Vec<NodeId> {
    let Some(grid) = nav.grids.get(k) else {
        return Vec::new();
    };
    let mut targets: Vec<NodeId> = world
        .entities()
        .filter(|id| !world.has::<NavGoal>(*id) && !world.has::<FormationSlot>(*id))
        .filter_map(|id| {
            let agent = world.get::<NavAgent>(id).ok().flatten()?;
            (!agent.flying && nav.config.class_index(&agent.class) == Some(k))
                .then(|| grid.node_at(agent.target))
                .flatten()
        })
        .collect();
    targets.sort_unstable();
    targets.dedup();
    targets
}

/// A link arc's points from `from` to `to`: a quadratic Bézier raised at the midpoint, plus its end tangent.
fn link_arc(from: [f32; 3], to: [f32; 3]) -> (Vec<[f32; 3]>, [f32; 3]) {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len = sqrt(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
    let rise = (0.5 * len).clamp(0.3, 2.0);
    let control = [
        0.5 * (from[0] + to[0]),
        0.5 * (from[1] + to[1]) + rise,
        0.5 * (from[2] + to[2]),
    ];
    let at = |t: f32| {
        let (a, b, c) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t);
        [
            a * from[0] + b * control[0] + c * to[0],
            a * from[1] + b * control[1] + c * to[1],
            a * from[2] + b * control[2] + c * to[2],
        ]
    };
    #[allow(clippy::cast_precision_loss)]
    let points = (0..=LINK_ARC_SEGMENTS)
        .map(|i| at(i as f32 / LINK_ARC_SEGMENTS as f32))
        .collect();
    (
        points,
        [to[0] - control[0], to[1] - control[1], to[2] - control[2]],
    )
}

/// The two arrowhead segments of an arrow whose tip is at `tip` heading along `dir`.
fn arrow_head(tip: [f32; 3], dir: [f32; 3], color: [f32; 4]) -> [DebugSegment; 2] {
    let len = sqrt(dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]);
    let dir = if len > f32::EPSILON {
        [dir[0] / len, dir[1] / len, dir[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    };
    let up = if dir[1].abs() > 0.9 {
        [1.0, 0.0, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let side = [
        dir[1] * up[2] - dir[2] * up[1],
        dir[2] * up[0] - dir[0] * up[2],
        dir[0] * up[1] - dir[1] * up[0],
    ];
    let side_len =
        sqrt(side[0] * side[0] + side[1] * side[1] + side[2] * side[2]).max(f32::EPSILON);
    let (head, wing) = (0.3_f32, 0.12_f32);
    let [sx, sy, sz] = side.map(|c| c / side_len * wing);
    let base = [
        tip[0] - dir[0] * head,
        tip[1] - dir[1] * head,
        tip[2] - dir[2] * head,
    ];
    [
        DebugSegment {
            a: tip,
            b: [base[0] + sx, base[1] + sy, base[2] + sz],
            color,
        },
        DebugSegment {
            a: tip,
            b: [base[0] - sx, base[1] - sy, base[2] - sz],
            color,
        },
    ]
}

/// The `NavLink` arcs: magenta, red where an end snaps for no class the link serves, dim where the link
/// is disabled or serves no defined class. Never culled.
fn link_lines(world: &World, nav: Option<&Nav>, lines: &mut Vec<DebugSegment>) {
    for id in entities_with::<NavLink>(world) {
        let Ok(Some(link)) = world.get::<NavLink>(id) else {
            continue;
        };
        let affine = crate::hierarchy::world_affine(world, id);
        let posed = |p: [f32; 3]| affine.as_ref().map_or(p, |a| a.transform_point(p));
        let (from, to) = (posed(link.from), posed(link.to));
        if !from.iter().chain(to.iter()).all(|c| c.is_finite()) {
            continue;
        }
        let mut color = LINK_OFFMESH_COLOR;
        if let Some(nav) = nav.filter(|n| !n.grids.is_empty()) {
            let served: Vec<usize> = (0..nav.grids.len().min(nav.classes.len()))
                .filter(|&k| link_serves(link, &nav.classes[k]))
                .collect();
            let snaps = |p: [f32; 3]| {
                served
                    .iter()
                    .any(|&k| snap_link_end(&nav.grids[k], p, link.snap_radius).is_some())
            };
            if !link.enabled || served.is_empty() {
                color = dim(color);
            } else if !snaps(from) || !snaps(to) {
                color = LINK_UNSNAPPED_COLOR;
            }
        } else if !link.enabled {
            color = dim(color);
        }
        let (points, tangent) = link_arc(from, to);
        for pair in points.windows(2) {
            lines.push(DebugSegment {
                a: pair[0],
                b: pair[1],
                color,
            });
        }
        lines.extend(arrow_head(to, tangent, color));
        if link.bidirectional {
            let back = [
                from[0] - points[1][0],
                from[1] - points[1][1],
                from[2] - points[1][2],
            ];
            lines.extend(arrow_head(from, back, color));
        }
    }
}

/// The `NavBlocker` boxes as authored (not the inflated node coverage), by mode, dim when disabled.
fn blocker_lines(world: &World, lines: &mut Vec<DebugSegment>) {
    for id in entities_with::<NavBlocker>(world) {
        let Ok(Some(blocker)) = world.get::<NavBlocker>(id) else {
            continue;
        };
        let NavBlockerShape::Box { half_extents: h } = blocker.shape;
        let pose = world_transform(world, id).map_or(Trs::IDENTITY, |p| p.trs);
        let affine = pose.to_affine();
        let corners: [[f32; 3]; 8] = std::array::from_fn(|corner| {
            affine.transform_point([
                if corner & 1 == 0 { -h[0] } else { h[0] },
                if corner & 2 == 0 { -h[1] } else { h[1] },
                if corner & 4 == 0 { -h[2] } else { h[2] },
            ])
        });
        if !corners.iter().flatten().all(|c| c.is_finite()) {
            continue;
        }
        let base = match blocker.mode {
            NavBlockerMode::Block => BLOCK_COLOR,
            NavBlockerMode::Cost => COST_COLOR,
            NavBlockerMode::Interact => INTERACT_COLOR,
        };
        let color = if blocker.enabled { base } else { dim(base) };
        for [a, b] in BOX_EDGES {
            lines.push(DebugSegment {
                a: corners[a],
                b: corners[b],
                color,
            });
        }
    }
}

/// The `nav` debug category, drawn at extraction from the [`Nav`] resource and the `NavRoute`, `NavAgent`,
/// `NavLink` and `NavBlocker` components; read-only, it never builds a field. Order: routes, link arcs,
/// blocker boxes (all never culled), then each class's flow arrows, then each class's grid, so
/// [`NAV_MAX_SEGMENTS`] only ever truncates the grid and drops the later classes first. Class 0 keeps the
/// grey grid; class `k` past it is tinted from [`CLASS_PALETTE`] and lifted a further [`CLASS_LIFT`] per class.
/// Flow arrows and grid nodes within [`NAV_VIEW_RADIUS`] of `eye` are drawn (all of them when `eye` is `None`).
pub(crate) fn debug_lines(
    world: &World,
    parts: NavDebugParts,
    eye: Option<[f32; 3]>,
) -> Vec<DebugSegment> {
    let mut lines = Vec::new();
    let seg = |a, b, color| DebugSegment { a, b, color };
    let up = |p| lifted(p, NAV_LIFT);
    if parts.routes {
        for id in entities_with::<NavRoute>(world) {
            let Ok(Some(route)) = world.get::<NavRoute>(id) else {
                continue;
            };
            let index = (route.index as usize).min(route.waypoints.len());
            let ahead = if route.partial {
                ROUTE_PARTIAL
            } else {
                ROUTE_AHEAD
            };
            let behind = [ahead[0] * 0.4, ahead[1] * 0.4, ahead[2] * 0.4, 1.0];
            let done = &route.waypoints[..route.waypoints.len().min(index + 1)];
            for pair in done.windows(2) {
                lines.push(seg(up(pair[0]), up(pair[1]), behind));
            }
            if let Some(pose) = world_transform(world, id) {
                let mut at = up(pose.trs.translation);
                for waypoint in route.waypoints.iter().skip(index) {
                    lines.push(seg(at, up(*waypoint), ahead));
                    at = up(*waypoint);
                }
            }
            let color = if route.status == NavRouteStatus::Unreachable {
                ROUTE_UNREACHABLE
            } else {
                ahead
            };
            let g = up(route.goal);
            for axis in [[0.15, 0.0, 0.0], [0.0, 0.0, 0.15]] {
                let a = [g[0] - axis[0], g[1], g[2] - axis[2]];
                let b = [g[0] + axis[0], g[1], g[2] + axis[2]];
                lines.push(seg(a, b, color));
            }
        }
    }
    let nav = world.resource::<Nav>();
    if parts.links {
        link_lines(world, nav, &mut lines);
    }
    if parts.blockers {
        blocker_lines(world, &mut lines);
    }
    let Some(nav) = nav else {
        return lines;
    };
    if parts.flow {
        let (cos, sin) = (0.866_025_4_f32, 0.5_f32);
        for (k, grid) in nav.grids.iter().enumerate() {
            let cell = grid.params().cell_size;
            for target in flow_targets(world, nav, k) {
                let Some(field) = nav.caches.get(k).and_then(|cache| cache.get(target)) else {
                    continue;
                };
                for &node in field.reached() {
                    let p = up(grid.node_pos(NodeId(node)));
                    let flow = field.flow(NodeId(node));
                    if flow == [0.0; 2] || !within(eye, p) {
                        continue;
                    }
                    let len = 0.4 * cell;
                    let tip = [p[0] + flow[0] * len, p[1], p[2] + flow[1] * len];
                    lines.push(seg(p, tip, FLOW_COLOR));
                    for sign in [1.0_f32, -1.0] {
                        let (bx, bz) = (-flow[0], -flow[1]);
                        let (s, c) = (sin * sign, cos);
                        let head = [
                            tip[0] + 0.3 * len * (bx * c - bz * s),
                            p[1],
                            tip[2] + 0.3 * len * (bx * s + bz * c),
                        ];
                        lines.push(seg(tip, head, FLOW_COLOR));
                    }
                }
            }
        }
    }
    if parts.grid {
        for (k, grid) in nav.grids.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let lift = NAV_LIFT + CLASS_LIFT * k as f32;
            let tint = |color: [f32; 4], scale: f32| {
                if k == 0 {
                    color
                } else {
                    let t = CLASS_PALETTE[(k - 1) % CLASS_PALETTE.len()];
                    [t[0] * scale, t[1] * scale, t[2] * scale, 1.0]
                }
            };
            let (node_color, flat_color, step_color) = (
                tint(NODE_COLOR, 1.0),
                tint(LINK_FLAT_COLOR, 0.6),
                tint(LINK_STEP_COLOR, 0.35),
            );
            let half = 0.2 * grid.params().cell_size;
            'nodes: for n in 0..grid.node_count() {
                #[allow(clippy::cast_possible_truncation)]
                let id = NodeId(n as u32);
                let p = grid.node_pos(id);
                if !within(eye, p) {
                    continue;
                }
                let q = lifted(p, lift);
                let cross = [
                    seg(
                        [q[0] - half, q[1], q[2]],
                        [q[0] + half, q[1], q[2]],
                        node_color,
                    ),
                    seg(
                        [q[0], q[1], q[2] - half],
                        [q[0], q[1], q[2] + half],
                        node_color,
                    ),
                ];
                for line in cross {
                    if lines.len() >= NAV_MAX_SEGMENTS {
                        break 'nodes;
                    }
                    lines.push(line);
                }
                for dir in 0..8 {
                    let Some(other) = grid.link(id, dir).filter(|other| *other > id) else {
                        continue;
                    };
                    if lines.len() >= NAV_MAX_SEGMENTS {
                        break 'nodes;
                    }
                    let o = grid.node_pos(other);
                    let color = if (o[1] - p[1]).abs() <= 0.01 {
                        flat_color
                    } else {
                        step_color
                    };
                    lines.push(seg(q, lifted(o, lift), color));
                }
            }
        }
    }
    lines.truncate(NAV_MAX_SEGMENTS);
    lines
}

/// The `nav` parts with something to draw, for `drawn`: `nav:grid` when any class grid has a node,
/// `nav:routes` when a `NavRoute` has a waypoint, `nav:links` when an entity has a `NavLink`,
/// `nav:blockers` when one has a `NavBlocker`, `nav:flow` when a flowing walker's field is cached on its
/// class; `nav` itself when any of them is.
pub(crate) fn debug_present(world: &World) -> Vec<&'static str> {
    use crate::debug_draw::{NAV, NAV_BLOCKERS, NAV_FLOW, NAV_GRID, NAV_LINKS, NAV_ROUTES};
    let mut present = Vec::new();
    let nav = world.resource::<Nav>();
    if nav.is_some_and(|n| n.grids.iter().any(|g| g.node_count() > 0)) {
        present.push(NAV_GRID);
    }
    if entities_with::<NavRoute>(world).into_iter().any(|id| {
        world
            .get::<NavRoute>(id)
            .ok()
            .flatten()
            .is_some_and(|route| !route.waypoints.is_empty())
    }) {
        present.push(NAV_ROUTES);
    }
    if !entities_with::<NavLink>(world).is_empty() {
        present.push(NAV_LINKS);
    }
    if !entities_with::<NavBlocker>(world).is_empty() {
        present.push(NAV_BLOCKERS);
    }
    if let Some(nav) = nav
        && (0..nav.grids.len()).any(|k| {
            flow_targets(world, nav, k)
                .into_iter()
                .any(|target| nav.caches.get(k).is_some_and(|c| c.get(target).is_some()))
        })
    {
        present.push(NAV_FLOW);
    }
    if !present.is_empty() {
        present.push(NAV);
    }
    present
}

#[cfg(test)]
mod tests {
    use super::{
        Coarse, Mate, MateRole, NavAgent, NavClass, NavConfig, Peer, SystemCtx, World, pairs_from,
        responsibility,
    };
    use crate::Transform;
    use ludion_core::ids::EntityId;
    use ludion_nav::{
        Chokepoints, ColumnSource, FloorSample, GridParams, NavGrid, NavOverlay, NodeId,
    };

    #[test]
    fn a_water_limit_that_is_negative_or_not_finite_is_refused() {
        let refused = |config: NavConfig| {
            let diagnostic = config.validate().expect_err("refused");
            assert_eq!(
                diagnostic.code,
                ludion_core::codes::code::NAV_CONFIG_INVALID
            );
            diagnostic.path.expect("a pointer")
        };
        for limit in [-0.1, f32::NAN, f32::INFINITY] {
            let legacy = NavConfig {
                max_water_depth: Some(limit),
                ..NavConfig::default()
            };
            assert_eq!(refused(legacy), "/max_water_depth");
            let class = NavClass {
                name: "wader".into(),
                max_water_depth: Some(limit),
                ..NavClass::default()
            };
            let classed = NavConfig {
                classes: vec![class],
                ..NavConfig::default()
            };
            assert_eq!(refused(classed), "/classes/0/max_water_depth");
        }
        let dry = NavConfig {
            max_water_depth: Some(0.0),
            ..NavConfig::default()
        };
        assert!(dry.validate().is_ok());
    }

    /// Open ground with two walls, each crossed by one corridor.
    struct TwoCorridors;

    impl ColumnSource for TwoCorridors {
        fn column(&self, i: u32, j: u32, _center: [f32; 2], out: &mut Vec<FloorSample>) {
            let wall = (40..76).contains(&i) || (120..140).contains(&i);
            if !wall || (6..=9).contains(&j) {
                out.push(FloorSample {
                    y: 0.0,
                    normal: [0.0, 1.0, 0.0],
                    headroom: f32::INFINITY,
                });
            }
        }
    }

    /// The sectors holding a span node, by a fresh scan of every node.
    fn scanned(grid: &NavGrid, coarse: &Coarse) -> Vec<u32> {
        let set: std::collections::BTreeSet<u32> = (0..grid.node_count() as u32)
            .map(NodeId)
            .filter(|&n| coarse.chokepoints.span_at(grid, n).is_some())
            .map(|n| coarse.graph.region_of(grid, n).0)
            .collect();
        set.into_iter().collect()
    }

    /// [`TwoCorridors`] with its first corridor walled shut.
    struct FirstWalled;

    impl ColumnSource for FirstWalled {
        fn column(&self, i: u32, j: u32, center: [f32; 2], out: &mut Vec<FloorSample>) {
            if !(40..76).contains(&i) {
                TwoCorridors.column(i, j, center, out);
            }
        }
    }

    fn fresh(grid: &NavGrid, coarse: &Coarse, config: &NavConfig) -> Chokepoints {
        Chokepoints::compute(grid, &coarse.clearance, config.chokepoint_width)
    }

    #[test]
    fn the_span_index_and_chokepoints_match_a_fresh_scan_after_a_close_a_reopen_and_a_rebuild() {
        let config = NavConfig {
            sector_cells: 16,
            ..NavConfig::default()
        };
        let params = GridParams {
            origin: [0.0, 0.0],
            cell_size: 1.0,
            nx: 192,
            nz: 16,
            agent_height: 1.8,
            max_step: 0.4,
            max_slope_deg: 45.0,
        };
        let mut grid = NavGrid::build(params, &TwoCorridors);
        let mut coarse = Coarse::build(&grid, &config);
        let built = coarse.span_sectors.clone();
        assert_eq!(built, scanned(&grid, &coarse));
        // A span's narrow nodes reach past its corridor's far end.
        assert_eq!(built, [2, 3, 4, 5, 7, 8, 9]);

        // A blocker across the second corridor.
        let mut overlay = NavOverlay::new(grid.node_count());
        for j in 6..=9 {
            for n in grid.column_nodes(130, j) {
                overlay.block(n);
            }
        }
        assert!(grid.set_overlay(Some(overlay)));
        coarse.update(&grid);
        assert!(coarse.is_current(&grid));
        assert_eq!(coarse.chokepoints, fresh(&grid, &coarse, &config));
        assert_eq!(coarse.span_sectors, scanned(&grid, &coarse));
        assert_eq!(
            coarse.span_sectors,
            [2, 3, 4, 5],
            "the blocked corridor's sectors leave the index"
        );

        // Reopened.
        assert!(grid.set_overlay(None));
        coarse.update(&grid);
        assert!(coarse.is_current(&grid));
        assert_eq!(coarse.chokepoints, fresh(&grid, &coarse, &config));
        assert_eq!(coarse.span_sectors, built);

        // A wall rebuilt across the first corridor.
        grid.rebuild_region(&FirstWalled, [50, 6], [50, 9]);
        coarse.update(&grid);
        assert!(coarse.is_current(&grid));
        assert_eq!(coarse.chokepoints, fresh(&grid, &coarse, &config));
        assert_eq!(coarse.span_sectors, scanned(&grid, &coarse));
        assert_eq!(
            coarse.span_sectors,
            [7, 8, 9],
            "the walled corridor's sectors leave the index"
        );
    }

    /// A seeded generator; no dependency.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, n: u32) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) as u32 % n
        }
    }

    const SIDE: u32 = 96;

    /// Open cells of a 96 x 96 map: wide rooms left, right and bottom, joined by three narrow corridors,
    /// the middle one a T with a branch down to the bottom room.
    struct Maze(Vec<bool>);

    impl Maze {
        fn new() -> Maze {
            let open = |i: u32, j: u32| {
                let span = |r: std::ops::RangeInclusive<u32>, x: u32| r.contains(&x);
                let left = i <= 23 && j <= 79;
                let right = i >= 72 && j <= 79;
                let bottom = span(30..=65, i) && j >= 80;
                let top = span(24..=71, i) && span(10..=13, j);
                let thin = span(24..=71, i) && span(30..=31, j);
                let middle = span(24..=71, i) && span(46..=49, j);
                let down = span(46..=49, i) && span(50..=79, j);
                left || right || bottom || top || thin || middle || down
            };
            Maze((0..SIDE * SIDE).map(|c| open(c % SIDE, c / SIDE)).collect())
        }

        fn fill(&mut self, min: [u32; 2], max: [u32; 2], open: bool) {
            for j in min[1]..=max[1] {
                for i in min[0]..=max[0] {
                    self.0[(j * SIDE + i) as usize] = open;
                }
            }
        }
    }

    impl ColumnSource for Maze {
        fn column(&self, i: u32, j: u32, _center: [f32; 2], out: &mut Vec<FloorSample>) {
            if self.0[(j * SIDE + i) as usize] {
                out.push(FloorSample {
                    y: 0.0,
                    normal: [0.0, 1.0, 0.0],
                    headroom: f32::INFINITY,
                });
            }
        }
    }

    #[test]
    fn the_span_index_and_chokepoints_match_a_fresh_scan_over_random_blockers_and_rebuilds() {
        // Blocker boxes: across each corridor, the T's arms, the border and open rooms.
        const BOXES: [([u32; 2], [u32; 2]); 8] = [
            ([40, 10], [41, 13]),
            ([50, 30], [50, 31]),
            ([44, 46], [45, 49]),
            ([60, 46], [62, 49]),
            ([46, 60], [49, 61]),
            ([0, 0], [3, 3]),
            ([80, 40], [85, 45]),
            ([20, 44], [27, 51]),
        ];
        // Walls rebuilt across corridors, toggled now and then.
        const WALLS: [([u32; 2], [u32; 2]); 3] = [
            ([30, 10], [30, 13]),
            ([47, 66], [48, 66]),
            ([66, 30], [66, 31]),
        ];
        let config = NavConfig {
            sector_cells: 16,
            ..NavConfig::default()
        };
        let params = GridParams {
            origin: [0.0, 0.0],
            cell_size: 1.0,
            nx: SIDE,
            nz: SIDE,
            agent_height: 1.8,
            max_step: 0.4,
            max_slope_deg: 45.0,
        };
        let mut maze = Maze::new();
        let mut grid = NavGrid::build(params, &maze);
        let mut coarse = Coarse::build(&grid, &config);
        assert_eq!(coarse.span_sectors, scanned(&grid, &coarse));
        assert!(!coarse.span_sectors.is_empty());
        let mut rng = Lcg(0x5eed);
        let (mut on, mut walled) = ([false; BOXES.len()], [false; WALLS.len()]);
        let (mut grew, mut shrank, mut reopened) = (false, false, false);
        for iteration in 0..120 {
            if iteration % 7 == 6 {
                let w = rng.below(WALLS.len() as u32) as usize;
                walled[w] = !walled[w];
                let (min, max) = WALLS[w];
                maze.fill(min, max, !walled[w]);
                grid.rebuild_region(&maze, min, max);
            }
            if iteration % 20 == 19 {
                on = [false; BOXES.len()];
            } else {
                for _ in 0..1 + rng.below(3) {
                    let b = rng.below(BOXES.len() as u32) as usize;
                    on[b] = !on[b];
                }
            }
            let mut overlay = NavOverlay::new(grid.node_count());
            for (&(min, max), _) in BOXES.iter().zip(on).filter(|&(_, on)| on) {
                for j in min[1]..=max[1] {
                    for i in min[0]..=max[0] {
                        for n in grid.column_nodes(i, j) {
                            overlay.block(n);
                        }
                    }
                }
            }
            grid.set_overlay(Some(overlay));

            let before = coarse.span_sectors.clone();
            coarse.update(&grid);
            assert!(coarse.is_current(&grid));
            assert_eq!(
                coarse.chokepoints,
                fresh(&grid, &coarse, &config),
                "iteration {iteration}"
            );
            assert_eq!(
                coarse.span_sectors,
                scanned(&grid, &coarse),
                "iteration {iteration}"
            );
            grew |= coarse.span_sectors.iter().any(|s| !before.contains(s));
            shrank |= before.iter().any(|s| !coarse.span_sectors.contains(s));
            reopened |= on.iter().all(|&b| !b);
        }
        assert!(
            grew && shrank && reopened,
            "grew {grew}, shrank {shrank}, reopened {reopened}"
        );
    }

    #[test]
    fn of_two_units_yielding_to_each_other_only_the_later_yields() {
        let (a, b) = (EntityId::new(1, 0), EntityId::new(2, 0));
        let (s, t) = ([1.0, 0.0, 1.0], [2.0, 0.0, 2.0]);
        // Both queued; A holds S and records T, B holds T and records S.
        let rows = |key_a, key_b| {
            vec![
                (a, 0, true, key_a, vec![s, t], vec![s]),
                (b, 0, true, key_b, vec![s, t], vec![t]),
            ]
        };
        assert_eq!(pairs_from(&rows(5, 9)), vec![(b, a)], "b is later");
        assert_eq!(pairs_from(&rows(9, 5)), vec![(a, b)], "a is later");
        assert_eq!(
            pairs_from(&rows(7, 7)),
            vec![(b, a)],
            "equal stamps: the higher id is later"
        );
        assert_eq!(
            pairs_from(&rows(u64::MAX, 3)),
            vec![(a, b)],
            "no stamp is latest"
        );
    }

    fn mate(unit: u32, settled: bool) -> Option<Mate> {
        role(
            unit,
            if settled {
                MateRole::Settled
            } else {
                MateRole::Transit
            },
        )
    }

    fn role(unit: u32, role: MateRole) -> Option<Mate> {
        Some(Mate {
            unit: EntityId::new(unit, 0),
            role,
        })
    }

    fn body(mate: Option<Mate>, priority: u32) -> Peer {
        Peer {
            has_avoidance: true,
            priority,
            mate,
        }
    }

    #[test]
    fn a_settled_member_gives_way_to_a_transiting_mate_and_every_other_pair_uses_priority() {
        assert_eq!(
            responsibility(mate(1, true), 0, &body(mate(1, false), 0), &[]),
            1.0
        );
        assert_eq!(
            responsibility(mate(1, false), 0, &body(mate(1, true), 0), &[]),
            0.0
        );
        assert_eq!(
            responsibility(mate(1, true), 0, &body(mate(1, true), 0), &[]),
            0.5
        );
        assert_eq!(
            responsibility(mate(1, false), 0, &body(mate(1, false), 0), &[]),
            0.5
        );
        assert_eq!(
            responsibility(mate(1, true), 0, &body(mate(2, false), 0), &[]),
            0.5
        );
        assert_eq!(
            responsibility(mate(1, false), 0, &body(mate(2, true), 0), &[]),
            0.5
        );
        assert_eq!(responsibility(None, 0, &body(mate(1, false), 0), &[]), 0.5);
        assert_eq!(responsibility(None, 0, &body(None, 1), &[]), 1.0);
        assert_eq!(responsibility(None, 1, &body(None, 0), &[]), 0.0);
        assert_eq!(responsibility(mate(1, false), 1, &body(None, 0), &[]), 0.0);
    }

    #[test]
    fn an_unassigned_member_gives_way_fully_to_every_slotted_mate_of_its_unit() {
        let unassigned = role(1, MateRole::Unassigned);
        for slotted in [MateRole::Settled, MateRole::Transit, MateRole::Stranded] {
            assert_eq!(
                responsibility(unassigned, 0, &body(role(1, slotted), 0), &[]),
                1.0
            );
            assert_eq!(
                responsibility(role(1, slotted), 0, &body(unassigned, 0), &[]),
                0.0
            );
            assert_eq!(
                responsibility(unassigned, 0, &body(role(2, slotted), 0), &[]),
                0.5
            );
            assert_eq!(
                responsibility(role(2, slotted), 0, &body(unassigned, 0), &[]),
                0.5
            );
        }
        assert_eq!(
            responsibility(unassigned, 0, &body(unassigned, 0), &[]),
            0.5
        );
        assert_eq!(responsibility(unassigned, 0, &body(None, 1), &[]), 1.0);
        assert_eq!(responsibility(unassigned, 1, &body(None, 0), &[]), 0.0);
        assert_eq!(responsibility(None, 0, &body(unassigned, 0), &[]), 0.5);
        assert_eq!(
            responsibility(role(1, MateRole::Stranded), 0, &body(mate(1, true), 0), &[]),
            0.5
        );
    }

    #[test]
    fn a_queued_member_gives_way_to_a_holder_of_its_span() {
        let (queued, holder) = (EntityId::new(1, 0), EntityId::new(2, 0));
        let yields = [(queued, holder)];
        for (mine, theirs) in [(true, false), (false, true), (true, true), (false, false)] {
            assert_eq!(
                responsibility(mate(1, mine), 0, &body(mate(2, theirs), 1), &yields),
                1.0,
                "the queued member yields fully"
            );
            assert_eq!(
                responsibility(mate(2, theirs), 1, &body(mate(1, mine), 0), &yields),
                0.0,
                "the holder's member ignores it"
            );
        }
        let unassigned = role(1, MateRole::Unassigned);
        assert_eq!(
            responsibility(unassigned, 0, &body(mate(2, true), 0), &yields),
            1.0
        );
        assert_eq!(
            responsibility(mate(2, true), 0, &body(unassigned, 0), &yields),
            0.0
        );
        // Units not paired keep plain priority, both ways round.
        assert_eq!(
            responsibility(mate(3, true), 0, &body(mate(2, false), 0), &yields),
            0.5
        );
        assert_eq!(
            responsibility(mate(2, false), 0, &body(mate(3, true), 1), &yields),
            1.0
        );
        // Mates of one unit keep decision 27.
        assert_eq!(
            responsibility(mate(1, true), 0, &body(mate(1, false), 0), &yields),
            1.0
        );
        assert_eq!(
            responsibility(mate(1, false), 0, &body(mate(1, true), 0), &yields),
            0.0
        );
    }

    #[test]
    fn the_walker_report_points_at_the_offending_field() {
        #[derive(Default)]
        struct Paths(Vec<Option<String>>);
        fn capture(world: &mut World, _: &SystemCtx) {
            let pending = world.resource::<crate::Diagnostics>().unwrap().pending();
            let found: Vec<_> = pending
                .iter()
                .filter(|d| d.code == ludion_core::codes::code::NAV_FLYER_ONLY)
                .map(|d| d.path.clone())
                .collect();
            world.resource_mut::<Paths>().unwrap().0.extend(found);
        }
        let mut engine = crate::Engine::builder()
            .system("nav_steer", super::nav_steer)
            .system("capture", capture)
            .build()
            .expect("boots");
        engine.world_mut().insert_resource(Paths::default());
        let entity = engine.world_mut().spawn();
        engine
            .world_mut()
            .insert(entity, Transform::default())
            .unwrap();
        let walker = NavAgent {
            turn_rate_deg: Some(90.0),
            ..NavAgent::default()
        };
        engine.world_mut().insert(entity, walker).unwrap();
        engine.advance_live();
        engine.advance_live();
        assert_eq!(
            engine.world().resource::<Paths>().unwrap().0,
            [Some("/components/NavAgent/turn_rate_deg".to_string())]
        );
    }
}
