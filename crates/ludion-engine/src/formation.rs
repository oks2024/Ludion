//! Unit formations: [`formation_step`] places every `GroupMember` of a [`Formation`] unit in a slot
//! and writes where that slot stands in the world (`Plan/formations-and-group-movement.md`).
//!
//! **What it does.** Each tick, per unit (a `Group` entity carrying a [`Formation`]): the slot frame
//! follows the unit entity's motion (its world translation is the anchor and `Formation.facing_deg`
//! the facing; with a [`NavGroupRoute`] on the unit, the route's anchor and heading instead; the
//! entity's rotation is ignored), members who left open gaps, and the slots are solved again
//! on first sight, a layout, width or spacing change, or an about-face; a width override (a
//! [`NavGroupRoute`]'s `narrow_files`) lays any layout out as a block of that many files, and its
//! release reforms the unit's own layout. Otherwise joiners take an expired gap, a vacant slot or a
//! new slot behind the rear; the gap cascade steps one rank per tick; and the frame turns toward
//! the facing at `turn.rate_deg_s`, in place or wheeling about the inside flank; a unit with a route
//! turns about its front-centre while moving, and once it has marched past its first step an
//! offset between the two closes as the anchor walks, never leaving more slots without room, spans
//! included. Once arrived (and holding no span), the route anchor stays on its goal: a frame
//! standing on it turns about it, and an about-face stands the front-centre on it, where there is
//! room (every slot reached by walking the nav grid from the anchor, to a node with no `Stop` or
//! `Block` mark); an offset frame or a turn with no room at a heading it will take turns per
//! `turn.mode`. An about-face before it has marched places frame and anchor on the route, where
//! there is room. An arrived turn's room is decided once for the turn and kept as derived state,
//! never hashed or snapshotted. The result is [`FormationSlot`] on each member (`at`, the slot's
//! world point) and [`FormationState`] on the unit, from which [`formation_slot_world`] and
//! [`formation_gaps`] read.
//!
//! **Scheduling.** A game registers the components with [`register`] and schedules `nav_update` →
//! `formation_step` → `nav_steer` → its mover. It reads `&Formation`, `&GroupMember`, `&Transform`
//! and `&NavAgent`, and writes `&mut FormationState` and `&mut FormationSlot` — the set a game
//! declares for the query-drift gate. A `Formation` with the system never run reports `L1773`.
//!
//! **Determinism.** Units are solved in parallel chunks over [`ludion_core::par`], each a pure
//! function of the start-of-tick state, and written back in ascending entity order, so the result is
//! the same at any thread count and after a restore. Time is gameplay time: gaps are stamped with the
//! gameplay frame, held for `round(fill.hold_s / dt)` ticks, and the frame turns by `rate · game_dt`,
//! so a held clock freezes both. The slot table is rebuilt each tick from [`FormationState`] alone.

use std::collections::BTreeMap;

use ludion_ai::{Group, GroupMember, GroupRoster};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::{cos, sin, sqrt};
use ludion_core::par;
use ludion_ecs::{Registry, SystemCtx, World};
use ludion_nav::{NavGrid, NodeMark, floor_node, line_node_from};
use ludion_slots::{AssignScratch, SlotState, SlotTable};

use crate::components::{
    ChokepointPhase, Formation, FormationBlock, FormationLayout, FormationSlot,
    FormationSlotRecord, FormationState, GroupRouteStatus, NavAgent, NavGroup, NavGroupRoute,
    SlotStatus, TurnMode, register_formation_components,
};
use crate::diagnostics::{offender_key, report};
use crate::hierarchy::world_transform;
use crate::nav::Nav;
use crate::nav_group::{StartLeg, start_leg};

/// Units per `par_map_chunks` chunk: a unit is up to 256 members, so one is already a fair job.
const FORMATION_CHUNK: usize = 1;

/// A heading within this many degrees of the facing snaps to it.
const SNAP_DEG: f32 = 1e-4;

/// A frame whose front-centre is this near its route anchor stands on it.
const ON_ANCHOR: f32 = 0.01;

/// The metres a marching frame's offset from its route anchor closes per metre the anchor walks.
const CLOSE_SHARE: f32 = 0.5;

const DEG_TO_RAD: f32 = core::f32::consts::PI / 180.0;

/// Registers `Group`, `GroupMember` and `GroupRoster` if absent, then `Formation`,
/// `FormationSlot`, `FormationState`, `NavGroup` and `NavGroupRoute`. Fits
/// [`EngineBuilder::components`]; a second call errs `L0005` (the name is taken).
///
/// ```
/// let mut registry = ludion_ecs::Registry::new();
/// ludion_engine::formation::register(&mut registry).unwrap();
/// assert!(registry.get("Formation").is_some() && registry.get("Group").is_some());
/// ```
///
/// [`EngineBuilder::components`]: crate::EngineBuilder::components
pub fn register(registry: &mut Registry) -> Result<(), Diagnostic> {
    if registry.get("Group").is_none() {
        registry.register::<Group>("Group")?;
        registry.register::<GroupMember>("GroupMember")?;
        registry.register::<GroupRoster>("GroupRoster")?;
    }
    register_formation_components(registry)
}

/// Whether `formation_step` has run in this world. Observation only: a resource, so never hashed
/// or snapshotted; [`report_unrun_formation`] reads it.
#[derive(Default, Clone, Copy)]
pub(crate) struct FormationStepRan;

