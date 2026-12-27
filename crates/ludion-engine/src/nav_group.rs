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
//! refined waypoints at `speed` in gameplay time, standing on the floor of the node under it, reached
//! along the links, so a straight leg never takes it under a rise.
//! When the anchor enters the sector the window ends in (the source sector of the first stored
//! portal), the next window is refined from the anchor with the stored portals, without a new coarse
//! search. A route plans again only when the goal moves to another sector region (`goal_moved`), a
//! remaining leg of the window is no longer walkable (`window_blocked`), the next blocker stop's
//! region is now `Block` (`blocker_closed`), or a stored portal or chokepoint no longer exists after
//! a rebuild (`chokepoint_moved`); an `unreachable` route plans again only when its goal moves to
//! another cell. A replan whose anchor stands on a blocked node starts from the newest walkable
//! point of its trail: the anchor jumps back there and the trail past it is dropped, so members
//! beyond the closure rejoin around it. Plans and window refinements share
//! `max_group_plans_per_tick`, served oldest waiter first (the hashed `planning_since` frame, then
//! entity); a unit over it waits in `planning`, or walks on to its window's end and waits there.
//!
//! **Pacing.** The anchor advances only while `cohesion` of the counted members (slotted, not
//! `rejoining` or `unassigned`, no `NavGoal`) stand `in_slot` within one spacing diagonal of their
//! slot, except while it holds a granted span it is in or leaving; after `cohesion_timeout_s` of
//! waiting (the hashed `waiting_since` frame) it advances anyway until cohesion is regained. A goal
//! entity is followed each tick: inside its region the last waypoint moves with it, or the final
//! window is refined again; a lost goal entity stands the unit `unreachable` (`L4403`, the hashed
//! `goal_lost`) until the goal resolves again, which plans anew. A follower holding a granted span
//! it is in or leaving walks up to its goal entity, never past it; `stop_distance` applies again
//! once the span is released. The anchor stops `at_blocker` before an `interact` blocker until its
//! region is no longer a stop, stops `stop_distance` short of the goal, and turns to `facing_deg`
//! on arrival. `formation_step` lays the slots around the anchor at its heading.
//!
//! **Trail.** Each waypoint the anchor passes goes onto `trail`, trimmed from the front to the
//! slot depth plus two rank spacings behind the anchor; members off their slot line follow
//! `trail + [anchor]` (`nav_steer`).
//!
//! **Chokepoints.** Each window records the chokepoints it crosses with their direction
//! (`from_end`) and width. A unit within `queue_setback` plus one rank spacing of a chokepoint's
//! entry is at its approach. Consecutive spans whose gap along the route is under `queue_setback`
//! plus the trail length form a chain, stamped (`queued_since`) and requested as one, so two units
//! crossing two spans in opposite directions cannot each hold one and wait for the other. A window
//! is lengthened, by up to two sectors, so it does not end inside a span or within that distance
//! past its last one, and never cuts a chain short (a longer run of spans can still be cut); a
//! window whose two-sector-longer box holds a span is searched once at that length. Among
//! units of one `side`, a chokepoint carries one direction at a time: a chain's spans not yet
//! granted (a fresh chain, or one a new window or goal joined to a held chain) are granted unless,
//! on any of them, a unit going the other way holds that span or waits at the approach with an
//! earlier `(queued_since, entity)`; units going the same way train through. A denied unit walks to `queue_setback` before the entry
//! and stands `queued`; a replan keeps its `queued_since`. A unit wider than the span allows
//! (`narrow: auto`, less `narrow_margin` each side) sets `narrow_files`, and `formation_step` lays
//! it out as a block of that many files; each record is released, and the unit reforms, once the
//! anchor has walked the trail length past the exit, or at once when the anchor jumps back out of
//! a span closed under it (a unit queued on the far side may then enter up to the blocker). An
//! `unreachable` unit does not walk, so it holds the spans it stands in until its goal changes.
//! Different sides never queue.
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

use crate::unwind::{fail_point, reset_on_unwind};
use ludion_ai::{Group, GroupMember};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::{atan2, sqrt};
use ludion_core::par;
use ludion_ecs::{SystemCtx, World};
use ludion_nav::{
    NavGrid, NodeId, NodeMark, PathOptions, PathStatus, SectorGraph, WindowQuery, column_node,
    floor_node, line_node_from, nearest_node, walkable_line,
};

use crate::components::{
    ChokepointPhase, Formation, FormationSlot, FormationState, GroupRouteStatus, NarrowMode,
    NavGoal, NavGroup, NavGroupRoute, RouteChokepoint, SlotStatus,
};
use crate::diagnostics::{offender_key, report, report_full};
use crate::formation::{RouteFrame, route_frame};
use crate::hierarchy::{world_transform, world_translation};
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
    /// The window searches it took; read by tests.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) searches: u32,
}

/// A coarse plan and its first window.
pub(crate) struct GroupPlan {
    /// `None` when the goal is unreachable.
    pub(crate) window: Option<WindowOut>,
    /// The portals past the first window, as stored on the route.
    pub(crate) portals: Vec<[[f32; 3]; 2]>,
}

