//! Group routes: [`nav_group_step`] plans one coarse route per [`NavGroup`] unit over the sector
//! graph and walks it window by window with a virtual anchor in [`NavGroupRoute`]
//! (`Plan/formations-and-group-movement.md` decisions 15, 17, 19, 22).
//!
//! **What it does.** Each tick, a unit without a route, or whose route needs it, plans: the coarse
//! search picks the portals, the first window of the route is refined to cells with the
//! clearance-deficit cost and string-pulled, and the portals not yet refined are stored as world
//! points. A window starts at the grid node it was searched from; a new route's anchor starts
//! there too (within two cells of the unit, so the formation forms around a grid point), as does
//! the anchor of any plan whose anchor stands off the grid's nodes. The anchor then walks the
//! refined waypoints at `speed` in gameplay time.
//! When the anchor enters the sector the window ends in (the source sector of the first stored
//! portal), the next window is refined from the anchor with the stored portals, without a new coarse
//! search. A route plans again only when the goal moves to another sector region (`goal_moved`), a
//! remaining leg of the window is no longer walkable (`window_blocked`), the next blocker stop's
//! region is now `Block` (`blocker_closed`), or a stored portal or chokepoint no longer exists after
//! a rebuild (`chokepoint_moved`); an `unreachable` route plans again only when its goal moves to
//! another cell. Plans and window refinements share `max_group_plans_per_tick`, served oldest waiter
//! first (the hashed `planning_since` frame, then entity); a unit over it waits in `planning`, or
//! walks on to its window's end and waits there.
//!
//! **Pacing.** The anchor advances only while `cohesion` of the counted members (slotted, not
//! `rejoining` or `unassigned`, no `NavGoal`) stand `in_slot` within one spacing diagonal of their
//! slot; after `cohesion_timeout_s` of waiting (the hashed `waiting_since` frame) it advances anyway
//! until cohesion is regained. A goal entity is followed each tick: inside its region the last
//! waypoint moves with it, or the final window is refined again; a lost goal entity stands the unit
//! `unreachable` (`L4403`). The anchor stops `at_blocker` before an `interact` blocker until its
//! region is no longer a stop, stops `stop_distance` short of the goal, and turns to `facing_deg` on
//! arrival. `formation_step` lays the slots around the anchor at its heading.
//!
//! **Scheduling.** `spatial3d_rebuild` → `nav_update` → `nav_group_step` → `formation_step` →
//! `nav_steer` → the game's mover. It reads `&NavGroup`, `&GroupMember`, `&NavAgent`,
//! `&FormationState`, `&Formation` and `&Transform`, and writes `&mut NavGroupRoute` — the set a game
//! declares for the query-drift gate. It never writes the unit's `Transform`. A `NavGroup` with the
//! system never run reports `L1773`; an unreachable goal reports `L4402` once per strand.
//!
//! **Determinism.** Planning is serial, in `(planning_since, entity)` order, from hashed state and
//! the current grid; the walk runs in parallel chunks over [`ludion_core::par`], each a pure
//! function of the start-of-tick route, written back ascending. The coarse layer is derived and never hashed: a
//! restored world rebuilds it and resumes the stored route, whose portals are world points.

use ludion_ai::GroupMember;
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::{atan2, sqrt};
use ludion_core::par;
use ludion_ecs::{SystemCtx, World};
use ludion_nav::{
    NavGrid, NodeId, NodeMark, PathOptions, PathStatus, SectorGraph, WindowQuery, nearest_node,
    walkable_line,
};

use crate::components::{
    Formation, FormationSlot, FormationState, GroupRouteStatus, NavGoal, NavGroup, NavGroupRoute,
    RouteChokepoint, SlotStatus,
};
use crate::diagnostics::{offender_key, report, report_full};
use crate::hierarchy::world_transform;
use crate::nav::{Coarse, Nav, NavConfig, group_class};

/// Units per `par_map_chunks` chunk, as `formation_step`.
const GROUP_CHUNK: usize = 1;

const RAD_TO_DEG: f32 = 180.0 / core::f32::consts::PI;

/// Whether `nav_group_step` has run in this world. Observation only: a resource, so never hashed
/// or snapshotted; [`report_unrun_nav_group`] reads it.
#[derive(Default, Clone, Copy)]
pub(crate) struct NavGroupStepRan;