/// The arrived turns found to have room, by unit: a resource, so never hashed or snapshotted. A hit
/// equals a recompute, because a later tick of a turn tests a subset of the samples the first did.
#[derive(Default)]
pub(crate) struct TurnRoomCache(BTreeMap<EntityId, TurnRoom>);

/// One turn with room on its anchor: what that depends on, and the headings it holds from.
#[derive(Clone)]
struct TurnRoom {
    key: TurnKey,
    headings: Vec<f32>,
}

/// Every input of [`room_to_turn`] but the heading, compared bit for bit.
#[derive(Clone, PartialEq, Eq)]
struct TurnKey {
    anchor: [u32; 3],
    facing: u32,
    step: u32,
    offsets: Vec<[u32; 2]>,
    /// The grid's generation and stamp, which every rebuild and blocker change moves.
    grid: (u64, u64),
}

/// Reports a [`Formation`] in a world whose schedule never ran `formation_step`, once (`L1773`).
/// `game_systems` gates it as for `melee_step`. **Known limit:** a wrapper that calls
/// `formation_step` only behind its own guard warns until its first call.
pub(crate) fn report_unrun_formation(world: &mut World, game_systems: bool) {
    if !game_systems
        || world.resource::<FormationStepRan>().is_some()
        || world.component_count::<Formation>() == 0
        || crate::diagnostics::is_latched(world, code::FORMATION_STEP_NOT_RUN, "formation_step")
    {
        return;
    }
    let Some(id) = world.query_ids::<(&Formation,)>().next().map(|(id, _)| id) else {
        return;
    };
    let named = crate::scene_physics::entity_label(world, id);
    report(
        world,
        code::FORMATION_STEP_NOT_RUN,
        "formation_step",
        format!(
            "{named} has a `Formation`, but no `formation_step` system ever ran, so no member gets \
             a slot: register `.system(\"formation_step\", formation_step)` after `nav_update` and \
             before `nav_steer`"
        ),
    );
}

/// `EntityId` → the `u64` member id `ludion-slots` takes; ascending ids stay ascending.
fn member_key(id: EntityId) -> u64 {
    (u64::from(id.index()) << 32) | u64::from(id.generation())
}

fn member_id(key: u64) -> EntityId {
    EntityId::new((key >> 32) as u32, key as u32)
}

/// What a unit's [`NavGroupRoute`] asks of its slot frame.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RouteFrame {
    /// No route: the frame follows the unit entity.
    None,
    /// Following, not yet marched past its first step and on no span: an about-face puts the frame
    /// on the route and the anchor under it, where there is room.
    Starting,
    /// The route anchor leads the frame's front-centre.
    Moving,
    /// The anchor stands on its goal. A frame on it turns about it, and an about-face re-solves onto
    /// it from anywhere, each where there is room. Else the frame turns per `turn.mode`, and an
    /// about-face stays centred where the block stood.
    Arrived,
    /// Arrived holding a span: the frame turns but the anchor stays, so it keeps its place in the
    /// chokepoint and the frame stays offset from it.
    Holding,
}

/// One unit's tick, gathered by the serial pre-pass.
struct Job {
    unit: EntityId,
    formation: Formation,
    state: FormationState,
    anchor: [f32; 3],
    route: RouteFrame,
    /// Set only while `route` is `Starting`.
    leg: Option<StartLeg>,
    /// The route's narrowing override in files (`NavGroupRoute::narrow_files`); `None` without a
    /// route, which keeps `FormationState::width` as it is.
    narrow: Option<Option<u32>>,
    /// The facing the slot frame turns toward.
    facing: f32,
    /// `(member, world position)`, ascending member.
    members: Vec<(EntityId, [f32; 3])>,
    now: u64,
    hold: u64,
    turn_step: f32,
}

/// One unit's result from the parallel region.
struct UnitOutcome {
    state: FormationState,
    /// `(member, slot, world point, status)`, ascending member.
    slots: Vec<(EntityId, Option<u32>, [f32; 3], SlotStatus)>,
    unassigned: usize,
    /// Set while the unit turns on its anchor: the entry [`TurnRoomCache`] keeps for next tick.
    turn_room: Option<TurnRoom>,
}