/// Plans a group route from `from` to `goal` on `grid` for a unit needing `need` metres of
/// clearance: the coarse search over the sector graph, then the first window refined (lengthened
/// to `horizon` past its last span, as [`refine`]). No world access.
pub(crate) fn plan_group(
    grid: &NavGrid,
    coarse: &mut Coarse,
    from: [f32; 3],
    goal: [f32; 3],
    need: f32,
    horizon: f32,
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
    let window = refine(grid, coarse, start, end, &ids, need, horizon, config);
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
/// clearance-deficit cost. A window that is not the last is lengthened by a sector, at most twice,
/// while it ends inside a span or within `horizon` along the route past its last span's end, so it
/// never cuts a chain of spans short; a window whose two-sector-longer box holds a span is searched
/// once at that length. No world access.
#[allow(clippy::too_many_arguments)]
pub(crate) fn refine(
    grid: &NavGrid,
    coarse: &mut Coarse,
    from: NodeId,
    to: NodeId,
    portal_ids: &[u32],
    need: f32,
    horizon: f32,
    config: &NavConfig,
) -> WindowOut {
    let Coarse {
        clearance,
        graph,
        chokepoints,
        span_sectors,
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
    let base = config.group_window_sectors;
    let mut sectors = if reaches_span(grid, graph, span_sectors, from, portal_ids, base + 2) {
        base + 2
    } else {
        base
    };
    let mut searches = 0;
    loop {
        let window = graph.refine_window(grid, from, to, portal_ids, sectors, &query, scratch);
        searches += 1;
        let path = scratch.path();
        let points = window.pulled.points;
        let final_window = window.goal == to;
        let found = window_records(grid, graph, chokepoints, path, &points, from, final_window);
        let cut = !final_window
            && window.path.status == PathStatus::Complete
            && points.len() >= 2
            && (path
                .last()
                .is_some_and(|&n| chokepoints.span_at(grid, n).is_some())
                || found.last().is_some_and(|r| {
                    let last = points.len() - 1;
                    route_between(&points, leave_leg(r), r.leave_at, last - 1, points[last])
                        < horizon
                }));
        if cut && sectors < config.group_window_sectors + 2 {
            sectors += 1;
            continue;
        }
        return WindowOut {
            status: window.path.status,
            start: grid.node_pos(from),
            blockers: window.pulled.stops.iter().map(|&(at, _)| at).collect(),
            final_window,
            consumed: window.consumed,
            chokepoints: found,
            waypoints: points,
            searches,
        };
    }
}

/// The sectors `SectorGraph::refine_window` chooses for a window of `limit` sectors from `from`
/// over `portal_ids`.
fn window_sectors(
    graph: &SectorGraph,
    grid: &NavGrid,
    from: NodeId,
    portal_ids: &[u32],
    limit: u32,
) -> Vec<u32> {
    let limit = limit.max(1) as usize;
    let mut chosen = vec![graph.region_of(grid, from).0];
    for &id in portal_ids {
        let t = graph.portal(id).to_sector;
        if chosen.contains(&t) {
            continue;
        }
        if chosen.len() == limit {
            break;
        }
        chosen.push(t);
    }
    chosen
}

/// Whether a window of `limit` sectors from `from` over `portal_ids` holds a node of a chokepoint's
/// span, by `span_sectors` (sorted, as `Coarse` keeps it).
fn reaches_span(
    grid: &NavGrid,
    graph: &SectorGraph,
    span_sectors: &[u32],
    from: NodeId,
    portal_ids: &[u32],
    limit: u32,
) -> bool {
    window_sectors(graph, grid, from, portal_ids, limit)
        .iter()
        .any(|s| span_sectors.binary_search(s).is_ok())
}

/// The chokepoints a refined window's `path` crosses, located on its pulled `points`. In the
/// `final_window`, a run that reaches the path's last node counts as crossing: the goal lies in the
/// span, so the unit enters it.
fn window_records(
    grid: &NavGrid,
    graph: &SectorGraph,
    chokepoints: &ludion_nav::Chokepoints,
    path: &[NodeId],
    points: &[[f32; 3]],
    from: NodeId,
    final_window: bool,
) -> Vec<RouteChokepoint> {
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
        let Some(c) = chokepoints.span_at(grid, path[i]) else {
            i += 1;
            continue;
        };
        let start = i;
        while i < path.len() && chokepoints.span_at(grid, path[i]) == Some(c) {
            i += 1;
        }
        let end = i - 1;
        let record = &chokepoints.list()[c];
        let cut = [start == 0, end + 1 == path.len()];
        let goal_inside = final_window && cut[1];
        if !goal_inside && !crosses(grid, chokepoints, record, &path[start..=end], cut) {
            continue;
        }
        let entry = at_node.iter().rposition(|&n| n < start).unwrap_or(0);
        let exit = at_node
            .iter()
            .position(|&n| n > end)
            .unwrap_or(at_node.len().saturating_sub(1));
        if let Some(id) = graph.node_of(grid, record.id) {
            let at = points.get(entry).copied().unwrap_or(grid.node_pos(from));
            // The direction is the way the run crosses the span, so a window that starts or ends
            // inside it agrees with one that crosses it whole; a one-node run takes the end nearer
            // the entry waypoint.
            let (first, last) = (grid.node_pos(path[start]), grid.node_pos(path[end]));
            let [e0, e1] = record.end_points;
            let along =
                (e1[0] - e0[0]) * (last[0] - first[0]) + (e1[2] - e0[2]) * (last[2] - first[2]);
            let from_end = if along != 0.0 {
                u32::from(along < 0.0)
            } else {
                u32::from(planar(e1, at) < planar(e0, at))
            };
            let leg = |k: usize| {
                let a = points.get(k).copied().unwrap_or(at);
                (a, points.get(k + 1).copied().unwrap_or(a))
            };
            let (a, b) = leg(entry);
            let enter_at = project(grid.node_pos(path[start]), a, b);
            let (a, b) = leg(exit.saturating_sub(1));
            let leave_at = project(grid.node_pos(path[end]), a, b);
            found.push(RouteChokepoint {
                id: grid.node_pos(id),
                entry: entry as u32,
                exit: exit as u32,
                from_end,
                // Clearance is a link-walk distance with edge nodes at 0, so this underestimates
                // the passage by at most one cell.
                width: 2.0 * record.min_clearance + grid.params().cell_size,
                enter_at,
                leave_at,
                ..RouteChokepoint::default()
            });
        }
    }
    found
}

/// Whether a run of path nodes in a chokepoint's span counts as crossing it: it touches the centre
/// line, or, off it, its nodes projected onto the line between the two ends (`t`) reach both the
/// first and the last quarter, so a route along a bank past a mouth does not count. An end `cut` by
/// the window's first or last path node with `t` strictly inside the middle half stands for
/// mid-span: the run then counts when its other end reaches an end quarter (or is mid-span too). A
/// cut end anywhere else (at a mouth, or beyond it) counts as uncut, so a window that starts at the
/// mouth or ends just past the far one still records a whole crossing. A span with coincident ends
/// (one node) counts whenever the run touches it.
fn crosses(
    grid: &NavGrid,
    chokepoints: &ludion_nav::Chokepoints,
    record: &ludion_nav::Chokepoint,
    run: &[NodeId],
    cut: [bool; 2],
) -> bool {
    if run
        .iter()
        .any(|&n| chokepoints.chokepoint_at(grid, n).is_some())
    {
        return true;
    }
    let [e0, e1] = record.end_points;
    let (dx, dz) = (e1[0] - e0[0], e1[2] - e0[2]);
    let len2 = dx * dx + dz * dz;
    if len2 <= 0.0 {
        return true;
    }
    let t = |n: NodeId| {
        let p = grid.node_pos(n);
        ((p[0] - e0[0]) * dx + (p[2] - e0[2]) * dz) / len2
    };
    let middle = |n: NodeId| {
        let t = t(n);
        t > 0.25 && t < 0.75
    };
    let ends = [run[0], run[run.len() - 1]];
    let mid = [cut[0] && middle(ends[0]), cut[1] && middle(ends[1])];
    match mid {
        [true, true] => true,
        [true, false] => !middle(ends[1]),
        [false, true] => !middle(ends[0]),
        [false, false] => {
            let (lo, hi) = run.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &n| {
                (lo.min(t(n)), hi.max(t(n)))
            });
            lo <= 0.25 && hi >= 0.75
        }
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
    // A `leaving` record is behind the anchor: the route no longer depends on it.
    route.chokepoints.iter().all(|c| {
        c.phase == ChokepointPhase::Leaving
            || grid.node_at(c.id).is_some_and(|n| {
                coarse.chokepoints.chokepoint_at(grid, n).is_some_and(|i| {
                    coarse.chokepoints.list()[i].id == coarse.graph.node_key(grid, n)
                })
            })
    })
}

/// `(sector, region)` of the node nearest `p`.
fn region_near(grid: &NavGrid, graph: &SectorGraph, p: [f32; 3]) -> Option<(u32, u32)> {
    nearest_node(grid, p, 2.0 * grid.params().cell_size).map(|n| graph.region_of(grid, n))
}

/// The node the links reach in `to`'s column from the node-anchored end of the leg walking to
/// waypoint `index`: the waypoint before it, or waypoint 0 on the way there.
fn leg_node(grid: &NavGrid, route: &NavGroupRoute, index: usize, to: [f32; 3]) -> Option<NodeId> {
    #[cfg(test)]
    tests::LEG_WALKS.set(tests::LEG_WALKS.get() + 1);
    let end = *route.waypoints.get(index.saturating_sub(1))?;
    line_node_from(grid, floor_node(grid, end)?, end, to)
}

/// The height the anchor stands at after stepping `from` → `to` on the leg to waypoint `index`.
/// Stacked floors are told apart by links, never by height: an exact `from.y` is the node the last
/// step reached. Every success leaves the anchor exactly on a node, so the leg-long walk runs once
/// when the anchor leaves a floor, not every tick.
fn leg_floor(
    grid: &NavGrid,
    route: &NavGroupRoute,
    index: usize,
    from: [f32; 3],
    to: [f32; 3],
) -> Option<f32> {
    let (i, j) = grid.cell_of(to)?;
    if grid.column_nodes(i, j).is_empty() {
        return None;
    }
    floor_node(grid, from)
        .and_then(|start| line_node_from(grid, start, from, to))
        .or_else(|| leg_node(grid, route, index, to))
        .or_else(|| column_node(grid, to))
        .map(|n| grid.node_pos(n)[1])
}

/// The node the anchor stands on: the floor it is exactly on, else the one its leg's links reach,
/// else one within snap of it, else its column's ([`column_node`]).
fn anchor_node(grid: &NavGrid, route: &NavGroupRoute) -> Option<NodeId> {
    let anchor = route.anchor;
    floor_node(grid, anchor)
        .or_else(|| leg_node(grid, route, route.index as usize, anchor))
        .or_else(|| nearest_node(grid, anchor, 2.0 * grid.params().cell_size))
        .or_else(|| column_node(grid, anchor))
}

/// Where a replan starts: the anchor, or the position of its node when a snap from the anchor would
/// land elsewhere. When that node is blocked, or there is none, the newest trail point on a walkable
/// node (with its index in `trail`: the anchor jumps back there). With no such point, the anchor.
fn plan_start(grid: &NavGrid, route: &NavGroupRoute) -> ([f32; 3], Option<usize>) {
    let walkable = |n: NodeId| grid.mark(n) != NodeMark::Block;
    let snap = 2.0 * grid.params().cell_size;
    if let Some(n) = anchor_node(grid, route).filter(|&n| walkable(n)) {
        let near = nearest_node(grid, route.anchor, snap) == Some(n);
        let from = if near { route.anchor } else { grid.node_pos(n) };
        return (from, None);
    }
    route
        .trail
        .iter()
        .rposition(|&p| grid.node_at(p).is_some_and(walkable))
        .map_or((route.anchor, None), |k| (route.trail[k], Some(k)))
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

/// Whether every span the leg `a` to `b` touches is one `route` already records, so moving its last
/// waypoint along the leg needs no new record. Sampled every half cell.
fn leg_spans_recorded(
    grid: &NavGrid,
    coarse: &Coarse,
    route: &NavGroupRoute,
    a: [f32; 3],
    b: [f32; 3],
) -> bool {
    leg_span_nodes(grid, coarse, a, b)
        .all(|(_, id)| id.is_none_or(|id| route.chokepoints.iter().any(|r| r.id == id)))
}

/// The nodes under the leg `a`–`b`, sampled at half-cell steps, that lie in a chokepoint's span,
/// each with its span's record id (`None` when the span has no graph node).
fn leg_span_nodes<'a>(
    grid: &'a NavGrid,
    coarse: &'a Coarse,
    a: [f32; 3],
    b: [f32; 3],
) -> impl Iterator<Item = (NodeId, Option<[f32; 3]>)> + 'a {
    let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
    let steps = (sqrt(dx * dx + dz * dz) / (0.5 * grid.params().cell_size)).ceil() as usize;
    let steps = steps.max(1);
    (0..=steps).filter_map(move |k| {
        let t = k as f32 / steps as f32;
        let p = [a[0] + dx * t, a[1] + (b[1] - a[1]) * t, a[2] + dz * t];
        let n = grid.node_at(p)?;
        let c = coarse.chokepoints.span_at(grid, n)?;
        let id = coarse
            .graph
            .node_of(grid, coarse.chokepoints.list()[c].id)
            .map(|id| grid.node_pos(id));
        Some((n, id))
    })
}

/// After the last waypoint moved to follow the goal, a span cut at the goal (exit at the last
/// waypoint, not yet `leaving`) leaves where its last node on the new last leg projects, as
/// `chokepoints_of` records it; a stale `leave_at` would release the span mid-crossing. The leg is
/// sampled every half cell, so the re-derived `leave_at` can be up to a cell early.
fn rederive_goal_cut_exits(grid: &NavGrid, coarse: &Coarse, route: &mut NavGroupRoute) {
    let n = route.waypoints.len();
    if n < 2 {
        return;
    }
    let (a, b) = (route.waypoints[n - 2], route.waypoints[n - 1]);
    for record in &mut route.chokepoints {
        if record.exit as usize != n - 1 || record.phase == ChokepointPhase::Leaving {
            continue;
        }
        if let Some((node, _)) = leg_span_nodes(grid, coarse, a, b)
            .filter(|&(_, id)| id == Some(record.id))
            .last()
        {
            record.leave_at = project(grid.node_pos(node), a, b);
        }
    }
}

/// The id of the span the last waypoint of `route`'s final window lies in, as its records name it.
fn goal_span(grid: &NavGrid, coarse: &Coarse, route: &NavGroupRoute) -> Option<[f32; 3]> {
    if !route.final_window {
        return None;
    }
    span_id_at(grid, coarse, *route.waypoints.last()?)
}