/// Reports a [`NavGroup`] in a world whose schedule never ran `nav_group_step`, once (`L1773`).
/// `game_systems` gates it as for `formation_step`.
pub(crate) fn report_unrun_nav_group(world: &mut World, game_systems: bool) {
    if !game_systems
        || world.resource::<NavGroupStepRan>().is_some()
        || world.component_count::<NavGroup>() == 0
        || crate::diagnostics::is_latched(world, code::FORMATION_STEP_NOT_RUN, "nav_group_step")
    {
        return;
    }
    let Some(id) = world.query_ids::<(&NavGroup,)>().next().map(|(id, _)| id) else {
        return;
    };
    let named = crate::scene_physics::entity_label(world, id);
    report(
        world,
        code::FORMATION_STEP_NOT_RUN,
        "nav_group_step",
        format!(
            "{named} has a `NavGroup`, but no `nav_group_step` system ever ran, so the unit never \
             routes: register `.system(\"nav_group_step\", nav_group_step)` after `nav_update` and \
             before `formation_step`"
        ),
    );
}

/// Why a group route plans again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GroupReason {
    New,
    Retry,
    GoalMoved,
    WindowBlocked,
    BlockerClosed,
    ChokepointMoved,
}

/// One refined window, in world coordinates.
pub(crate) struct WindowOut {
    pub(crate) status: PathStatus,
    /// The position of the node the window was searched from.
    pub(crate) start: [f32; 3],
    pub(crate) waypoints: Vec<[f32; 3]>,
    pub(crate) blockers: Vec<u32>,
    pub(crate) final_window: bool,
    /// Portals of the query the window covers.
    pub(crate) consumed: usize,
    pub(crate) chokepoints: Vec<RouteChokepoint>,
}

/// A coarse plan and its first window.
pub(crate) struct GroupPlan {
    /// `None` when the goal is unreachable.
    pub(crate) window: Option<WindowOut>,
    /// The portals past the first window, as stored on the route.
    pub(crate) portals: Vec<[[f32; 3]; 2]>,
}

/// Plans a group route from `from` to `goal` on `grid` for a unit needing `need` metres of
/// clearance: the coarse search over the sector graph, then the first window refined. No world
/// access.
pub(crate) fn plan_group(
    grid: &NavGrid,
    coarse: &mut Coarse,
    from: [f32; 3],
    goal: [f32; 3],
    need: f32,
    config: &NavConfig,
) -> GroupPlan {
    let unreachable = GroupPlan {
        window: None,
        portals: Vec::new(),
    };
    let snap = 2.0 * grid.params().cell_size;
    let (Some(start), Some(end)) = (
        nearest_node(grid, from, snap),
        nearest_node(grid, goal, snap),
    ) else {
        return unreachable;
    };
    let opts = PathOptions {
        partial: false,
        ..PathOptions::default()
    };
    let plan = coarse.graph.plan(grid, start, end, &opts, &mut coarse.plan);
    if plan.status != PathStatus::Complete {
        return unreachable;
    }
    let ids = coarse.plan.portals().to_vec();
    let window = refine(grid, coarse, start, end, &ids, need, config);
    if window.status != PathStatus::Complete {
        return unreachable;
    }
    let portals = stored_portals(grid, &coarse.graph, &ids[window.consumed..]);
    GroupPlan {
        window: Some(window),
        portals,
    }
}