/// Places every member of every [`Formation`] unit and writes [`FormationSlot`] and
/// [`FormationState`], in ascending entity order (the module docs have the rest).
///
/// # Example
/// ```
/// use ludion_engine::{Engine, NavConfig, formation, formation_step, nav_steer, nav_update};
///
/// let engine = Engine::builder()
///     .components(formation::register)
///     .nav(NavConfig::default())
///     .system("nav_update", nav_update)
///     .system("formation_step", formation_step)
///     .system("nav_steer", nav_steer)
///     .build()
///     .unwrap();
/// # let _ = engine;
/// ```
pub fn formation_step(world: &mut World, ctx: &SystemCtx) {
    if world.resource::<FormationStepRan>().is_none() {
        world.insert_resource(FormationStepRan);
    }
    let stale: Vec<EntityId> = world
        .query_ids::<(&mut FormationState,)>()
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        if !world.has::<Formation>(id) {
            let _ = world.remove::<FormationState>(id);
        }
    }

    let jobs = plan_jobs(world, ctx);
    let grid = world.resource::<Nav>().and_then(|n| n.grid());
    let cache = world.resource::<TurnRoomCache>();
    let mut outcomes: Vec<UnitOutcome> = par::par_map_chunks(&jobs, FORMATION_CHUNK, |_, chunk| {
        let mut scratch = AssignScratch::default();
        chunk
            .iter()
            .map(|job| {
                let cached = cache.and_then(|c| c.0.get(&job.unit));
                step_unit(job, grid, cached, &mut scratch)
            })
            .collect::<Vec<_>>()
    })
    .into_iter()
    .flatten()
    .collect();
    // Only this tick's entries, so a unit that stopped turning or is gone drops out.
    let turn_rooms = jobs
        .iter()
        .zip(&mut outcomes)
        .filter_map(|(job, outcome)| Some((job.unit, outcome.turn_room.take()?)))
        .collect();
    world.insert_resource(TurnRoomCache(turn_rooms));

    let mut written: Vec<EntityId> = Vec::new();
    let mut unassigned: Vec<(EntityId, usize, usize)> = Vec::new();
    for (job, outcome) in jobs.iter().zip(outcomes) {
        if outcome.unassigned > 0 {
            unassigned.push((job.unit, outcome.unassigned, outcome.state.slots.len()));
        }
        let _ = world.insert(job.unit, outcome.state);
        for (member, slot, at, status) in outcome.slots {
            match world.get_mut::<FormationSlot>(member) {
                Ok(Some(out)) => {
                    out.slot = slot;
                    out.at = at;
                    // `nav_steer` owns `rejoining` and `stranded`, and leaves them itself; a
                    // slotless member is `unassigned` whatever it was doing.
                    if slot.is_none()
                        || !matches!(out.status, SlotStatus::Rejoining | SlotStatus::Stranded)
                    {
                        out.status = status;
                    }
                    if slot.is_none() {
                        out.rejoin.clear();
                        out.rejoin_index = 0;
                        out.rejoin_goal = None;
                    }
                }
                _ => {
                    let _ = world.insert(
                        member,
                        FormationSlot {
                            slot,
                            at,
                            status,
                            ..FormationSlot::default()
                        },
                    );
                }
            }
            written.push(member);
        }
    }
    written.sort_unstable();
    let orphans: Vec<EntityId> = world
        .query_ids::<(&FormationSlot,)>()
        .map(|(id, _)| id)
        .filter(|id| written.binary_search(id).is_err())
        .collect();
    for id in orphans {
        let _ = world.remove::<FormationSlot>(id);
    }
    for (unit, count, slots) in unassigned {
        let key = format!("{}:{count}", offender_key(world, unit));
        let named = crate::scene_physics::entity_label(world, unit);
        report(
            world,
            code::FORMATION_UNASSIGNED,
            key,
            format!(
                "{named} has {count} members past its {slots} slots; they stand where they are \
                 (status `unassigned`): give the unit fewer members, more custom offsets, or split it"
            ),
        );
    }
}

/// The serial pre-pass: one [`Job`] per unit with a `Group` and a world pose, ascending entity.
fn plan_jobs(world: &mut World, ctx: &SystemCtx) -> Vec<Job> {
    let mut units: Vec<(EntityId, Formation)> = world
        .query_ids::<(&Formation,)>()
        .map(|(id, (formation,))| (id, formation.clone()))
        .collect();
    units.sort_unstable_by_key(|(id, _)| *id);
    let mut members: Vec<(EntityId, EntityId)> = world
        .query_ids::<(&GroupMember,)>()
        .filter_map(|(id, (member,))| member.group.map(|unit| (unit, id)))
        .collect();
    members.sort_unstable();

    let now = ctx.game_frame.as_u64();
    let hold_s_to_ticks = |hold_s: f32| {
        if ctx.dt > 0.0 {
            (hold_s / ctx.dt).round() as u64
        } else {
            0
        }
    };
    let mut setup: Vec<(EntityId, String)> = Vec::new();
    let mut jobs = Vec::with_capacity(units.len());
    for (unit, formation) in units {
        let start = members.partition_point(|&(u, _)| u < unit);
        let end = members.partition_point(|&(u, _)| u <= unit);
        if !world.has::<Group>(unit) {
            setup.push((
                unit,
                "has a `Formation` but no `Group`, so it has no members and is skipped: add \
                 `Group` to the unit entity"
                    .to_string(),
            ));
            continue;
        }
        let Some(pose) = world_transform(world, unit) else {
            continue;
        };
        let mut placed = Vec::with_capacity(end - start);
        for &(_, member) in &members[start..end] {
            let Some(at) = world_transform(world, member) else {
                continue;
            };
            if !world.has::<NavAgent>(member) {
                setup.push((
                    member,
                    "is a formation member with no `NavAgent`: it gets a slot, but nothing \
                     steers it there; add a `NavAgent`"
                        .to_string(),
                ));
            }
            placed.push((member, at.trs.translation));
        }
        let state = world
            .get::<FormationState>(unit)
            .ok()
            .flatten()
            .cloned()
            .unwrap_or_default();
        let route = world.get::<NavGroupRoute>(unit).ok().flatten();
        let (anchor, facing) = route.map_or((pose.trs.translation, formation.facing_deg), |r| {
            (r.anchor, r.heading_deg)
        });
        let narrow = route.map(|r| r.narrow_files);
        let leg = route
            .filter(|r| route_frame(r, formation.spacing) == RouteFrame::Starting)
            .and_then(|r| {
                let group = world.get::<NavGroup>(unit).ok().flatten();
                start_leg(r, group.map_or(0.0, |g| g.queue_setback))
            });
        let route = route.map_or(RouteFrame::None, |r| route_frame(r, formation.spacing));
        jobs.push(Job {
            unit,
            facing,
            hold: hold_s_to_ticks(formation.fill.hold_s),
            turn_step: formation.turn.rate_deg_s * ctx.game_dt,
            formation,
            state,
            anchor,
            route,
            leg,
            narrow,
            members: placed,
            now,
        });
    }
    for (id, message) in setup {
        let key = offender_key(world, id);
        let named = crate::scene_physics::entity_label(world, id);
        report(
            world,
            code::FORMATION_SETUP_INVALID,
            key,
            format!("{named} {message}"),
        );
    }
    jobs
}