/// The id of the span at `p`, as route records name it.
fn span_id_at(grid: &NavGrid, coarse: &Coarse, p: [f32; 3]) -> Option<[f32; 3]> {
    let c = coarse.chokepoints.span_at(grid, grid.node_at(p)?)?;
    let id = coarse
        .graph
        .node_of(grid, coarse.chokepoints.list()[c].id)?;
    Some(grid.node_pos(id))
}

/// For an `arrived` entity follower (its only caller), drops each `leaving` record whose span
/// neither the anchor nor any member stands on: `left_m` no longer grows while the unit stands, so
/// it cannot say when the rear is clear.
fn release_cleared(
    grid: &NavGrid,
    coarse: &Coarse,
    route: &mut NavGroupRoute,
    members_at: &[[f32; 3]],
) {
    let on: Vec<[f32; 3]> = members_at
        .iter()
        .filter_map(|&p| span_id_at(grid, coarse, p))
        .collect();
    route
        .chokepoints
        .retain(|r| r.phase != ChokepointPhase::Leaving || on.contains(&r.id));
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
    // A goal entity that vanished and now resolves again plans anew, whatever cell it is in.
    if route.goal_lost {
        return Some(GroupReason::GoalMoved);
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

/// Writes a refined window onto `route`, starting at the node it was searched from. `snap_anchor`
/// moves the anchor onto that node too. A chokepoint already on the route keeps its `queued_since`
/// (its queue place); unless the anchor moved, one crossed from the same end also keeps its phase,
/// `left_m` and grant (a reversal starts afresh), and a chokepoint the anchor is inside or leaving
/// that the new window lacks from the same end stays as a `leaving` record at waypoint 0 — so a
/// reversal inside a span keeps occupying it until the unit has walked `keep` past it.
fn apply_window(route: &mut NavGroupRoute, mut window: WindowOut, snap_anchor: bool) {
    if let Some(first) = window.waypoints.first_mut() {
        *first = window.start;
    }
    let moved = snap_anchor && window.start != route.anchor;
    if snap_anchor {
        route.anchor = window.start;
    }
    for c in &mut window.chokepoints {
        let same_end = route
            .chokepoints
            .iter()
            .find(|old| old.id == c.id && old.from_end == c.from_end);
        if let Some(old) = same_end.or_else(|| route.chokepoints.iter().find(|old| old.id == c.id))
        {
            c.queued_since = old.queued_since;
            if !moved && old.from_end == c.from_end {
                c.phase = old.phase;
                c.left_m = old.left_m;
                c.granted = old.granted;
            }
        }
    }
    if !moved {
        let carried: Vec<RouteChokepoint> = route
            .chokepoints
            .iter()
            .filter(|old| {
                old.phase != ChokepointPhase::Ahead
                    && !window
                        .chokepoints
                        .iter()
                        .any(|c| c.id == old.id && c.from_end == old.from_end)
            })
            .map(|old| RouteChokepoint {
                entry: 0,
                exit: 0,
                phase: ChokepointPhase::Leaving,
                ..old.clone()
            })
            .collect();
        window.chokepoints.splice(0..0, carried);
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

/// A route waiting for plan budget: the anchor stands where it is, keeping its chokepoint records
/// (its queue places and what it occupies).
fn clear_for_planning(route: &mut NavGroupRoute) {
    route.status = GroupRouteStatus::Planning;
    route.waypoints.clear();
    route.blockers.clear();
    route.portals.clear();
    route.index = 0;
    route.final_window = false;
}

/// A route with no way to its goal: it stands, and keeps holding each chokepoint it is inside or
/// leaving (as `leaving`, since it stands there) until its goal changes; the spans ahead are
/// dropped.
fn stand_unreachable(route: &mut NavGroupRoute) {
    clear_for_planning(route);
    route
        .chokepoints
        .retain(|c| c.phase != ChokepointPhase::Ahead);
    for c in &mut route.chokepoints {
        c.phase = ChokepointPhase::Leaving;
        c.entry = 0;
        c.exit = 0;
    }
    route.narrow_files = None;
    route.status = GroupRouteStatus::Unreachable;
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
    /// The slot frame's depth: the spread of the slots' `offset[1]` (0 without slots).
    depth: f32,
    /// The formation's `[lateral, depth]` spacing.
    spacing: [f32; 2],
    /// The slot frame's width: the spread of the slots' `offset[0]` plus one file spacing (0
    /// without a formation state).
    width_m: f32,
    route: Option<NavGroupRoute>,
    /// Whether enough counted members stand at their slots (or none is counted).
    cohesive: bool,
    /// Where the anchor and every member stand, gathered only for an `arrived` route following an
    /// entity.
    members_at: Vec<[f32; 3]>,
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
    class: usize,
    route: NavGroupRoute,
    step: f32,
    stop_distance: f32,
    /// P12 is active: the unit follows an entity and is in or leaving a span it was granted.
    clearing: bool,
    facing: Option<f32>,
    cohesive: bool,
    now: u64,
    timeout: u64,
    /// The trail length kept behind the anchor (and walked past a chokepoint's exit before its
    /// record is released): the slot depth plus two rank spacings.
    keep: f32,
    /// How far a `queued` anchor may still walk toward its setback point; `None` when not held.
    hold: Option<f32>,
    /// The `interact` blocker entity behind each of `route.blockers`, `None` once it is no stop.
    stops: Vec<Option<EntityId>>,
    /// The id of the span the final window's goal lies in, if any.
    goal_span: Option<[f32; 3]>,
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
    let planned = world.resource_scope(|world, nav: &mut Option<Nav>| {
        let nav = nav.as_mut()?;
        Some(reset_on_unwind(nav, Nav::clear_scratch, |nav| {
            let units = gather(world, nav, groups);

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
                if !unit.members_at.is_empty()
                    && let Some((grid, coarse)) = nav.group_layer(unit.class)
                {
                    release_cleared(grid, coarse, &mut route, &unit.members_at);
                }
                let Some(goal) = unit.goal else {
                    // The goal entity is gone: stand until the goal changes.
                    if route.status != GroupRouteStatus::Unreachable {
                        stand_unreachable(&mut route);
                    }
                    route.planning_since = None;
                    route.goal_lost = true;
                    lost.push(unit.unit);
                    // It still enters the lock pass: it holds the spans it stands in.
                    let goal = route.goal;
                    pending.push(Pending {
                        unit,
                        route,
                        goal,
                        need: None,
                        planned: false,
                        refined: false,
                    });
                    continue;
                };
                let Some((grid, coarse)) = nav.group_layer(unit.class) else {
                    continue;
                };
                let need =
                    if let Some(reason) = group_reason(grid, coarse, unit.route.as_ref(), goal) {
                        route.goal = goal;
                        Some(Need::Plan(reason))
                    } else if route.goal != goal
                        && matches!(
                            route.status,
                            GroupRouteStatus::Following
                                | GroupRouteStatus::Queued
                                | GroupRouteStatus::AtBlocker
                                | GroupRouteStatus::Arrived
                        )
                    {
                        // The goal moved inside its region: follow it without a coarse plan. A window short of
                        // the goal still advances when due, or a goal moving every tick would freeze it.
                        if !route.final_window {
                            route.goal = goal;
                            next_window_due(grid, &coarse.graph, &route).then_some(Need::NextWindow)
                        } else if route.waypoints.len() >= 2
                            && walkable_line(grid, route.waypoints[route.waypoints.len() - 2], goal)
                            && leg_spans_recorded(
                                grid,
                                coarse,
                                &route,
                                route.waypoints[route.waypoints.len() - 2],
                                goal,
                            )
                        {
                            route.goal = goal;
                            if let Some(last) = route.waypoints.last_mut() {
                                *last = goal;
                            }
                            rederive_goal_cut_exits(grid, coarse, &mut route);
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
            order
                .sort_unstable_by_key(|&i| (pending[i].route.planning_since, pending[i].unit.unit));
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
                let horizon = p.unit.group.queue_setback + keep_of(&p.unit);
                match need {
                    Need::Plan(reason) => {
                        p.planned = true;
                        route.goal_lost = false;
                        let (from, jumped_to) = if reason == GroupReason::New {
                            (route.anchor, None)
                        } else {
                            plan_start(grid, route)
                        };
                        let plan =
                            plan_group(grid, coarse, from, p.goal, p.unit.need, horizon, &config);
                        route.portals = plan.portals;
                        match plan.window {
                            Some(window) => {
                                let snap_anchor = jumped_to.is_some()
                                    || reason == GroupReason::New
                                    || from != route.anchor
                                    || grid.node_at(route.anchor).is_none();
                                apply_window(route, window, snap_anchor);
                                // The trail past the point jumped back to runs over the closure.
                                if let Some(k) = jumped_to {
                                    route.trail.truncate(k + 1);
                                }
                            }
                            None => {
                                stand_unreachable(route);
                                strands.push((p.unit.unit, p.goal, p.unit.class));
                            }
                        }
                    }
                    Need::FollowGoal => {
                        p.refined = true;
                        if let (Some(from), Some(to)) =
                            (anchor_node(grid, route), nearest_node(grid, p.goal, snap))
                        {
                            let window =
                                refine(grid, coarse, from, to, &[], p.unit.need, horizon, &config);
                            // Without portals a window reaches the goal only inside its first sector; a
                            // goal beyond it needs a coarse plan, not a window standing at the anchor.
                            if window.status == PathStatus::Complete && window.final_window {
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
                            anchor_node(grid, route),
                            nearest_node(grid, route.goal, snap),
                        ) {
                            let window =
                                refine(grid, coarse, from, to, &ids, p.unit.need, horizon, &config);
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
            let holds = chokepoint_locks(&mut pending, now);

            for (p, hold) in pending.into_iter().zip(holds) {
                let stops = match nav.group_layer(p.unit.class) {
                    Some((grid, _)) => p
                        .route
                        .blockers
                        .iter()
                        .map(|&i| {
                            let node = grid.node_at(*p.route.waypoints.get(i as usize + 1)?)?;
                            grid.stop_tag(node)
                        })
                        .collect::<Vec<_>>(),
                    // Only a lost goal reaches here without a layer: it has no blockers.
                    None => Vec::new(),
                };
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
                let goal_span = nav
                    .group_layer(p.unit.class)
                    .and_then(|(grid, coarse)| goal_span(grid, coarse, &p.route));
                let mut walk = walk_of(&p.unit, p.route, stops, now, ticks, ctx.game_dt);
                walk.hold = hold;
                walk.goal_span = goal_span;
                walks.push(walk);
            }
            walks.sort_unstable_by_key(|w| w.unit);
            fail_point("nav_group_step");
            (walks, strands, lost)
        }))
    });
    let Some((walks, strands, lost)) = planned else {
        return;
    };

    let nav = world.resource::<Nav>();
    let walked: Vec<NavGroupRoute> = par::par_map_chunks(&walks, GROUP_CHUNK, |_, chunk| {
        chunk
            .iter()
            .map(|w| advance(w, nav.and_then(|nav| nav.class_grid(w.class))))
            .collect::<Vec<_>>()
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

/// Signed planar metres along the route from the anchor to `point`, which lies on leg `k` (from
/// waypoint `k` to `k + 1`); negative once the anchor is past it.
fn along_to(route: &NavGroupRoute, k: usize, point: [f32; 3]) -> f32 {
    let wp = &route.waypoints;
    if wp.is_empty() {
        return 0.0;
    }
    let k = k.min(wp.len() - 1);
    let index = (route.index as usize).min(wp.len() - 1);
    let leg = index.saturating_sub(1);
    if leg < k {
        planar(route.anchor, wp[index])
            + wp[index..=k]
                .windows(2)
                .map(|w| planar(w[0], w[1]))
                .sum::<f32>()
            + planar(wp[k], point)
    } else if leg == k {
        // Signed along the leg: a window refined without snapping the anchor starts at the node
        // nearest it, so the anchor may stand just behind waypoint `k`.
        let next = wp.get(k + 1).copied().unwrap_or(wp[k]);
        let (dx, dz) = (next[0] - wp[k][0], next[2] - wp[k][2]);
        let len = sqrt(dx * dx + dz * dz);
        if len > 0.0 {
            let at = |p: [f32; 3]| ((p[0] - wp[k][0]) * dx + (p[2] - wp[k][2]) * dz) / len;
            at(point) - at(route.anchor)
        } else {
            planar(wp[k], point) - planar(wp[k], route.anchor)
        }
    } else {
        -planar(route.anchor, point)
    }
}

/// Planar metres along the route from the anchor to where `record`'s span begins; 0 once passed.
fn d_entry(route: &NavGroupRoute, record: &RouteChokepoint) -> f32 {
    along_to(route, record.entry as usize, record.enter_at).max(0.0)
}

/// How far short of a span's entry a [`StartLeg`] ends, so `pass_chokepoints` keeps the record
/// `ahead`.
const ENTRY_MARGIN: f32 = 0.05;

/// Where a frame about-facing at the start of its route may stand: on the leg from the anchor to its
/// next waypoint (walkable, as part of the planned window), short of any span ahead: of its entry
/// when the span is granted, of its queue setback otherwise.
#[derive(Clone, Copy)]
pub(crate) struct StartLeg {
    dir: [f32; 2],
    to_y: f32,
    len: f32,
    limit: f32,
}

impl StartLeg {
    /// The point of the stretch nearest `p`, planar, its height interpolated along the leg; `None`
    /// when `p` lies past the stretch's end.
    pub(crate) fn nearest(self, anchor: [f32; 3], p: [f32; 3]) -> Option<[f32; 3]> {
        let along = (p[0] - anchor[0]) * self.dir[0] + (p[2] - anchor[2]) * self.dir[1];
        let t = along.max(0.0);
        (along <= self.limit).then(|| {
            [
                anchor[0] + self.dir[0] * t,
                anchor[1] + (self.to_y - anchor[1]) * (t / self.len),
                anchor[2] + self.dir[1] * t,
            ]
        })
    }
}

/// `route`'s [`StartLeg`] under its group's `queue_setback`; `None` when it has no stretch to stand
/// on.
pub(crate) fn start_leg(route: &NavGroupRoute, setback: f32) -> Option<StartLeg> {
    let to = *route.waypoints.get(route.index as usize)?;
    let len = planar(route.anchor, to);
    let limit = route
        .chokepoints
        .iter()
        .filter(|r| r.phase == ChokepointPhase::Ahead)
        .map(|r| {
            let short = if r.granted { 0.0 } else { setback };
            d_entry(route, r) - short.max(ENTRY_MARGIN)
        })
        .fold(len, f32::min);
    (limit > 0.0).then(|| StartLeg {
        dir: [
            (to[0] - route.anchor[0]) / len,
            (to[2] - route.anchor[2]) / len,
        ],
        to_y: to[1],
        len,
        limit,
    })
}

/// Whether `record` is at its approach: still ahead, within `queue_setback` plus one rank spacing
/// of the entry, on a walking route.
fn at_approach(unit: &UnitIn, route: &NavGroupRoute, record: &RouteChokepoint) -> bool {
    record.phase == ChokepointPhase::Ahead
        && !route.waypoints.is_empty()
        && matches!(
            route.status,
            GroupRouteStatus::Following | GroupRouteStatus::Queued | GroupRouteStatus::AtBlocker
        )
        && d_entry(route, record) <= unit.group.queue_setback + unit.spacing[1]
}

/// Whether `record` holds its chokepoint: the anchor is inside or leaving it on a live route, or
/// stands in it `unreachable`. An `arrived` route (P17, provisional) holds a span it is inside, and
/// one it is leaving when it `follows` an entity, whose arrival lasts only until the entity moves
/// on, until no member stands on it (`release_cleared`).
fn occupying(route: &NavGroupRoute, record: &RouteChokepoint, follows: bool) -> bool {
    match record.phase {
        ChokepointPhase::Ahead => false,
        _ if may_hold(route) => true,
        ChokepointPhase::Inside => route.status == GroupRouteStatus::Arrived,
        ChokepointPhase::Leaving => follows && route.status == GroupRouteStatus::Arrived,
    }
}

/// Whether `record` holds its span in the lock pass: occupied, or granted and not yet entered.
/// `follows` is whether the unit's goal is an entity.
pub(crate) fn held(route: &NavGroupRoute, record: &RouteChokepoint, follows: bool) -> bool {
    occupying(route, record, follows) || (record.granted && may_hold(route))
}

/// A reverser's new direction holds against opposite requests, because the unit is already on the
/// span and turning that way.
fn new_way(route: &NavGroupRoute, record: &RouteChokepoint) -> bool {
    !record.granted
        && route.chokepoints.iter().any(|old| {
            old.id == record.id
                && old.from_end != record.from_end
                && old.granted
                && old.phase != ChokepointPhase::Ahead
        })
}

/// Whether `unit`'s goal is an entity.
fn follows(unit: &UnitIn) -> bool {
    unit.group.goal.entity.is_some()
}

/// Whether a route in its status keeps the spans it holds.
fn may_hold(route: &NavGroupRoute) -> bool {
    matches!(
        route.status,
        GroupRouteStatus::Following
            | GroupRouteStatus::Queued
            | GroupRouteStatus::AtBlocker
            | GroupRouteStatus::Planning
            | GroupRouteStatus::Unreachable
    )
}

/// Whether `record` is a span its unit has not been granted yet.
fn ungranted(record: &RouteChokepoint) -> bool {
    record.phase == ChokepointPhase::Ahead && !record.granted
}

/// The trail length kept behind the anchor, and walked past a chokepoint's exit before its record
/// is released: the slot depth plus two rank spacings.
fn keep_of(unit: &UnitIn) -> f32 {
    unit.depth + 2.0 * unit.spacing[1]
}

/// Planar metres along the waypoints `wp` from `a` on leg `leg_a` to `b` on leg `leg_b` (leg `k`
/// runs from waypoint `k` to `k + 1`), without the anchor.
fn route_between(wp: &[[f32; 3]], leg_a: usize, a: [f32; 3], leg_b: usize, b: [f32; 3]) -> f32 {
    if leg_b <= leg_a || wp.len() < 2 {
        return planar(a, b);
    }
    let last = wp.len() - 1;
    let (from, to) = ((leg_a + 1).min(last), leg_b.min(last));
    planar(a, wp[from])
        + wp[from..=to]
            .windows(2)
            .map(|w| planar(w[0], w[1]))
            .sum::<f32>()
        + planar(wp[to], b)
}

/// The leg `record`'s span ends on.
fn leave_leg(record: &RouteChokepoint) -> usize {
    (record.exit as usize).saturating_sub(1)
}

/// Whether `record`'s `leave_at` lies on the current waypoints (a record carried over from an
/// earlier window, or kept by an unreachable route, does not).
fn leaves_on_route(route: &NavGroupRoute, record: &RouteChokepoint) -> bool {
    let wp = &route.waypoints;
    let leg = leave_leg(record);
    leg + 1 < wp.len()
        && planar(
            project(record.leave_at, wp[leg], wp[leg + 1]),
            record.leave_at,
        ) < 1e-3
}

/// Planar metres along the route from where `prev`'s span ends to where `next`'s begins.
fn span_gap(route: &NavGroupRoute, prev: &RouteChokepoint, next: &RouteChokepoint) -> f32 {
    if leaves_on_route(route, prev) {
        route_between(
            &route.waypoints,
            leave_leg(prev),
            prev.leave_at,
            next.entry as usize,
            next.enter_at,
        )
    } else {
        prev.left_m + d_entry(route, next)
    }
}

/// The route's chains, as index ranges into `route.chokepoints`: each starts at a record that is
/// held or at its approach and takes in each following record whose span begins less than
/// `queue_setback` plus the trail length past the previous one's end, so that when one record is
/// released the next is already at its approach. A chain is requested and held as one.
fn chains(unit: &UnitIn, route: &NavGroupRoute) -> Vec<core::ops::Range<usize>> {
    let records = &route.chokepoints;
    let reach = unit.group.queue_setback + keep_of(unit);
    let mut out = Vec::new();
    let mut k = 0;
    while k < records.len() {
        let r = &records[k];
        if !(occupying(route, r, follows(unit)) || at_approach(unit, route, r)) {
            k += 1;
            continue;
        }
        let mut end = k + 1;
        while end < records.len() && span_gap(route, &records[end - 1], &records[end]) < reach {
            end += 1;
        }
        out.push(k..end);
        k = end;
    }
    out
}

/// Whether `chain`'s first record still ahead is at its approach.
fn chain_at_approach(
    unit: &UnitIn,
    route: &NavGroupRoute,
    chain: &core::ops::Range<usize>,
) -> bool {
    route.chokepoints[chain.clone()]
        .iter()
        .find(|r| r.phase == ChokepointPhase::Ahead)
        .is_some_and(|r| at_approach(unit, route, r))
}

/// The lock key of `unit`'s new entry toward `from_end` among one span's `entries`, if `unit` is
/// reversing toward that end: that entry is ungranted and the unit's old one, the record it turned
/// back from, is granted the other way. Only reversers are exempt from each other: a carried record
/// guards its unit's turning members against units entering from outside, but two reversers are both
/// on the span already, and one must walk.
fn reversing_key(entries: &[LockEntry], unit: usize, from_end: u32) -> Option<(u64, EntityId)> {
    let of_unit = || entries.iter().filter(|e| e.6 == unit);
    of_unit().find(|e| e.2 != from_end && e.5)?;
    of_unit().find(|e| e.2 == from_end && !e.5).map(|e| e.3)
}

/// The lock key of `unit`'s `from_end` entry, granted or not, when `unit` also has a granted entry
/// the other way. Its members still turning on that old record head away along `from_end`, so a unit
/// with the earlier key already on the span ahead of them crosses with the turn, and standing it for
/// the record would only stop that traffic.
fn turning_toward(entries: &[LockEntry], unit: usize, from_end: u32) -> Option<(u64, EntityId)> {
    let of_unit = || entries.iter().filter(|e| e.6 == unit);
    of_unit().find(|e| e.2 != from_end && e.5)?;
    of_unit().find(|e| e.2 == from_end).map(|e| e.3)
}

/// Whether the opposing `entry` lets `unit`, crossing from `from_end`, go: both units are reversing
/// toward that end and `unit`'s key is the earlier.
fn goes_first(entries: &[LockEntry], unit: usize, entry: &LockEntry, from_end: u32) -> bool {
    reversing_key(entries, unit, from_end)
        .zip(reversing_key(entries, entry.6, from_end))
        .is_some_and(|(ours, theirs)| ours < theirs)
}

/// (side, id bits, from_end, chain key (queued_since, unit), record held, granted, pending index)
type LockEntry = (u32, [u32; 3], u32, (u64, EntityId), bool, bool, usize);

/// Whether the opposing `entry` stands in the way of a request with `key`; `turned` is whether the
/// request is for a unit's new direction on a span it is already on.
fn blocks(entries: &[LockEntry], entry: &LockEntry, key: (u64, EntityId), turned: bool) -> bool {
    if !turned {
        // A normal request: held, or an earlier key.
        entry.4 || entry.3 < key
    } else if reversing_key(entries, entry.6, entry.2).is_some() {
        // Both units newly turned, toward opposite ends: key order.
        entry.3 < key
    } else {
        // Otherwise a turned unit yields only to holders, and to one with no grant only if its key
        // is earlier: with a later key that holder stands for the turned unit.
        entry.4 && (entry.5 || entry.3 < key)
    }
}

/// The chokepoint locks, serial over the routes after planning: stamps each chain at its approach,
/// grants or queues each unit's request, and sets `narrow_files`. Returns how far each `queued` unit
/// may still walk. Units of one `side` share a chokepoint one direction at a time; different sides
/// never interact.
fn chokepoint_locks(pending: &mut [Pending], now: u64) -> Vec<Option<f32>> {
    // Per unit, its chains with their key.
    type Chain = (core::ops::Range<usize>, (u64, EntityId));
    let bits = |id: [f32; 3]| id.map(f32::to_bits);
    let mut entries: Vec<LockEntry> = Vec::new();
    let mut unit_chains: Vec<Vec<Chain>> = Vec::with_capacity(pending.len());
    for (i, p) in pending.iter_mut().enumerate() {
        let mut own = Vec::new();
        for chain in chains(&p.unit, &p.route) {
            if chain_at_approach(&p.unit, &p.route, &chain) {
                for r in &mut p.route.chokepoints[chain.clone()] {
                    r.queued_since.get_or_insert(now);
                }
            }
            let records = &p.route.chokepoints[chain.clone()];
            let since = records.iter().filter_map(|r| r.queued_since).min();
            let key = (since.unwrap_or(now), p.unit.unit);
            for r in records {
                let held = held(&p.route, r, follows(&p.unit)) || new_way(&p.route, r);
                entries.push((
                    p.unit.group.side,
                    bits(r.id),
                    r.from_end,
                    key,
                    held,
                    r.granted,
                    i,
                ));
            }
            own.push((chain, key));
        }
        unit_chains.push(own);
    }
    entries.sort_unstable();
    let same = |side: u32, id: [u32; 3]| {
        let lo = entries.partition_point(|e| (e.0, e.1) < (side, id));
        let hi = entries.partition_point(|e| (e.0, e.1) <= (side, id));
        &entries[lo..hi]
    };
    let mut holds = vec![None; pending.len()];
    for (i, p) in pending.iter_mut().enumerate() {
        let side = p.unit.group.side;
        let mut hold: Option<f32> = None;
        let live = matches!(
            p.route.status,
            GroupRouteStatus::Following | GroupRouteStatus::Queued | GroupRouteStatus::AtBlocker
        );
        // The request is the first chain with spans not yet granted (a fresh chain, or the
        // unentered suffix of a held one); those spans are granted together or not at all.
        let request = unit_chains[i]
            .iter()
            .find(|(chain, _)| p.route.chokepoints[chain.clone()].iter().any(ungranted))
            .filter(|_| live);
        if let Some((chain, key)) = request {
            let records = &p.route.chokepoints[chain.clone()];
            // A request let through only by `goes_first` walks on ungranted, so that no span is
            // granted both ways.
            let (mut denied, mut exempted) = (false, false);
            for r in records.iter().filter(|r| ungranted(r)) {
                let span = same(side, bits(r.id));
                for e in span {
                    if e.6 != i && e.2 != r.from_end && blocks(span, e, *key, new_way(&p.route, r))
                    {
                        exempted = true;
                        denied |= !goes_first(span, i, e, r.from_end);
                    }
                }
            }
            if denied {
                let first = records.iter().find(|r| ungranted(r));
                let d = first.map_or(0.0, |r| d_entry(&p.route, r));
                hold = Some((d - p.unit.group.queue_setback).max(0.0));
            } else if !exempted {
                for r in &mut p.route.chokepoints[chain.clone()] {
                    r.granted = true;
                }
            }
        }
        // Two opposite held spans arise only from an edit, or from a chain longer than a lengthened
        // window: a granted record beats an ungranted one, else the chain with the later key stands
        // until the other releases (keys can invert, as `apply_window` merges `queued_since` by id
        // across directions). A unit inside a span it was never granted stands, which cannot
        // deadlock: the lock never stops a granted holder for it, and the holder only passes the
        // stander physically. Two units reversing on one span toward the same end are no such clash
        // for the one with the earlier key: they go in key order, the first on that exemption,
        // never on a grant. It keeps going once its own old record releases, as a unit with an
        // earlier key than one turning its way. A unit already turned on the span never waits
        // behind a unit that merely waits with an older key: it yields only to units that hold the
        // span, and to one holding it without a grant only if that one's key is earlier. Two units
        // turned toward opposite ends on one span go in key order, and the later one stands until
        // the first has passed.
        if live {
            let clash = unit_chains[i].iter().any(|(chain, key)| {
                p.route.chokepoints[chain.clone()]
                    .iter()
                    .filter(|r| held(&p.route, r, follows(&p.unit)))
                    .any(|r| {
                        let span = same(side, bits(r.id));
                        span.iter().any(|e| {
                            e.6 != i
                                && e.4
                                && e.2 != r.from_end
                                && ((e.5 && !r.granted) || (e.5 == r.granted && e.3 < *key))
                                && !goes_first(span, i, e, r.from_end)
                                && turning_toward(span, e.6, r.from_end)
                                    .is_none_or(|theirs| *key >= theirs)
                        })
                    })
            });
            if clash {
                hold = Some(0.0);
            }
        }
        if hold.is_some() {
            p.route.status = GroupRouteStatus::Queued;
        } else if p.route.status == GroupRouteStatus::Queued {
            p.route.status = GroupRouteStatus::Following;
        }
        holds[i] = hold;
        p.route.narrow_files = narrow_files(&p.unit, &p.route);
    }
    holds
}

/// The files a unit narrows to: with `narrow: auto` and a chokepoint at its approach or held, the
/// files the narrowest such span allows, once the unit is wider than that span allows (and kept
/// until the span is released, so a narrowed unit does not reform early). An `arrived` unit reforms
/// off a span it is leaving: it holds that span only while a member stands on it, and narrowed its
/// column would stay on it. A span it is leaving never narrows a unit again, so a follower arriving
/// and walking on behind a jittering goal does not flip its layout.
fn narrow_files(unit: &UnitIn, route: &NavGroupRoute) -> Option<u32> {
    if unit.group.narrow == NarrowMode::Off {
        return None;
    }
    let margin = 2.0 * unit.group.narrow_margin;
    let spans = route.chokepoints.iter().filter(|r| {
        let keeps = r.phase != ChokepointPhase::Leaving
            || (route.status != GroupRouteStatus::Arrived && route.narrow_files.is_some());
        at_approach(unit, route, r) || (occupying(route, r, follows(unit)) && keeps)
    });
    let mut files: Option<u32> = None;
    let mut too_wide = false;
    for r in spans {
        let n = ((r.width - margin) / unit.spacing[0]).floor().max(1.0) as u32;
        files = Some(files.map_or(n, |f| f.min(n)));
        too_wide |= unit.width_m > r.width - margin;
    }
    files.filter(|_| route.narrow_files.is_some() || too_wide)
}

fn walk_of(
    unit: &UnitIn,
    route: NavGroupRoute,
    stops: Vec<Option<EntityId>>,
    now: u64,
    ticks: impl Fn(f32) -> u64,
    game_dt: f32,
) -> Walk {
    // P12: a follower holding a span walks up to its hero, so it releases the span lock sooner.
    let clearing = unit.group.goal.entity.is_some() && clearing_span(&route);
    let stop_distance = if clearing {
        0.0
    } else {
        unit.group.stop_distance
    };
    Walk {
        unit: unit.unit,
        class: unit.class,
        route,
        step: unit.group.speed * game_dt,
        stop_distance,
        clearing,
        facing: unit.group.facing_deg,
        cohesive: unit.cohesive,
        now,
        timeout: ticks(unit.group.cohesion_timeout_s),
        keep: keep_of(unit),
        hold: None,
        stops,
        goal_span: None,
    }
}

/// Whether the unit is in or leaving a span it was granted.
fn clearing_span(route: &NavGroupRoute) -> bool {
    route
        .chokepoints
        .iter()
        .any(|r| r.granted && r.phase != ChokepointPhase::Ahead)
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
            // A routed unit stands at its route anchor, not at its `Transform`.
            (None, Some(entity)) => match world.get::<NavGroupRoute>(entity).ok().flatten() {
                Some(r) => Some(r.anchor),
                None => world_transform(world, entity).map(|t| t.trs.translation),
            },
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
        let depth = state.map_or(0.0, |s| {
            let (lo, hi) = s.slots.iter().fold((f32::MAX, f32::MIN), |(lo, hi), r| {
                (lo.min(r.offset[1]), hi.max(r.offset[1]))
            });
            if s.slots.is_empty() { 0.0 } else { hi - lo }
        });
        let formation = world.get::<Formation>(unit).ok().flatten();
        let heading = state
            .map(|s| s.heading_deg)
            .unwrap_or_else(|| formation.map_or(0.0, |f| f.facing_deg));
        let spacing = formation.map_or([1.2, 1.4], |f| f.spacing);
        let width_m = state.map_or(0.0, |s| {
            let (lo, hi) = s.slots.iter().fold((f32::MAX, f32::MIN), |(lo, hi), r| {
                (lo.min(r.offset[0]), hi.max(r.offset[0]))
            });
            if s.slots.is_empty() {
                0.0
            } else {
                hi - lo + spacing[0]
            }
        });
        let reach = sqrt(spacing[0] * spacing[0] + spacing[1] * spacing[1]);
        let start = members.partition_point(|&(u, _)| u < unit);
        let end = members.partition_point(|&(u, _)| u <= unit);
        let mut route = world.get::<NavGroupRoute>(unit).ok().flatten().cloned();
        // `formation_step` records in `FormationState::anchor` where the anchor belongs: the one
        // it read, bit for bit, unless a starting about-face placed the frame, and the anchor with
        // it, on its route.
        // So the frame overwrites an outside write to an arrived or starting route's anchor.
        // It writes only a unit with a `Formation` and a `Group`; any other state is stale.
        // (`FormationStepRan` would not do: it is not snapshotted, so a restored world would skip a
        // sync.) A wrapper running `formation_step` less often than `nav_group_step` is not covered.
        if let Some(r) = route.as_mut()
            && let Some(s) = state
            && s.layout.is_some()
            && formation.is_some()
            && world.has::<Group>(unit)
            && matches!(
                route_frame(r, spacing),
                RouteFrame::Starting | RouteFrame::Arrived
            )
        {
            r.anchor = s.anchor;
        }
        let parked_follower = group.goal.entity.is_some()
            && route
                .as_ref()
                .is_some_and(|r| r.status == GroupRouteStatus::Arrived);
        let members_at = if parked_follower {
            members[start..end]
                .iter()
                .filter_map(|&(_, m)| world_translation(world, m))
                .chain(route.as_ref().map(|r| r.anchor))
                .collect()
        } else {
            Vec::new()
        };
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
            let at = world_translation(world, member);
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
        out.push(UnitIn {
            unit,
            group,
            class: 0,
            goal,
            pos: pose.trs.translation,
            heading,
            need,
            depth,
            spacing,
            width_m,
            route,
            cohesive,
            members_at,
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

/// Drops trail points from the front while the polyline `trail[1..] + [anchor]` is still `keep`
/// metres long (planar).
fn trim_trail(route: &mut NavGroupRoute, keep: f32) {
    let n = route.trail.len();
    // `suffix[k]`: the planar length from trail point `k` to the anchor (point `n`).
    let mut suffix = vec![0.0f32; n + 1];
    for k in (0..n).rev() {
        let next = route.trail.get(k + 1).copied().unwrap_or(route.anchor);
        let (dx, dz) = (next[0] - route.trail[k][0], next[2] - route.trail[k][2]);
        suffix[k] = suffix[k + 1] + sqrt(dx * dx + dz * dz);
    }
    let drop = (0..n).take_while(|&k| suffix[k + 1] >= keep).count();
    route.trail.drain(..drop);
}

/// One unit's walk this tick: a blocker stop holds or resumes, cohesion holds the anchor (until its
/// timeout), then the anchor walks.
fn advance(walk: &Walk, grid: Option<&NavGrid>) -> NavGroupRoute {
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
        GroupRouteStatus::Following | GroupRouteStatus::Queued => {}
        _ => return route,
    }
    // A unit in or leaving a span it was granted walks on: its column must clear the span.
    if walk.cohesive || clearing_span(&route) {
        route.waiting_since = None;
    } else {
        let since = *route.waiting_since.get_or_insert(walk.now);
        if walk.now.saturating_sub(since) < walk.timeout {
            return route;
        }
    }
    let step = walk.hold.map_or(walk.step, |hold| walk.step.min(hold));
    let walked = walk_along(
        &mut route,
        grid,
        step,
        walk.stop_distance,
        walk.clearing,
        &stop_at,
    );
    pass_chokepoints(&mut route, walked, walk.keep, walk.goal_span);
    trim_trail(&mut route, walk.keep);
    if route.status == GroupRouteStatus::Arrived
        && let Some(facing) = walk.facing
    {
        route.heading_deg = facing;
    }
    route
}

/// Walks the anchor `step` metres along the waypoints (horizontal distance). Mid-leg it stands on
/// the floor of the node under it, reached along the links from the node it stood on, or from its
/// leg's waypoint ([`leg_floor`]). It
/// stops `at_blocker` on reaching a blocker waypoint whose region is still a stop; on the final
/// window it is `arrived` once within `stop_distance` of the last waypoint, measured along the route,
/// or at once, while `clearing`, when that waypoint lies behind the anchor on its leg. Each waypoint
/// passed goes onto the trail; a refined window's waypoint 0 never does, except as the start of a
/// route whose trail is still empty when the anchor first moves. Returns the metres walked.
fn walk_along(
    route: &mut NavGroupRoute,
    grid: Option<&NavGrid>,
    step: f32,
    stop_distance: f32,
    clearing: bool,
    stop_at: &dyn Fn(&NavGroupRoute, usize) -> Option<EntityId>,
) -> f32 {
    if route.waypoints.is_empty() {
        return 0.0;
    }
    let last = route.waypoints.len() - 1;
    let mut index = (route.index as usize).min(last);
    // While `clearing`, a goal that stepped back behind the anchor on its last leg is reached, not
    // walked back to, so a record's `left_m` grows only with progress past its exit.
    if clearing
        && route.final_window
        && index == last
        && last > 0
        && along_to(route, last - 1, route.waypoints[last]) <= 0.0
    {
        route.status = GroupRouteStatus::Arrived;
        return 0.0;
    }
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
    let total = left;
    let start = route.anchor;
    let first_move = route.trail.is_empty();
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
                return total - left;
            }
            if index == last {
                break;
            }
            if index > 0 {
                route.trail.push(target);
            }
            index += 1;
        } else {
            let t = left / d;
            let from = anchor;
            let mut to = from;
            for (a, b) in to.iter_mut().zip(target) {
                *a += (b - *a) * t;
            }
            // The leg's straight line can pass under a rise: stand on the floor the links reach.
            if let Some(y) = grid.and_then(|grid| leg_floor(grid, route, index, from, to)) {
                to[1] = y;
            }
            anchor = to;
            left = 0.0;
            break;
        }
    }
    if first_move && anchor != start {
        route.trail.insert(0, route.waypoints[0]);
    }
    route.anchor = anchor;
    route.index = index as u32;
    if arrives {
        route.status = GroupRouteStatus::Arrived;
    }
    total - left
}

/// Moves each chokepoint record's phase on from the anchor's waypoint index, adds the metres walked
/// to every record already `leaving`, and releases from the front the `leaving` records walked
/// `keep` metres past their exit. The record of `goal_span`, cut at the goal, stays `inside`: its
/// `leave_at` is the goal, not the span's end, so the unit only leaves once a moved goal takes the
/// last leg past it.
fn pass_chokepoints(
    route: &mut NavGroupRoute,
    walked: f32,
    keep: f32,
    goal_span: Option<[f32; 3]>,
) {
    let last = route.waypoints.len().saturating_sub(1);
    for k in 0..route.chokepoints.len() {
        let record = &route.chokepoints[k];
        let mut phase = record.phase;
        if phase == ChokepointPhase::Ahead
            && along_to(route, record.entry as usize, record.enter_at) <= 0.0
        {
            phase = ChokepointPhase::Inside;
        }
        let leave_leg = (record.exit as usize).saturating_sub(1);
        let goal_cut = record.exit as usize == last && goal_span == Some(record.id);
        if phase == ChokepointPhase::Inside
            && !goal_cut
            && along_to(route, leave_leg, record.leave_at) <= 0.0
        {
            phase = ChokepointPhase::Leaving;
        }
        let record = &mut route.chokepoints[k];
        if record.phase == ChokepointPhase::Leaving {
            record.left_m += walked;
        }
        record.phase = phase;
    }
    let released = route
        .chokepoints
        .iter()
        .take_while(|c| c.phase == ChokepointPhase::Leaving && c.left_m >= keep)
        .count();
    route.chokepoints.drain(..released);
}

/// The closest point to `p` on the segment `a`–`b`, planar, its height interpolated.
fn project(p: [f32; 3], a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
    let len2 = dx * dx + dz * dz;
    if len2 <= 0.0 {
        return a;
    }
    let t = (((p[0] - a[0]) * dx + (p[2] - a[2]) * dz) / len2).clamp(0.0, 1.0);
    [a[0] + dx * t, a[1] + (b[1] - a[1]) * t, a[2] + dz * t]
}

/// The planar distance between two points.
fn planar(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
    sqrt(dx * dx + dz * dz)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_nav::{Chokepoint, Chokepoints, Clearance, ColumnSource, FloorSample, GridParams};

    /// `ludion-nav`'s narrow T: three rooms joined by a 4-cell corridor across and a 4-cell stem.
    struct NarrowT;

    impl ColumnSource for NarrowT {
        fn column(&self, i: u32, j: u32, _center: [f32; 2], out: &mut Vec<FloorSample>) {
            let room =
                |x: (u32, u32), z: (u32, u32)| (x.0..=x.1).contains(&i) && (z.0..=z.1).contains(&j);
            let across = (20..=75).contains(&i) && (30..=33).contains(&j);
            let down = (46..=49).contains(&i) && (34..=59).contains(&j);
            if room((0, 19), (22, 41))
                || room((76, 95), (22, 41))
                || room((38, 57), (60, 79))
                || across
                || down
            {
                out.push(FloorSample {
                    y: 0.0,
                    normal: [0.0, 1.0, 0.0],
                    headroom: f32::INFINITY,
                });
            }
        }
    }

    fn narrow_t() -> (NavGrid, Chokepoints) {
        let params = GridParams {
            origin: [0.0, 0.0],
            cell_size: 1.0,
            nx: 96,
            nz: 80,
            agent_height: 1.8,
            max_step: 0.4,
            max_slope_deg: 45.0,
        };
        let grid = NavGrid::build(params, &NarrowT);
        let chokepoints = Chokepoints::compute(&grid, &Clearance::compute(&grid, 16), 8.0);
        (grid, chokepoints)
    }

    fn nodes(grid: &NavGrid, points: &[[f32; 2]]) -> Vec<NodeId> {
        points
            .iter()
            .map(|&[x, z]| grid.node_at([x, 0.0, z]).expect("a floor node"))
            .collect()
    }

    #[test]
    fn a_window_starting_past_the_mouth_records_the_whole_crossing() {
        let (grid, chokepoints) = narrow_t();
        let stem = chokepoints
            .list()
            .iter()
            .find(|c| c.end_points[0][0] == c.end_points[1][0])
            .expect("the stem");
        // From the room just outside the stem's mouth (t > 1) down its west edge, off the centre
        // line, to the junction; the window's first node cuts the run.
        let mut points = vec![[47.5, 63.5]];
        points.extend((34..=62).rev().map(|z| [46.5, z as f32 + 0.5]));
        let run = nodes(&grid, &points);
        assert!(
            run.iter()
                .all(|&n| chokepoints.chokepoint_at(&grid, n).is_none()
                    && chokepoints.span_at(&grid, n).is_some()),
            "the run is in the span, off its centre line"
        );
        assert!(crosses(&grid, &chokepoints, stem, &run, [true, false]));
    }

    #[test]
    fn a_one_node_gate_counts_when_touched() {
        let (grid, chokepoints) = narrow_t();
        let stem = &chokepoints.list()[0];
        let gate = Chokepoint {
            end_points: [stem.end_points[0]; 2],
            ..stem.clone()
        };
        let run = nodes(&grid, &[[46.5, 50.5]]);
        assert!(chokepoints.chokepoint_at(&grid, run[0]).is_none());
        assert!(crosses(&grid, &chokepoints, &gate, &run, [false, false]));
    }

    /// A 16-cell-wide strip, one 16-cell sector tall, narrowed to a 4-cell corridor over x 40..76.
    struct Strip;

    impl ColumnSource for Strip {
        fn column(&self, i: u32, j: u32, _center: [f32; 2], out: &mut Vec<FloorSample>) {
            if !(40..76).contains(&i) || (6..=9).contains(&j) {
                out.push(FloorSample {
                    y: 0.0,
                    normal: [0.0, 1.0, 0.0],
                    headroom: f32::INFINITY,
                });
            }
        }
    }

    #[test]
    fn a_replan_from_under_the_floor_starts_in_its_column() {
        let (grid, _) = narrow_t();
        let route = NavGroupRoute {
            anchor: [10.2, -2.5, 30.7],
            trail: vec![[2.5, 0.0, 30.5]],
            ..NavGroupRoute::default()
        };
        assert_eq!(plan_start(&grid, &route), ([10.5, 0.0, 30.5], None));
    }

    #[test]
    fn a_replan_from_a_blocked_node_starts_from_the_trail() {
        let (mut grid, _) = narrow_t();
        let at = nodes(&grid, &[[10.5, 30.5]])[0];
        let mut overlay = ludion_nav::NavOverlay::new(grid.node_count());
        overlay.block(at.0);
        grid.set_overlay(Some(overlay));
        for y in [0.0, -2.5] {
            let route = NavGroupRoute {
                anchor: [10.5, y, 30.5],
                trail: vec![[2.5, 0.0, 30.5]],
                ..NavGroupRoute::default()
            };
            let want = ([2.5, 0.0, 30.5], Some(0));
            assert_eq!(plan_start(&grid, &route), want, "anchor at y {y}");
        }
    }

    /// A strip along x with a bed at 0 under a deck at 2.5 in every column.
    struct Deck;

    impl ColumnSource for Deck {
        fn column(&self, _i: u32, _j: u32, _center: [f32; 2], out: &mut Vec<FloorSample>) {
            for y in [0.0, 2.5] {
                out.push(FloorSample {
                    y,
                    normal: [0.0, 1.0, 0.0],
                    headroom: f32::INFINITY,
                });
            }
        }
    }

    /// Floor at 0 up to x = 8, then a floor at 2 that no link reaches.
    struct Cliff;

    impl ColumnSource for Cliff {
        fn column(&self, i: u32, _j: u32, _center: [f32; 2], out: &mut Vec<FloorSample>) {
            out.push(FloorSample {
                y: if i < 8 { 0.0 } else { 2.0 },
                normal: [0.0, 1.0, 0.0],
                headroom: f32::INFINITY,
            });
        }
    }

    fn row(source: &impl ColumnSource) -> NavGrid {
        let params = GridParams {
            origin: [0.0, 0.0],
            cell_size: 1.0,
            nx: 24,
            nz: 1,
            agent_height: 1.8,
            max_step: 0.3,
            max_slope_deg: 45.0,
        };
        NavGrid::build(params, source)
    }

    thread_local! {
        /// Calls of [`leg_node`] on this thread.
        pub(super) static LEG_WALKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    /// Anchor heights just off the deck: well under it, and by a rounding-sized error.
    const OFF_DECK: [f32; 2] = [2.0, 2.5 - 1e-4];

    /// A following route whose anchor stands at height `y`, off the deck.
    fn sunk(y: f32, waypoints: [[f32; 3]; 2], index: u32) -> NavGroupRoute {
        NavGroupRoute {
            waypoints: waypoints.to_vec(),
            index,
            status: GroupRouteStatus::Following,
            anchor: [5.2, y, 0.5],
            ..NavGroupRoute::default()
        }
    }

    fn walk_one(route: &mut NavGroupRoute, grid: &NavGrid) {
        walk_along(route, Some(grid), 1.0, 0.0, false, &|_, _| None);
    }

    #[test]
    fn a_sunk_anchor_walks_on_the_deck_its_leg_runs_on() {
        let grid = row(&Deck);
        for y in OFF_DECK {
            let mut route = sunk(y, [[0.5, 2.5, 0.5], [20.5, 2.5, 0.5]], 1);
            for tick in 1..=2 {
                walk_one(&mut route, &grid);
                assert_eq!(route.anchor[1], 2.5, "from y {y}, tick {tick}");
            }
        }
    }

    #[test]
    fn a_sunk_anchor_walks_on_the_deck_its_first_waypoint_is_on() {
        let grid = row(&Deck);
        for y in OFF_DECK {
            let mut route = sunk(y, [[8.5, 2.5, 0.5], [20.5, 2.5, 0.5]], 0);
            walk_one(&mut route, &grid);
            assert_eq!(route.anchor[1], 2.5, "from y {y}");
        }
    }

    #[test]
    fn a_replan_from_a_sunk_deck_anchor_starts_on_the_deck() {
        let grid = row(&Deck);
        let deck = floor_node(&grid, [5.5, 2.5, 0.5]);
        for y in OFF_DECK {
            let route = sunk(y, [[0.5, 2.5, 0.5], [20.5, 2.5, 0.5]], 1);
            assert_eq!(anchor_node(&grid, &route), deck, "from y {y}");
            let (from, trail) = plan_start(&grid, &route);
            assert_eq!(trail, None, "from y {y}");
            // The planner snaps its start the same way.
            let snap = 2.0 * grid.params().cell_size;
            assert_eq!(nearest_node(&grid, from, snap), deck, "from {from:?}");
        }
    }

    #[test]
    fn the_leg_long_walk_runs_once_for_an_anchor_off_its_floor() {
        let grid = row(&Deck);
        let mut route = sunk(2.0, [[0.5, 2.5, 0.5], [20.5, 2.5, 0.5]], 1);
        LEG_WALKS.set(0);
        for _ in 0..10 {
            walk_one(&mut route, &grid);
        }
        assert_eq!(route.anchor, [15.2, 2.5, 0.5]);
        assert_eq!(LEG_WALKS.get(), 1);
    }

    #[test]
    fn a_leg_the_links_no_longer_reach_leaves_the_anchor_on_a_floor() {
        let grid = row(&Cliff);
        let mut route = NavGroupRoute {
            waypoints: vec![[0.5, 0.0, 0.5], [20.5, 2.0, 0.5]],
            index: 1,
            status: GroupRouteStatus::Following,
            anchor: [10.5, 1.0, 0.5],
            ..NavGroupRoute::default()
        };
        walk_one(&mut route, &grid);
        assert_eq!(route.anchor[1], 2.0);
    }

    #[test]
    fn a_window_whose_extended_box_holds_a_span_is_searched_once() {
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
        let grid = NavGrid::build(params, &Strip);
        let clearance = Clearance::compute(&grid, config.sector_cells);
        let graph = SectorGraph::build(&grid, config.sector_cells);
        let chokepoints = Chokepoints::compute(&grid, &clearance, config.chokepoint_width);
        let mut coarse = Coarse {
            span_sectors: crate::nav::span_sectors(&grid, &graph, &chokepoints),
            graph,
            chokepoints,
            clearance,
            plan: Default::default(),
            window: Default::default(),
        };
        assert_eq!(
            coarse.chokepoints.list().len(),
            1,
            "the corridor is the one span"
        );
        let at = |x: f32| [x, 0.0, 8.5];

        // The base window (sectors 0..3) ends inside the corridor; the loop would lengthen it twice.
        let plan = plan_group(&grid, &mut coarse, at(2.5), at(188.5), 1.0, 0.0, &config);
        let window = plan.window.expect("reachable");
        assert_eq!(window.searches, 1);
        // The same records as the loop's last search, at base + 2 sectors.
        let start = grid.node_at(at(2.5)).unwrap();
        let end = grid.node_at(at(188.5)).unwrap();
        coarse
            .graph
            .plan(&grid, start, end, &PathOptions::default(), &mut coarse.plan);
        let ids = coarse.plan.portals().to_vec();
        let query = WindowQuery {
            rect: ludion_nav::CellRect::whole(&grid),
            clearance: Some(&coarse.clearance),
            clearance_need: 1.0,
            deficit_cost: config.deficit_cost,
            opts: PathOptions {
                partial: false,
                ..PathOptions::default()
            },
        };
        let sectors = config.group_window_sectors + 2;
        let long = (coarse.graph).refine_window(
            &grid,
            start,
            end,
            &ids,
            sectors,
            &query,
            &mut coarse.window,
        );
        let points = long.pulled.points;
        let path = coarse.window.path();
        let records = window_records(
            &grid,
            &coarse.graph,
            &coarse.chokepoints,
            path,
            &points,
            start,
            false,
        );
        assert_eq!(window.waypoints, points);
        assert_eq!(window.chokepoints, records);
        assert_eq!(records.len(), 1, "the window crosses the corridor whole");
        assert!(points.last().unwrap()[0] > 76.0);

        // The corridor's narrow nodes reach past its far end, so its span holds sectors 2..=5.
        assert_eq!(coarse.span_sectors, [2, 3, 4, 5]);
        // From sector 6 the window reaching x 144 holds no span node: one search at the base.
        let far = plan_group(&grid, &mut coarse, at(98.5), at(188.5), 1.0, 0.0, &config);
        let far = far.window.expect("reachable");
        assert_eq!(far.searches, 1);
        assert!(far.chokepoints.is_empty());
        assert!(
            far.waypoints.last().unwrap()[0] <= 144.5,
            "{:?}",
            far.waypoints.last()
        );
    }

    const FIRST: [f32; 3] = [5.0, 0.0, 1.0];
    const SECOND: [f32; 3] = [15.0, 0.0, 1.0];

    fn x(at: f32) -> [f32; 3] {
        [at, 0.0, 0.0]
    }

    /// A unit walking `+x` along `waypoints` from `anchor`, with `records`.
    fn pending(
        unit: u32,
        waypoints: &[f32],
        anchor: f32,
        records: Vec<RouteChokepoint>,
    ) -> Pending {
        let route = NavGroupRoute {
            anchor: x(anchor),
            waypoints: waypoints.iter().map(|&w| x(w)).collect(),
            index: 1,
            chokepoints: records,
            status: GroupRouteStatus::Following,
            ..NavGroupRoute::default()
        };
        Pending {
            unit: UnitIn {
                unit: EntityId::new(unit, 0),
                group: serde_json::from_value(serde_json::json!({ "goal": { "at": x(40.0) } }))
                    .unwrap(),
                class: 0,
                goal: Some(x(40.0)),
                pos: route.anchor,
                heading: 0.0,
                need: 0.0,
                depth: 0.0,
                spacing: [1.0, 1.0],
                width_m: 0.0,
                route: None,
                cohesive: true,
                members_at: Vec::new(),
            },
            goal: x(40.0),
            route,
            need: None,
            planned: false,
            refined: false,
        }
    }

    fn record(
        id: [f32; 3],
        span: [f32; 2],
        legs: [u32; 2],
        from_end: u32,
        phase: ChokepointPhase,
    ) -> RouteChokepoint {
        RouteChokepoint {
            id,
            entry: legs[0],
            exit: legs[1],
            from_end,
            width: 4.0,
            phase,
            enter_at: x(span[0]),
            leave_at: x(span[1]),
            granted: phase != ChokepointPhase::Ahead,
            ..RouteChokepoint::default()
        }
    }

    /// Unit 1 is inside the first span and holds it; the second span, 4 m on, joined its chain
    /// after the grant and is not granted yet.
    fn joined_after_the_grant() -> Pending {
        pending(
            1,
            &[0.0, 10.0, 20.0, 40.0],
            6.0,
            vec![
                record(FIRST, [2.0, 8.0], [0, 1], 0, ChokepointPhase::Inside),
                record(SECOND, [12.0, 18.0], [1, 2], 0, ChokepointPhase::Ahead),
            ],
        )
    }

    #[test]
    fn a_suffix_joined_after_the_grant_is_denied_against_opposite_traffic() {
        // Unit 2 walks the second span the other way (its waypoints run `-x`, so `from_end` 1).
        let mut opposite = pending(2, &[30.0, 0.0], 16.0, Vec::new());
        opposite.route.chokepoints = vec![RouteChokepoint {
            enter_at: x(18.0),
            leave_at: x(12.0),
            ..record(SECOND, [18.0, 12.0], [0, 1], 1, ChokepointPhase::Inside)
        }];
        let mut units = [joined_after_the_grant(), opposite];
        let holds = chokepoint_locks(&mut units, 100);
        assert_eq!(holds[0], Some(0.0), "{:?}", units[0].route);
        assert_eq!(units[0].route.status, GroupRouteStatus::Queued);
        assert!(!units[0].route.chokepoints[1].granted);
        assert_eq!(holds[1], None, "the occupant walks on");
        assert_eq!(units[1].route.status, GroupRouteStatus::Following);
    }

    #[test]
    fn a_suffix_joined_after_the_grant_is_granted_with_no_opposite_traffic() {
        let mut units = [joined_after_the_grant()];
        let holds = chokepoint_locks(&mut units, 100);
        assert_eq!(holds[0], None);
        assert_eq!(units[0].route.status, GroupRouteStatus::Following);
        assert!(
            units[0].route.chokepoints.iter().all(|r| r.granted),
            "{:?}",
            units[0].route.chokepoints
        );
    }

    #[test]
    fn a_reversal_inside_a_span_keeps_its_queue_place_but_starts_afresh() {
        let id = [10.5, 0.0, 20.5];
        let old = RouteChokepoint {
            id,
            queued_since: Some(7),
            from_end: 0,
            phase: ChokepointPhase::Inside,
            left_m: 1.5,
            granted: true,
            ..RouteChokepoint::default()
        };
        let mut route = NavGroupRoute {
            chokepoints: vec![old],
            ..NavGroupRoute::default()
        };
        let reversed = RouteChokepoint {
            id,
            entry: 1,
            exit: 3,
            from_end: 1,
            ..RouteChokepoint::default()
        };
        let window = WindowOut {
            status: PathStatus::Complete,
            start: route.anchor,
            waypoints: vec![[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [3.0, 0.0, 0.0]],
            blockers: Vec::new(),
            final_window: true,
            consumed: 0,
            chokepoints: vec![reversed],
            searches: 1,
        };
        apply_window(&mut route, window, false);
        let [left, c] = route.chokepoints.as_slice() else {
            panic!("two records: {:?}", route.chokepoints);
        };
        assert_eq!(c.queued_since, Some(7), "the queue place is kept");
        assert_eq!(c.from_end, 1);
        assert_eq!(c.phase, ChokepointPhase::Ahead);
        assert_eq!(c.left_m, 0.0);
        assert!(!c.granted, "the other direction's grant is not inherited");
        // The span the unit turned round in stays occupied until it walks `keep` past it.
        assert_eq!(left.from_end, 0);
        assert_eq!(left.phase, ChokepointPhase::Leaving);
        assert_eq!((left.entry, left.exit), (0, 0));
        assert_eq!(left.left_m, 1.5);
        assert!(left.granted);
        assert!(held(&route, left, false));

        // The lock pass counts it as held: a unit queued behind it, crossing from the old end's
        // opposite side, is denied however old its request.
        let mut turned = pending(1, &[0.0], 0.0, Vec::new());
        turned.route = route;
        let crossing = pending(
            2,
            &[0.0, 10.0, 40.0],
            0.0,
            vec![RouteChokepoint {
                queued_since: Some(0),
                ..record(id, [1.0, 5.0], [0, 1], 1, ChokepointPhase::Ahead)
            }],
        );
        let mut units = [turned, crossing];
        let holds = chokepoint_locks(&mut units, 100);
        assert_eq!(holds[1], Some(0.0), "{:?}", units[1].route);
        assert_eq!(units[1].route.status, GroupRouteStatus::Queued);
        assert!(!units[1].route.chokepoints[0].granted);
    }
}