/// Refines the window of a coarse route starting at `from` over `portal_ids`, toward `to`, with the
/// clearance-deficit cost. No world access.
pub(crate) fn refine(
    grid: &NavGrid,
    coarse: &mut Coarse,
    from: NodeId,
    to: NodeId,
    portal_ids: &[u32],
    need: f32,
    config: &NavConfig,
) -> WindowOut {
    let Coarse {
        clearance,
        graph,
        chokepoints,
        window: scratch,
        ..
    } = coarse;
    let query = WindowQuery {
        rect: ludion_nav::CellRect::whole(grid),
        clearance: Some(clearance),
        clearance_need: need.min(clearance.cap()),
        deficit_cost: config.deficit_cost,
        opts: PathOptions {
            partial: false,
            ..PathOptions::default()
        },
    };
    let window = graph.refine_window(
        grid,
        from,
        to,
        portal_ids,
        config.group_window_sectors,
        &query,
        scratch,
    );
    let path = scratch.path();
    let points = window.pulled.points;
    // The node index in `path` of each pulled point: the pull emits a subsequence of the path.
    let mut at_node = Vec::with_capacity(points.len());
    let mut cursor = 0usize;
    for (i, &n) in path.iter().enumerate() {
        if cursor < points.len() && grid.node_pos(n) == points[cursor] {
            at_node.push(i);
            cursor += 1;
        }
    }
    let mut found = Vec::new();
    let mut i = 0usize;
    while i < path.len() {
        let Some(c) = chokepoints.chokepoint_at(grid, path[i]) else {
            i += 1;
            continue;
        };
        let start = i;
        while i < path.len() && chokepoints.chokepoint_at(grid, path[i]) == Some(c) {
            i += 1;
        }
        let end = i - 1;
        let entry = at_node.iter().rposition(|&n| n < start).unwrap_or(0);
        let exit = at_node
            .iter()
            .position(|&n| n > end)
            .unwrap_or(at_node.len().saturating_sub(1));
        if let Some(id) = graph.node_of(grid, chokepoints.list()[c].id) {
            found.push(RouteChokepoint {
                id: grid.node_pos(id),
                entry: entry as u32,
                exit: exit as u32,
                queued_since: None,
            });
        }
    }
    WindowOut {
        status: window.path.status,
        start: grid.node_pos(from),
        blockers: window.pulled.stops.iter().map(|&(at, _)| at).collect(),
        final_window: window.goal == to,
        consumed: window.consumed,
        chokepoints: found,
        waypoints: points,
    }
}

/// Portals as stored on a route: each portal's representative link as source then target position.
fn stored_portals(grid: &NavGrid, graph: &SectorGraph, ids: &[u32]) -> Vec<[[f32; 3]; 2]> {
    ids.iter()
        .filter_map(|&id| {
            let portal = graph.portal(id);
            let source = graph.node_of(grid, portal.source)?;
            let target = graph.node_of(grid, portal.target)?;
            Some([grid.node_pos(source), grid.node_pos(target)])
        })
        .collect()
}