/// `formation_step` and `nav_group_step` both classify the same stored route, so they agree.
pub(crate) fn route_frame(r: &NavGroupRoute, spacing: [f32; 2]) -> RouteFrame {
    if r.status == GroupRouteStatus::Arrived {
        let holds = r
            .chokepoints
            .iter()
            .any(|c| c.phase != ChokepointPhase::Ahead || c.granted);
        return if holds {
            RouteFrame::Holding
        } else {
            RouteFrame::Arrived
        };
    }
    // The first leg may already have put one point in the trail, with the anchor a step past it.
    let at_start = match r.trail.as_slice() {
        [] => true,
        [from] => {
            let (dx, dz) = (r.anchor[0] - from[0], r.anchor[2] - from[2]);
            dx * dx + dz * dz <= spacing[0] * spacing[0] + spacing[1] * spacing[1]
        }
        _ => false,
    };
    // On a span the anchor stays put: moving it would move the unit's place in the chokepoint.
    if r.status == GroupRouteStatus::Following && at_start && !on_span(r) {
        RouteFrame::Starting
    } else {
        RouteFrame::Moving
    }
}

fn on_span(r: &NavGroupRoute) -> bool {
    r.chokepoints
        .iter()
        .any(|c| c.phase != ChokepointPhase::Ahead)
}

/// `deg` wrapped to `(−180, 180]`.
fn wrap(deg: f32) -> f32 {
    let w = deg.rem_euclid(360.0);
    if w > 180.0 { w - 360.0 } else { w }
}

/// `heading` turned one tick toward `facing`, `step` degrees at most.
fn next_heading(heading: f32, facing: f32, step: f32) -> f32 {
    let next = heading + wrap(facing - heading).clamp(-step, step);
    if wrap(facing - next).abs() <= SNAP_DEG {
        facing
    } else {
        next
    }
}

/// Unit frame `(x, z)` turned by heading `deg` into world `(x, z)`.
fn rotate(deg: f32, p: [f32; 2]) -> [f32; 2] {
    let (s, c) = (sin(deg * DEG_TO_RAD), cos(deg * DEG_TO_RAD));
    [p[0] * c + p[1] * s, -p[0] * s + p[1] * c]
}

/// A slot frame: its world front-centre and heading.
#[derive(Clone, Copy)]
struct Frame {
    origin: [f32; 3],
    heading: f32,
}

impl Frame {
    fn to_world(self, local: [f32; 2]) -> [f32; 3] {
        let w = rotate(self.heading, local);
        [self.origin[0] + w[0], self.origin[1], self.origin[2] + w[1]]
    }

    fn to_local(self, world: [f32; 3]) -> [f32; 2] {
        rotate(
            -self.heading,
            [world[0] - self.origin[0], world[2] - self.origin[2]],
        )
    }

    /// Moves the origin so the local point `p` stays at world `at` under the current heading.
    fn pin(&mut self, p: [f32; 2], at: [f32; 3]) {
        let w = rotate(self.heading, p);
        self.origin = [at[0] - w[0], self.origin[1], at[2] - w[1]];
    }

    /// Turns by `delta` degrees about the pivot `mode` names.
    fn turn(&mut self, delta: f32, mode: TurnMode, offsets: &[[f32; 2]]) {
        let pivot = match mode {
            TurnMode::InPlace => centroid(offsets),
            TurnMode::Wheel => wheel_pivot(offsets, delta),
        };
        let at = self.to_world(pivot);
        self.heading += delta;
        self.pin(pivot, at);
    }

    /// This frame turned to `heading` about the world point `at`.
    fn turned_to(mut self, heading: f32, at: [f32; 3]) -> Frame {
        let p = self.to_local(at);
        self.heading = heading;
        self.pin(p, at);
        self
    }
}

/// The test of whether a slot at a world point has room: a walk of the grid's links from the
/// anchor's node reaches the point's column, at a node with no `Stop` or `Block` mark, so a ledge, a
/// wall and ground not connected to the unit's own are no room, and a grade of any length is. The
/// walk never enters a `Stop` region from outside, so ground behind a closed door is no room either;
/// it does cross `Block` nodes on the way. The point's height is ignored. No room anywhere if the
/// anchor stands on no node.
fn room_from(grid: &NavGrid, anchor: [f32; 3]) -> impl Fn([f32; 3]) -> bool {
    let from = floor_node(grid, anchor).or_else(|| grid.node_at(anchor));
    move |p| {
        from.and_then(|from| line_node_from(grid, from, anchor, p))
            .is_some_and(|n| matches!(grid.mark(n), NodeMark::None | NodeMark::Cost(_)))
    }
}

/// Whether every slot of `offsets` under `frame` has room. `true` without a grid.
fn has_room(grid: Option<&NavGrid>, anchor: [f32; 3], frame: Frame, offsets: &[[f32; 2]]) -> bool {
    grid.is_none_or(|grid| {
        let room = room_from(grid, anchor);
        offsets.iter().all(|&o| room(frame.to_world(o)))
    })
}

/// How many slots of `offsets` under `frame` have no room.
fn blocked(grid: Option<&NavGrid>, anchor: [f32; 3], frame: Frame, offsets: &[[f32; 2]]) -> usize {
    grid.map_or(0, |grid| {
        let room = room_from(grid, anchor);
        offsets
            .iter()
            .filter(|&&o| !room(frame.to_world(o)))
            .count()
    })
}

/// The headings from `heading` to `facing`, `step` degrees a tick, of a block turning about `at`, if
/// it has room all the way; `None` if not. It tests each heading the block will take, and between two
/// of them enough more that no slot moves over one cell of arc from one test to the next. The
/// samples depend only on the arguments and a sample's own heading, so a later tick of the same turn
/// tests a bitwise subset of them: only a change of the grid or of the slots can refuse it midway.
fn room_to_turn(
    grid: &NavGrid,
    at: [f32; 3],
    heading: f32,
    offsets: &[[f32; 2]],
    facing: f32,
    step: f32,
) -> Option<Vec<f32>> {
    let squared = |o: [f32; 2]| o[0] * o[0] + o[1] * o[1];
    // The farthest slots sweep the longest arcs, so a turn with no room fails soonest on them.
    let mut far_first = offsets.to_vec();
    far_first.sort_by(|&a, &b| squared(b).total_cmp(&squared(a)));
    // The frame stands within `ON_ANCHOR` of `at`.
    let reach = sqrt(far_first.first().map_or(0.0, |&o| squared(o))) + ON_ANCHOR;
    let cell = grid.params().cell_size;
    let has_room_at = room_from(grid, at);
    let room = |heading: f32| {
        let frame = Frame {
            origin: at,
            heading,
        };
        far_first.iter().all(|&o| has_room_at(frame.to_world(o)))
    };
    let mut headings = vec![heading];
    let mut heading = heading;
    loop {
        let delta = wrap(facing - heading).clamp(-step, step);
        let parts = (delta.abs() * reach * DEG_TO_RAD / cell).ceil() as u32;
        if !(1..parts).all(|k| room(heading + delta * (k as f32 / parts as f32))) {
            return None;
        }
        let next = next_heading(heading, facing, step);
        if !room(next) {
            return None;
        }
        headings.push(next);
        // A step too small to change the heading never turns the frame further either.
        if next == facing || next == heading {
            return Some(headings);
        }
        heading = next;
    }
}

/// [`room_to_turn`] for the job's unit at `heading`, taken from `cached` when it covers this tick.
fn cached_room_to_turn(
    job: &Job,
    grid: &NavGrid,
    cached: Option<&TurnRoom>,
    heading: f32,
    offsets: &[[f32; 2]],
) -> Option<TurnRoom> {
    let key = TurnKey {
        anchor: job.anchor.map(f32::to_bits),
        facing: job.facing.to_bits(),
        step: job.turn_step.to_bits(),
        offsets: offsets.iter().map(|o| o.map(f32::to_bits)).collect(),
        grid: (grid.generation(), grid.stamp()),
    };
    let covers =
        |c: &&TurnRoom| c.key == key && c.headings.iter().any(|h| h.to_bits() == heading.to_bits());
    if let Some(hit) = cached.filter(covers) {
        return Some(hit.clone());
    }
    let headings = room_to_turn(
        grid,
        job.anchor,
        heading,
        offsets,
        job.facing,
        job.turn_step,
    )?;
    Some(TurnRoom { key, headings })
}

fn centroid(offsets: &[[f32; 2]]) -> [f32; 2] {
    if offsets.is_empty() {
        return [0.0, 0.0];
    }
    let n = offsets.len() as f32;
    let sum = offsets
        .iter()
        .fold([0.0f32, 0.0], |s, o| [s[0] + o[0], s[1] + o[1]]);
    [sum[0] / n, sum[1] / n]
}

/// The table [`FormationState`] stored, `None` on first sight or a record it cannot rebuild.
fn restore(state: &FormationState) -> Option<SlotTable> {
    let layout = state.layout.as_ref()?.to_slots();
    let offsets = state.slots.iter().map(|r| r.offset).collect();
    let states = state
        .slots
        .iter()
        .map(|r| match (r.member, r.gap_opened) {
            (Some(m), _) => SlotState::Held(member_key(m)),
            (None, Some(opened)) => SlotState::Gap { opened },
            (None, None) => SlotState::Vacant,
        })
        .collect();
    SlotTable::from_parts(&layout, state.spacing, offsets, states).ok()
}

/// The front-rank slot the frame wheels about: rightmost when turning right (`δ > 0`), else leftmost.
fn wheel_pivot(offsets: &[[f32; 2]], delta: f32) -> [f32; 2] {
    let cm = |v: f32| (v * 100.0).round() as i64;
    let Some(front) = offsets.iter().map(|o| cm(o[1])).max() else {
        return [0.0, 0.0];
    };
    let mut best: Option<[f32; 2]> = None;
    for o in offsets.iter().filter(|o| cm(o[1]) == front) {
        let better = best.is_none_or(|b| {
            if delta > 0.0 {
                o[0] > b[0]
            } else {
                o[0] < b[0]
            }
        });
        if better {
            best = Some(*o);
        }
    }
    best.unwrap_or([0.0, 0.0])
}