/// The global id of the portal a stored pair names on the current graph; `None` when it is gone.
fn portal_id(grid: &NavGrid, graph: &SectorGraph, pair: [[f32; 3]; 2]) -> Option<u32> {
    let (source, target) = (grid.node_at(pair[0])?, grid.node_at(pair[1])?);
    let (source_key, target_key) = (graph.node_key(grid, source), graph.node_key(grid, target));
    let sector = graph.region_of(grid, source).0;
    let k = graph
        .sector(sector)
        .out_portals()
        .iter()
        .position(|p| p.source == source_key && p.target == target_key)?;
    // Ids are sector-major: the sector's first id is the lowest whose sector is not below it.
    let (mut lo, mut hi) = (0u32, graph.portal_count());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if graph.portal_sector_index(mid).0 < sector {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let id = lo + k as u32;
    (id < graph.portal_count() && graph.portal_sector_index(id) == (sector, k)).then_some(id)
}

/// The stored portals mapped back to ids; `None` when any no longer exists.
fn portal_ids(grid: &NavGrid, graph: &SectorGraph, route: &NavGroupRoute) -> Option<Vec<u32>> {
    route
        .portals
        .iter()
        .map(|&pair| portal_id(grid, graph, pair))
        .collect()
}

/// Whether every stored chokepoint id still names a chokepoint of the current layer.
fn chokepoints_hold(grid: &NavGrid, coarse: &Coarse, route: &NavGroupRoute) -> bool {
    route.chokepoints.iter().all(|c| {
        grid.node_at(c.id).is_some_and(|n| {
            coarse
                .chokepoints
                .chokepoint_at(grid, n)
                .is_some_and(|i| coarse.chokepoints.list()[i].id == coarse.graph.node_key(grid, n))
        })
    })
}

/// `(sector, region)` of the node nearest `p`.
fn region_near(grid: &NavGrid, graph: &SectorGraph, p: [f32; 3]) -> Option<(u32, u32)> {
    nearest_node(grid, p, 2.0 * grid.params().cell_size).map(|n| graph.region_of(grid, n))
}

/// Whether a remaining leg of the window (from the one being walked) is no longer walkable.
fn window_blocked(grid: &NavGrid, route: &NavGroupRoute) -> bool {
    let centre = |p: [f32; 3]| grid.node_at(p).map_or(p, |n| grid.node_pos(n));
    let start = (route.index as usize).max(1);
    (start..route.waypoints.len()).any(|to| {
        let prev = to - 1;
        !route.blockers.contains(&(prev as u32))
            && !walkable_line(
                grid,
                centre(route.waypoints[prev]),
                centre(route.waypoints[to]),
            )
    })
}

/// Whether the first blocker stop still ahead now enters a blocked region.
fn blocker_closed(grid: &NavGrid, route: &NavGroupRoute) -> bool {
    route
        .blockers
        .iter()
        .find(|&&i| i >= route.index)
        .and_then(|&i| route.waypoints.get(i as usize + 1))
        .and_then(|&p| grid.node_at(p))
        .is_some_and(|n| grid.mark(n) == NodeMark::Block)
}

/// Why `route` must be planned again for `goal`; `None` when it stands.
fn group_reason(
    grid: &NavGrid,
    coarse: &Coarse,
    route: Option<&NavGroupRoute>,
    goal: [f32; 3],
) -> Option<GroupReason> {
    let Some(route) = route else {
        return Some(GroupReason::New);
    };
    if route.status == GroupRouteStatus::Planning {
        return Some(GroupReason::Retry);
    }
    // An unreachable route plans again once its goal changes cell (a goal off the grid has no
    // cell, and two such goals count as the same), so a goal reassigned nearby is tried again.
    if route.status == GroupRouteStatus::Unreachable {
        return (grid.cell_of(goal) != grid.cell_of(route.goal)).then_some(GroupReason::GoalMoved);
    }
    if region_near(grid, &coarse.graph, goal) != region_near(grid, &coarse.graph, route.goal) {
        return Some(GroupReason::GoalMoved);
    }
    if route.status == GroupRouteStatus::Arrived {
        return None;
    }
    if window_blocked(grid, route) {
        Some(GroupReason::WindowBlocked)
    } else if blocker_closed(grid, route) {
        Some(GroupReason::BlockerClosed)
    } else if portal_ids(grid, &coarse.graph, route).is_none()
        || !chokepoints_hold(grid, coarse, route)
    {
        Some(GroupReason::ChokepointMoved)
    } else {
        None
    }
}

/// Writes a refined window onto `route`, starting at the node it was searched from; keeps the
/// `queued_since` of a chokepoint already on the route. `snap_anchor` moves the anchor onto that
/// node too.
fn apply_window(route: &mut NavGroupRoute, mut window: WindowOut, snap_anchor: bool) {
    if let Some(first) = window.waypoints.first_mut() {
        *first = window.start;
    }
    if snap_anchor {
        route.anchor = window.start;
    }
    for c in &mut window.chokepoints {
        c.queued_since = route
            .chokepoints
            .iter()
            .find(|old| old.id == c.id)
            .and_then(|old| old.queued_since);
    }
    // A window that opens on a blocker stop must stop there, not walk past it.
    route.index = if window.blockers.first() == Some(&0) {
        0
    } else {
        1.min(window.waypoints.len().saturating_sub(1)) as u32
    };
    route.waypoints = window.waypoints;
    route.blockers = window.blockers;
    route.final_window = window.final_window;
    route.chokepoints = window.chokepoints;
    route.status = GroupRouteStatus::Following;
}

/// A route waiting for plan budget: the anchor stands where it is.
fn clear_for_planning(route: &mut NavGroupRoute) {
    route.status = GroupRouteStatus::Planning;
    route.waypoints.clear();
    route.blockers.clear();
    route.portals.clear();
    route.chokepoints.clear();
    route.index = 0;
    route.final_window = false;
}

/// One unit's planning input, gathered before the `Nav` resource is taken.
struct UnitIn {
    unit: EntityId,
    group: NavGroup,
    class: usize,
    /// The goal point; `None` when the goal entity is gone.
    goal: Option<[f32; 3]>,
    pos: [f32; 3],
    heading: f32,
    need: f32,
    route: Option<NavGroupRoute>,
    /// Whether enough counted members stand at their slots (or none is counted).
    cohesive: bool,
}

/// What a unit wants from the per-tick plan budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Need {
    /// A coarse plan.
    Plan(GroupReason),
    /// The final window refined again toward a goal that moved inside its region.
    FollowGoal,
    /// The next window of the stored coarse route.
    NextWindow,
}

/// One unit between deciding and serving its plan budget.
struct Pending {
    unit: UnitIn,
    route: NavGroupRoute,
    goal: [f32; 3],
    need: Option<Need>,
    planned: bool,
    refined: bool,
}

/// One unit's walk, from the start-of-tick route and members.
struct Walk {
    unit: EntityId,
    route: NavGroupRoute,
    step: f32,
    stop_distance: f32,
    facing: Option<f32>,
    cohesive: bool,
    now: u64,
    timeout: u64,
    /// The `interact` blocker entity behind each of `route.blockers`, `None` once it is no stop.
    stops: Vec<Option<EntityId>>,
}

/// Plans and walks every [`NavGroup`] unit's [`NavGroupRoute`], oldest plan waiter first (the
/// module docs have the rest).
///
/// # Example
/// ```
/// use ludion_engine::{
///     Engine, NavConfig, formation, formation_step, nav_group_step, nav_steer, nav_update,
/// };
///
/// let engine = Engine::builder()
///     .components(formation::register)
///     .nav(NavConfig::default())
///     .system("nav_update", nav_update)
///     .system("nav_group_step", nav_group_step)
///     .system("formation_step", formation_step)
///     .system("nav_steer", nav_steer)
///     .build()
///     .unwrap();
/// # let _ = engine;
/// ```
pub fn nav_group_step(world: &mut World, ctx: &SystemCtx) {
    if world.resource::<NavGroupStepRan>().is_none() {
        world.insert_resource(NavGroupStepRan);
    }
    if world.component_count::<NavGroup>() == 0 && world.component_count::<NavGroupRoute>() == 0 {
        return;
    }
    let stale: Vec<EntityId> = world
        .query_ids::<(&NavGroupRoute,)>()
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        if !world.has::<NavGroup>(id) {
            let _ = world.remove::<NavGroupRoute>(id);
        }
    }
    let mut groups: Vec<(EntityId, NavGroup)> = world
        .query_ids::<(&NavGroup,)>()
        .map(|(id, (group,))| (id, group.clone()))
        .collect();
    if groups.is_empty() {
        return;
    }
    groups.sort_unstable_by_key(|(id, _)| *id);
    let Some(mut nav) = world.remove_resource::<Nav>() else {
        return;
    };
    let units = gather(world, &nav, groups);

    let now = ctx.game_frame.as_u64();
    let ticks = |seconds: f32| {
        if ctx.dt > 0.0 {
            (seconds / ctx.dt).round() as u64
        } else {
            0
        }
    };
    let mut budget = nav.config().max_group_plans_per_tick;
    let config = nav.config().clone();
    let mut walks = Vec::with_capacity(units.len());
    let mut strands: Vec<(EntityId, [f32; 3], usize)> = Vec::new();
    let mut lost: Vec<EntityId> = Vec::new();

    // Decide what each unit wants from the plan budget, stamping a new waiter.
    let mut pending: Vec<Pending> = Vec::with_capacity(units.len());
    for unit in units {
        let mut route = unit.route.clone().unwrap_or_else(|| NavGroupRoute {
            goal: unit.goal.unwrap_or(unit.pos),
            anchor: unit.pos,
            heading_deg: unit.heading,
            ..NavGroupRoute::default()
        });
        let Some(goal) = unit.goal else {
            // The goal entity is gone: stand until the goal changes.
            if route.status != GroupRouteStatus::Unreachable {
                clear_for_planning(&mut route);
                route.status = GroupRouteStatus::Unreachable;
            }
            route.planning_since = None;
            lost.push(unit.unit);
            walks.push(walk_of(&unit, route, Vec::new(), now, ticks, ctx.game_dt));
            continue;
        };
        let Some((grid, coarse)) = nav.group_layer(unit.class) else {
            continue;
        };
        let need = if let Some(reason) = group_reason(grid, coarse, unit.route.as_ref(), goal) {
            route.goal = goal;
            Some(Need::Plan(reason))
        } else if route.goal != goal
            && matches!(
                route.status,
                GroupRouteStatus::Following
                    | GroupRouteStatus::AtBlocker
                    | GroupRouteStatus::Arrived
            )
        {
            // The goal moved inside its region: follow it without a coarse plan.
            if !route.final_window {
                route.goal = goal;
                None
            } else if route.waypoints.len() >= 2
                && walkable_line(grid, route.waypoints[route.waypoints.len() - 2], goal)
            {
                route.goal = goal;
                if let Some(last) = route.waypoints.last_mut() {
                    *last = goal;
                }
                reopen(&mut route);
                None
            } else {
                Some(Need::FollowGoal)
            }
        } else if next_window_due(grid, &coarse.graph, &route) {
            Some(Need::NextWindow)
        } else {
            None
        };
        if need.is_some() {
            route.planning_since.get_or_insert(now);
        } else {
            route.planning_since = None;
        }
        pending.push(Pending {
            unit,
            route,
            goal,
            need,
            planned: false,
            refined: false,
        });
    }

    // Serve the waiters oldest first while the budget lasts.
    let mut order: Vec<usize> = (0..pending.len())
        .filter(|&i| pending[i].need.is_some())
        .collect();
    order.sort_unstable_by_key(|&i| (pending[i].route.planning_since, pending[i].unit.unit));
    for i in order {
        let p = &mut pending[i];
        let Some(need) = p.need else {
            continue;
        };
        if budget == 0 {
            // A plan waits in `planning`; a window waits at the window's end.
            if matches!(need, Need::Plan(_)) {
                clear_for_planning(&mut p.route);
            }
            continue;
        }
        let Some((grid, coarse)) = nav.group_layer(p.unit.class) else {
            continue;
        };
        budget -= 1;
        p.route.planning_since = None;
        let route = &mut p.route;
        let snap = 2.0 * grid.params().cell_size;
        match need {
            Need::Plan(reason) => {
                p.planned = true;
                let plan = plan_group(grid, coarse, route.anchor, p.goal, p.unit.need, &config);
                route.portals = plan.portals;
                match plan.window {
                    Some(window) => {
                        let snap_anchor =
                            reason == GroupReason::New || grid.node_at(route.anchor).is_none();
                        apply_window(route, window, snap_anchor);
                    }
                    None => {
                        clear_for_planning(route);
                        route.status = GroupRouteStatus::Unreachable;
                        strands.push((p.unit.unit, p.goal, p.unit.class));
                    }
                }
            }
            Need::FollowGoal => {
                p.refined = true;
                if let (Some(from), Some(to)) = (
                    nearest_node(grid, route.anchor, snap),
                    nearest_node(grid, p.goal, snap),
                ) {
                    let window = refine(grid, coarse, from, to, &[], p.unit.need, &config);
                    if window.status == PathStatus::Complete {
                        route.goal = p.goal;
                        apply_window(route, window, false);
                    } else {
                        clear_for_planning(route);
                    }
                }
            }
            Need::NextWindow => {
                p.refined = true;
                let ids = portal_ids(grid, &coarse.graph, route).unwrap_or_default();
                if let (Some(from), Some(to)) = (
                    nearest_node(grid, route.anchor, snap),
                    nearest_node(grid, route.goal, snap),
                ) {
                    let window = refine(grid, coarse, from, to, &ids, p.unit.need, &config);
                    if window.status == PathStatus::Complete {
                        let consumed = window.consumed.min(route.portals.len());
                        route.portals.drain(..consumed);
                        apply_window(route, window, false);
                    } else {
                        // The stored coarse route no longer fits the grid inside the window: plan
                        // anew.
                        clear_for_planning(route);
                    }
                }
            }
        }
    }
    strands.sort_unstable_by_key(|&(unit, _, _)| unit);

    for p in pending {
        let Some((grid, _)) = nav.group_layer(p.unit.class) else {
            continue;
        };
        let stops = p
            .route
            .blockers
            .iter()
            .map(|&i| {
                let node = grid.node_at(*p.route.waypoints.get(i as usize + 1)?)?;
                grid.stop_tag(node)
            })
            .collect::<Vec<_>>();
        if p.planned {
            nav.count_group_plan();
        }
        if p.refined {
            nav.count_group_window();
        }
        let stops = stops
            .into_iter()
            .map(|tag| nav.blocker_entity(p.unit.class, tag?))
            .collect();
        walks.push(walk_of(&p.unit, p.route, stops, now, ticks, ctx.game_dt));
    }
    walks.sort_unstable_by_key(|w| w.unit);
    world.insert_resource(nav);

    let walked: Vec<NavGroupRoute> = par::par_map_chunks(&walks, GROUP_CHUNK, |_, chunk| {
        chunk.iter().map(advance).collect::<Vec<_>>()
    })
    .into_iter()
    .flatten()
    .collect();
    for (walk, route) in walks.iter().zip(walked) {
        let _ = world.insert(walk.unit, route);
    }
    for (unit, [x, y, z], class) in strands {
        let class = world
            .resource::<Nav>()
            .map_or_else(String::new, |nav| class_name(nav, class));
        let key = format!("{}:{}", offender_key(world, unit), ctx.frame.as_u64());
        let named = crate::scene_physics::entity_label(world, unit);
        report_full(
            world,
            key,
            Diagnostic::new(
                code::NAV_GROUP_UNREACHABLE,
                format!(
                    "{named} cannot reach its `NavGroup` goal [{x}, {y}, {z}] as nav class `{class}`, \
                     so it stands `unreachable`"
                ),
            )
            .with_path("/components/NavGroup/goal")
            .with_help(
                "move the goal onto walkable ground connected to the unit, or open the way; \
                 `ludion explain L4402`",
            ),
        );
    }
    for unit in lost {
        let key = offender_key(world, unit);
        let named = crate::scene_physics::entity_label(world, unit);
        report(
            world,
            code::NAV_GROUP_GOAL_LOST,
            key,
            format!(
                "{named}'s `NavGroup` goal entity no longer exists, so the unit stands \
                 `unreachable`: give it a new goal, or remove the `NavGroup`"
            ),
        );
    }
}