/// `carried` brought toward its route anchor, which walked from `was`, unless that would leave more
/// slots without room.
fn close_offset(
    job: &Job,
    grid: Option<&NavGrid>,
    carried: Frame,
    was: [f32; 3],
    offsets: &[[f32; 2]],
) -> Frame {
    let planar = |a: [f32; 3], b: [f32; 3]| {
        let (dx, dz) = (a[0] - b[0], a[2] - b[2]);
        sqrt(dx * dx + dz * dz)
    };
    // It closes only while the anchor walks, so the block never jumps, nor does a standing anchor
    // pull it back into what it stood clear of.
    let reach = CLOSE_SHARE * planar(job.anchor, was);
    if reach <= 0.0 {
        return carried;
    }
    let left = planar(job.anchor, carried.origin);
    // A sub-centimetre snap cannot clip a wall, and spares every marching unit the room test.
    if left < ON_ANCHOR {
        return Frame {
            origin: job.anchor,
            ..carried
        };
    }
    let origin = if left <= reach {
        job.anchor
    } else {
        let share = reach / left;
        core::array::from_fn(|i| carried.origin[i] + share * (job.anchor[i] - carried.origin[i]))
    };
    let closed = Frame { origin, ..carried };
    // A count, not all or nothing: a frame already clipping a wall still closes. A closed frame with
    // room for every slot needs no count.
    if has_room(grid, job.anchor, closed, offsets)
        || blocked(grid, job.anchor, closed, offsets) <= blocked(grid, job.anchor, carried, offsets)
    {
        closed
    } else {
        carried
    }
}