fn walk_of(
    unit: &UnitIn,
    route: NavGroupRoute,
    stops: Vec<Option<EntityId>>,
    now: u64,
    ticks: impl Fn(f32) -> u64,
    game_dt: f32,
) -> Walk {
    Walk {
        unit: unit.unit,
        route,
        step: unit.group.speed * game_dt,
        stop_distance: unit.group.stop_distance,
        facing: unit.group.facing_deg,
        cohesive: unit.cohesive,
        now,
        timeout: ticks(unit.group.cohesion_timeout_s),
        stops,
    }
}

/// An `arrived` route whose goal moved walks again, toward its last waypoint.
fn reopen(route: &mut NavGroupRoute) {
    if route.status == GroupRouteStatus::Arrived {
        route.status = GroupRouteStatus::Following;
        route.index = route.waypoints.len().saturating_sub(1) as u32;
    }
}

fn class_name(nav: &Nav, class: usize) -> String {
    nav.config()
        .classes
        .get(class)
        .map_or_else(String::new, |c| c.name.clone())
}

/// The serial pre-pass: each unit's goal, position, class, clearance need and cohesion. A unit
/// without a world pose is skipped this tick.
fn gather(world: &mut World, nav: &Nav, groups: Vec<(EntityId, NavGroup)>) -> Vec<UnitIn> {
    let mut members: Vec<(EntityId, EntityId)> = world
        .query_ids::<(&GroupMember,)>()
        .filter_map(|(id, (member,))| member.group.map(|unit| (unit, id)))
        .collect();
    members.sort_unstable();
    let mut out = Vec::with_capacity(groups.len());
    for (unit, group) in groups {
        let goal = match (group.goal.at, group.goal.entity) {
            (Some(at), _) => Some(at),
            (None, Some(entity)) => world_transform(world, entity).map(|t| t.trs.translation),
            (None, None) => None,
        };
        let Some(pose) = world_transform(world, unit) else {
            continue;
        };
        let state = world.get::<FormationState>(unit).ok().flatten();
        let need = state.map_or(0.0, |s| {
            s.slots
                .iter()
                .map(|r| r.offset[0].abs())
                .fold(0.0, f32::max)
        });
        let formation = world.get::<Formation>(unit).ok().flatten();
        let heading = state
            .map(|s| s.heading_deg)
            .unwrap_or_else(|| formation.map_or(0.0, |f| f.facing_deg));
        let spacing = formation.map_or([1.2, 1.4], |f| f.spacing);
        let reach = sqrt(spacing[0] * spacing[0] + spacing[1] * spacing[1]);
        let start = members.partition_point(|&(u, _)| u < unit);
        let end = members.partition_point(|&(u, _)| u <= unit);
        let (mut counted, mut in_place) = (0usize, 0usize);
        for &(_, member) in &members[start..end] {
            let Some(slot) = world.get::<FormationSlot>(member).ok().flatten() else {
                continue;
            };
            if slot.slot.is_none()
                || matches!(slot.status, SlotStatus::Rejoining | SlotStatus::Unassigned)
                || world.has::<NavGoal>(member)
            {
                continue;
            }
            counted += 1;
            let at = world_transform(world, member).map(|t| t.trs.translation);
            if slot.status == SlotStatus::InSlot
                && at.is_some_and(|p| {
                    let (dx, dz) = (p[0] - slot.at[0], p[2] - slot.at[2]);
                    sqrt(dx * dx + dz * dz) <= reach
                })
            {
                in_place += 1;
            }
        }
        let cohesive = counted == 0 || in_place as f32 >= group.cohesion * counted as f32;
        let route = world.get::<NavGroupRoute>(unit).ok().flatten().cloned();
        out.push(UnitIn {
            unit,
            group,
            class: 0,
            goal,
            pos: pose.trs.translation,
            heading,
            need,
            route,
            cohesive,
        });
    }
    for unit in &mut out {
        unit.class = group_class(world, nav, unit.unit);
    }
    out
}

/// Whether the anchor entered the window's last sector: the source sector of the first stored portal.
fn next_window_due(grid: &NavGrid, graph: &SectorGraph, route: &NavGroupRoute) -> bool {
    if route.final_window || route.status != GroupRouteStatus::Following || route.portals.is_empty()
    {
        return false;
    }
    let Some(id) = portal_id(grid, graph, route.portals[0]) else {
        return false;
    };
    region_near(grid, graph, route.anchor).is_some_and(|(s, _)| s == graph.portal(id).from_sector)
}

/// One unit's walk this tick: a blocker stop holds or resumes, cohesion holds the anchor (until its
/// timeout), then the anchor walks.
fn advance(walk: &Walk) -> NavGroupRoute {
    let mut route = walk.route.clone();
    let stop_at = |route: &NavGroupRoute, i: usize| {
        route
            .blockers
            .iter()
            .position(|&b| b as usize == i)
            .and_then(|k| walk.stops.get(k).copied().flatten())
    };
    match route.status {
        GroupRouteStatus::AtBlocker => {
            if let Some(entity) = stop_at(&route, route.index as usize) {
                route.blocker = Some(entity);
                return route;
            }
            route.status = GroupRouteStatus::Following;
            route.blocker = None;
        }
        GroupRouteStatus::Following => {}
        _ => return route,
    }
    if walk.cohesive {
        route.waiting_since = None;
    } else {
        let since = *route.waiting_since.get_or_insert(walk.now);
        if walk.now.saturating_sub(since) < walk.timeout {
            return route;
        }
    }
    walk_along(&mut route, walk.step, walk.stop_distance, &stop_at);
    if route.status == GroupRouteStatus::Arrived
        && let Some(facing) = walk.facing
    {
        route.heading_deg = facing;
    }
    route
}