/// One unit's tick: a pure function of the job and the grid; `cached` only saves work.
fn step_unit(
    job: &Job,
    grid: Option<&NavGrid>,
    cached: Option<&TurnRoom>,
    scratch: &mut AssignScratch,
) -> UnitOutcome {
    let f = &job.formation;
    let mut state = job.state.clone();
    let mut table = restore(&state);
    let first = table.is_none();
    let mut frame = if first {
        Frame {
            origin: job.anchor,
            heading: job.facing,
        }
    } else {
        let mut origin = state.origin;
        for (o, (a, b)) in origin.iter_mut().zip(job.anchor.iter().zip(state.anchor)) {
            *o += a - b;
        }
        let carried = Frame {
            origin,
            heading: state.heading_deg,
        };
        match &table {
            // Not while `Starting`: its placement stops short of a held span's setback, which
            // closing could walk the frame past.
            Some(table) if job.route == RouteFrame::Moving => {
                close_offset(job, grid, carried, state.anchor, table.offsets())
            }
            _ => carried,
        }
    };
    state.anchor = job.anchor;
    if let Some(narrow) = job.narrow {
        state.width = narrow;
    }

    let effective = match state.width {
        Some(files) => FormationLayout::Block(FormationBlock { files }),
        None => f.layout.clone(),
    };
    let keys: Vec<u64> = job.members.iter().map(|&(m, _)| member_key(m)).collect();
    if let Some(table) = table.as_mut() {
        let departed: Vec<u64> = table
            .states()
            .iter()
            .filter_map(|s| match *s {
                SlotState::Held(m) if keys.binary_search(&m).is_err() => Some(m),
                _ => None,
            })
            .collect();
        for m in departed {
            table.remove(m, job.now);
        }
    }

    let about_face = !first && wrap(job.facing - frame.heading).abs() > f.turn.about_face_deg;
    let trigger = first
        || state.layout.as_ref() != Some(&effective)
        || state.spacing != f.spacing
        || about_face;
    let layout = effective.to_slots();
    // An unbuildable layout or spacing (one `L1770` refuses when authored) places nobody.
    let Some(mut table) =
        table.or_else(|| SlotTable::from_parts(&layout, f.spacing, Vec::new(), Vec::new()).ok())
    else {
        return unplaced(job, state, frame);
    };
    let mut unassigned: Vec<u64> = Vec::new();
    // Whether an about-face put the frame on the route, to take the anchor with it.
    let mut on_route = false;
    if trigger {
        let old = frame;
        let gaps: Vec<(u64, [f32; 3])> = table
            .gaps()
            .map(|(slot, opened)| (opened, old.to_world(table.offsets()[slot as usize])))
            .collect();
        if first {
            frame.heading = job.facing;
        } else if about_face {
            frame.heading = job.facing;
            let count = (job.members.len() + gaps.len()).min(ludion_slots::MAX_SLOTS);
            let fresh = (!table.offsets().is_empty())
                .then(|| SlotTable::build(&layout, f.spacing, count).ok())
                .flatten();
            let onto = Frame {
                origin: job.anchor,
                ..frame
            };
            // An arrived unit's re-solve stands its front-centre on the anchor, its goal. With no
            // room there the re-solved block stands where the old one stood.
            if job.route == RouteFrame::Arrived
                && has_room(
                    grid,
                    job.anchor,
                    onto,
                    fresh.as_ref().map_or(&[], SlotTable::offsets),
                )
            {
                frame = onto;
            } else if let Some(fresh) = fresh {
                let held = old.to_world(centroid(table.offsets()));
                frame.pin(centroid(fresh.offsets()), held);
            }
            // The pinned point may lie in a wall or on a span, so the frame stands on the route
            // instead. A stretch too short for it keeps the pin: the re-solved block must stand
            // where the old one stood.
            if job.route == RouteFrame::Starting
                && let Some(at) = job
                    .leg
                    .and_then(|leg| leg.nearest(job.anchor, frame.origin))
            {
                frame.origin = at;
                on_route = true;
            }
        }
        let phantoms: Vec<(u64, [f32; 2])> = gaps
            .iter()
            .map(|&(opened, at)| (opened, frame.to_local(at)))
            .collect();
        let locals: Vec<(u64, [f32; 2])> = job
            .members
            .iter()
            .zip(&keys)
            .map(|(&(_, at), &key)| (key, frame.to_local(at)))
            .collect();
        match table.reassign(&layout, f.spacing, &locals, &phantoms, scratch) {
            Ok(placement) => unassigned = placement.unassigned,
            Err(_) => return unplaced(job, state, frame),
        }
        state.layout = Some(effective);
        state.spacing = f.spacing;
    } else {
        for (&(_, at), &key) in job.members.iter().zip(&keys) {
            if table.slot_of(key).is_none()
                && table
                    .join(key, frame.to_local(at), job.now, job.hold, f.fill.paused)
                    .is_none()
            {
                unassigned.push(key);
            }
        }
    }
    table.fill_step(job.now, job.hold, f.fill.paused);

    let mut turn_room = None;
    if !about_face && !first {
        let delta = wrap(job.facing - frame.heading).clamp(-job.turn_step, job.turn_step);
        if delta != 0.0 {
            match job.route {
                // A moving route frame turns about its front-centre, which stays on the anchor.
                RouteFrame::Starting | RouteFrame::Moving => frame.heading += delta,
                // An arrived one standing on its anchor turns about it, so the anchor stays under
                // the front-centre, if its slots have room all the way. An offset frame or a turn
                // with no room uses the pivot of `turn.mode`, which is not tested for room.
                // The whole way is tested first, because a turn mixing the pivots ends flush against
                // the walkable edge.
                RouteFrame::Arrived => {
                    let (dx, dz) = (
                        frame.origin[0] - job.anchor[0],
                        frame.origin[2] - job.anchor[2],
                    );
                    let pivots = dx * dx + dz * dz < ON_ANCHOR * ON_ANCHOR
                        && grid.is_none_or(|grid| {
                            turn_room = cached_room_to_turn(
                                job,
                                grid,
                                cached,
                                frame.heading,
                                table.offsets(),
                            );
                            turn_room.is_some()
                        });
                    if pivots {
                        let next = next_heading(frame.heading, job.facing, job.turn_step);
                        frame = frame.turned_to(next, job.anchor);
                    } else {
                        frame.turn(delta, f.turn.mode, table.offsets());
                    }
                }
                RouteFrame::None | RouteFrame::Holding => {
                    frame.turn(delta, f.turn.mode, table.offsets());
                }
            }
        }
        if wrap(job.facing - frame.heading).abs() <= SNAP_DEG {
            frame.heading = job.facing;
        }
    }
    state.origin = frame.origin;
    state.heading_deg = frame.heading;
    // A starting about-face takes the anchor onto the route with the frame. `nav_group_step` copies
    // `state.anchor` to the route next tick, so the frame must not shift by that move.
    if on_route {
        state.anchor = frame.origin;
    }

    let mut held: Vec<(u64, u32)> = Vec::with_capacity(job.members.len());
    state.slots = table
        .offsets()
        .iter()
        .zip(table.states())
        .enumerate()
        .map(|(slot, (&offset, &s))| {
            let mut record = FormationSlotRecord {
                offset,
                ..FormationSlotRecord::default()
            };
            match s {
                SlotState::Held(m) => {
                    held.push((m, slot as u32));
                    record.member = Some(member_id(m));
                }
                SlotState::Gap { opened } => record.gap_opened = Some(opened),
                SlotState::Vacant => {}
            }
            record
        })
        .collect();
    held.sort_unstable();

    let near = 0.5 * f.spacing[0].min(f.spacing[1]);
    let slots = job
        .members
        .iter()
        .zip(&keys)
        .map(|(&(member, pos), key)| {
            let slot = held
                .binary_search_by_key(key, |&(m, _)| m)
                .ok()
                .map(|i| held[i].1);
            let Some(s) = slot else {
                return (member, None, pos, SlotStatus::Unassigned);
            };
            let at = frame.to_world(table.offsets()[s as usize]);
            let (dx, dz) = (pos[0] - at[0], pos[2] - at[2]);
            let status = if dx * dx + dz * dz > near * near {
                SlotStatus::Closing
            } else {
                SlotStatus::InSlot
            };
            (member, slot, at, status)
        })
        .collect();
    UnitOutcome {
        state,
        slots,
        unassigned: unassigned.len(),
        turn_room,
    }
}

/// A unit whose layout cannot be built: no slots, every member unassigned where it stands, and the
/// next tick solves from first sight.
fn unplaced(job: &Job, mut state: FormationState, frame: Frame) -> UnitOutcome {
    state.layout = None;
    state.slots.clear();
    state.origin = frame.origin;
    state.heading_deg = frame.heading;
    let slots = job
        .members
        .iter()
        .map(|&(m, pos)| (m, None, pos, SlotStatus::Unassigned))
        .collect();
    UnitOutcome {
        state,
        slots,
        unassigned: 0,
        turn_room: None,
    }
}