/// Walks the anchor `step` metres along the waypoints (horizontal distance, height interpolated). It
/// stops `at_blocker` on reaching a blocker waypoint whose region is still a stop; on the final
/// window it is `arrived` once within `stop_distance` of the last waypoint, measured along the route.
fn walk_along(
    route: &mut NavGroupRoute,
    step: f32,
    stop_distance: f32,
    stop_at: &dyn Fn(&NavGroupRoute, usize) -> Option<EntityId>,
) {
    if route.waypoints.is_empty() {
        return;
    }
    let planar = |a: [f32; 3], b: [f32; 3]| {
        let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
        sqrt(dx * dx + dz * dz)
    };
    let last = route.waypoints.len() - 1;
    let mut index = (route.index as usize).min(last);
    let mut left = step.max(0.0);
    let mut arrives = false;
    if route.final_window {
        let remaining = planar(route.anchor, route.waypoints[index])
            + route.waypoints[index..]
                .windows(2)
                .map(|w| planar(w[0], w[1]))
                .sum::<f32>();
        let allowed = (remaining - stop_distance).max(0.0);
        if allowed <= left {
            left = allowed;
            arrives = true;
        }
    }
    let mut anchor = route.anchor;
    loop {
        let target = route.waypoints[index];
        let d = planar(anchor, target);
        if d > 0.0 && left > 0.0 {
            route.heading_deg = atan2(target[0] - anchor[0], target[2] - anchor[2]) * RAD_TO_DEG;
        }
        if d <= left {
            anchor = target;
            left -= d;
            if index < last
                && let Some(entity) = stop_at(route, index)
            {
                route.anchor = anchor;
                route.index = index as u32;
                route.status = GroupRouteStatus::AtBlocker;
                route.blocker = Some(entity);
                return;
            }
            if index == last {
                break;
            }
            index += 1;
        } else {
            let t = left / d;
            for (a, b) in anchor.iter_mut().zip(target) {
                *a += (b - *a) * t;
            }
            break;
        }
    }
    route.anchor = anchor;
    route.index = index as u32;
    if arrives {
        route.status = GroupRouteStatus::Arrived;
    }
}