/// The world point of slot `slot` of `unit`'s formation, from its [`FormationState`]; `None` before
/// `formation_step` has placed the unit or past its last slot.
///
/// ```
/// use ludion_ecs::World;
/// use ludion_engine::components::{FormationSlotRecord, FormationState};
/// use ludion_engine::formation_slot_world;
///
/// let mut world = World::new();
/// let unit = world.spawn();
/// let state = FormationState {
///     heading_deg: 90.0,
///     origin: [10.0, 0.0, 0.0],
///     slots: vec![FormationSlotRecord { offset: [0.0, 1.0], ..Default::default() }],
///     ..Default::default()
/// };
/// world.insert(unit, state).unwrap();
/// // One metre forward of a frame facing +x.
/// let at = formation_slot_world(&world, unit, 0).unwrap();
/// assert!((at[0] - 11.0).abs() < 1e-6 && at[2].abs() < 1e-6);
/// assert_eq!(formation_slot_world(&world, unit, 1), None);
/// ```
pub fn formation_slot_world(world: &World, unit: EntityId, slot: u32) -> Option<[f32; 3]> {
    let state = world.get::<FormationState>(unit).ok().flatten()?;
    let record = state.slots.get(slot as usize)?;
    Some(frame_of(state).to_world(record.offset))
}

/// Every open gap of `unit`'s formation as `(world point, opening tick)`, ascending slot, from its
/// [`FormationState`]; empty before `formation_step` has placed the unit.
///
/// ```
/// use ludion_ecs::World;
/// use ludion_engine::components::{FormationSlotRecord, FormationState};
/// use ludion_engine::formation_gaps;
///
/// let mut world = World::new();
/// let unit = world.spawn();
/// let gap = FormationSlotRecord { offset: [1.0, 0.0], gap_opened: Some(42), ..Default::default() };
/// let state = FormationState { slots: vec![FormationSlotRecord::default(), gap], ..Default::default() };
/// world.insert(unit, state).unwrap();
/// assert_eq!(formation_gaps(&world, unit), vec![([1.0, 0.0, 0.0], 42)]);
/// ```
pub fn formation_gaps(world: &World, unit: EntityId) -> Vec<([f32; 3], u64)> {
    let Some(state) = world.get::<FormationState>(unit).ok().flatten() else {
        return Vec::new();
    };
    let frame = frame_of(state);
    state
        .slots
        .iter()
        .filter_map(|r| {
            r.gap_opened
                .map(|opened| (frame.to_world(r.offset), opened))
        })
        .collect()
}

fn frame_of(state: &FormationState) -> Frame {
    Frame {
        origin: state.origin,
        heading: state.heading_deg,
    }
}

#[cfg(test)]
mod tests {
    use ludion_ai::{Group, GroupMember};

    use super::*;
    use crate::{Engine, NavConfig, Transform, nav_group_step, nav_update};

    /// An engine on a 64 m floor with one 3-file unit ordered 4 m north, to face east there.
    fn ordered_unit() -> (Engine, EntityId) {
        let mut engine = Engine::builder()
            .components(register)
            .nav(NavConfig::default())
            .system("nav_update", nav_update)
            .system("nav_group_step", nav_group_step)
            .system("formation_step", formation_step)
            .build()
            .expect("boots");
        engine
            .load_inline_scene(
                "\
format: 1
physics:
  space: free
entities:
  - name: floor
    components:
      Transform:
        translation:
          - 32
          - -0.5
          - 32
      Collider:
        shape:
          box:
            half_extents:
              - 32
              - 0.5
              - 32
        body: static
",
            )
            .expect("loads");
        let world = engine.world_mut();
        let unit = world.spawn();
        let at = |translation| Transform {
            translation,
            ..Transform::default()
        };
        world.insert(unit, at([32.0, 0.0, 32.0])).unwrap();
        world.insert(unit, Group::default()).unwrap();
        let formation: Formation =
            serde_json::from_value(serde_json::json!({ "layout": { "block": { "files": 3 } } }))
                .unwrap();
        world.insert(unit, formation).unwrap();
        let group: NavGroup = serde_json::from_value(serde_json::json!({
            "goal": { "at": [32.0, 0.0, 36.0] },
            "speed": 3.0,
            "cohesion": 0.0,
            "facing_deg": 90.0,
        }))
        .unwrap();
        world.insert(unit, group).unwrap();
        for i in 0..9 {
            let member = world.spawn();
            world
                .insert(
                    member,
                    at([31.0 + (i % 3) as f32, 0.0, 30.0 - (i / 3) as f32]),
                )
                .unwrap();
            world
                .insert(
                    member,
                    GroupMember {
                        group: Some(unit),
                        role: 0,
                    },
                )
                .unwrap();
        }
        (engine, unit)
    }

    fn cached(engine: &Engine) -> usize {
        engine
            .world()
            .resource::<TurnRoomCache>()
            .map_or(0, |c| c.0.len())
    }

    fn tick_until_turning(engine: &mut Engine) {
        for _ in 0..600 {
            engine.advance_live();
            if cached(engine) > 0 {
                break;
            }
        }
        assert_eq!(cached(engine), 1);
    }

    #[test]
    fn a_turns_cache_entry_goes_when_the_turn_ends_or_the_unit_does() {
        let (mut engine, unit) = ordered_unit();
        tick_until_turning(&mut engine);
        for _ in 0..600 {
            engine.advance_live();
        }
        let state = engine.world().get::<FormationState>(unit).unwrap().unwrap();
        assert_eq!(state.heading_deg, 90.0);
        assert_eq!(cached(&engine), 0);

        let (mut engine, unit) = ordered_unit();
        tick_until_turning(&mut engine);
        engine.world_mut().despawn(unit).unwrap();
        engine.advance_live();
        assert_eq!(cached(&engine), 0);
    }
}
