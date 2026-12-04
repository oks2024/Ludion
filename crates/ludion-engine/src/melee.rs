//! Melee hit shapes: [`melee_step`] sweeps a [`MeleeSwing`]'s weapon shape through the swing's
//! rotation and reports each struck entity once per swing (`Plan/melee-hit-shapes.md`).
//!
//! **Lifecycle.** Inserting a [`MeleeSwing`] starts a swing; changing its `swing` id restarts it
//! (the struck list is forgotten); removing it stops it, and `melee_step` removes the
//! [`MeleeSwingState`] with it. `melee_step` sets the swing's `started` flag on its first tick: a
//! fresh swing (`started: false`) always starts over, even when it replaces a running one under the
//! same id, while a clone of the running swing (`started: true`) continues it. Swing time is
//! anchored at the insertion tick `N`: that tick sweeps no swing time, only an overlap test at
//! pose(0) (when the clock advances), which strikes what the shape starts inside; each later tick
//! sweeps on from there. A swing therefore covers gameplay instants `[N, N + ticks]`, aligned with
//! a clip started on the same tick. After the pose's `ticks` the swing is
//! [`finished`](MeleeSwingState::finished) and sweeps nothing more; a game removes it or bumps the id.
//!
//! **Scheduling.** `melee_step` is a `pub fn` a game registers in its own schedule: after the system
//! that starts swings, before the one that reads [`MeleeSwingState::new_hits`]. It reads
//! `&MeleeSwing` and `&Transform` and writes `&mut MeleeSwing` (its `started` flag) and
//! `&mut MeleeSwingState` — the set a game declares for the query-drift gate. A socket swing on a
//! character also reads `&Animation`, `&AnimationLayers` and `&BlendClock` on its skin; a game with
//! socket swings declares those too, and registers `blend_clocks` **before** `melee_step`: a socket
//! reads a blend's phase as standing at this tick's instant. Attackers sweep in parallel chunks
//! (`World::par_join_fold`), their results merged in ascending entity order, and each tick's new
//! hits come in `(fraction, entity)` order, so the result is the same on any thread count and
//! after a restore. Each attacker-tick builds its shape and walks the BVH once.
//!
//! **Physics.** The sweep reads the [`PhysicsWorld`] as of the last completed step (physics runs
//! after the game's systems), as projectiles do: a world with no [`PhysicsWorld`] yet (the first
//! tick, before physics has stepped) is an empty world, so the swing advances and strikes nothing.
//! The attacker's own colliders and those of every entity under it (`Parent`, at any depth) are
//! never struck; `include` and `ignore` filter by layer; sensor colliders are struck only when
//! `sensors` is set. An unknown layer or a shape physics refuses reports `L4394` once per start of a swing and
//! that swing strikes nothing.
//!
//! **Gameplay clock.** Swing time advances by `game_dt / dt` ticks: a held clock freezes the swing
//! (no sweep; the attacker frame still follows the entity), a time scale advances it fractionally.
//!
//! **Socket source.** A [`MeleePose::Socket`] swing's frame is a skin joint's clip pose, read in the
//! sim by [`crate::parent_joint::pose_chain`] (scalar `f64`, no `hold`, `SkinBone` followers
//! ignored). Its rig (joint lookup and chain) is resolved once per attacker per tick, and the tick's
//! [`PoseSource`] samples it with no lookup or allocation: `rel ∘ joint ∘ (offset, rotation)`,
//! `rel` the skin's world pose in the attacker frame at this tick (the attacker's scale alone when
//! the skin is the attacker), so the skin is taken as rigid on the attacker within a tick. Swing
//! time `s` maps to the exact gameplay instant `game_instant − round((s0 + advance − s) · 65536)`
//! Q16 ticks, so every sub-step samples the clip at its own instant rather than lerping end poses;
//! a blend's phase extrapolates back from this tick's `BlendClock` value.
//! A dead or untransformed skin, one with no skinned mesh, a voxel assembly or an unknown joint
//! reports `L4394` once per start of a swing (found when the rig resolves) and the swing strikes
//! nothing. Retiming a clip a socket follows moves the hits and so the `WorldHash`.
//!
//! **Step rule.** A tick sweeps the pose from last tick's (attacker frame and swing time) to this
//! tick's; on the insertion tick both ends are the current frame at swing time 0. The world pose
//! `W(u)`, `u ∈ [0, 1]`, lerps the attacker translation, slerps its rotation (a constant turn rate)
//! and evaluates the swing pose at the lerped swing time. Physics casts only straight segments, so
//! the tick is cut into `N` sub-steps: sub-step `k` casts the shape at `W(k/N)`'s rotation along the
//! straight chord to `W((k+1)/N)`'s translation. With
//! `thickness` the shape's smallest half-size (sphere and capsule `radius`, box smallest half-extent,
//! cylinder `min(radius, half_height)`), `bound_r` its bounding radius, `reach = |pivot| + |offset| +
//! bound_r`, `φ = 2·acos(|q0·q1|)` the attacker's own turn and
//! `B = reach·(|θ1 − θ0| + φ)` a bound on how far any point of the shape travels,
//! `N = clamp(ceil(B / (thickness / 2)), 1, MELEE_MAX_SUBSTEPS)`. The swept volume then deviates from
//! the true rotating sweep by at most `B / N` — half the shape's thickness unless `N` is capped,
//! which reports `L4395` once per start of a swing. A socket's `B` has no closed form: it is
//! estimated from the world pose at eight equal intervals of `u`, `Σ|Δcentre| + bound_r · Σ φ(Δrot)`,
//! and a clip that curves sharply between probes can exceed the half-thickness bound. A
//! sub-step whose chord is shorter than `1e-6` (a pure spin about the shape's centre) is an overlap
//! test at `W(k/N)` instead. A hit's `fraction` is `(k + distance / |chord|) / N`; an overlap hit
//! has distance 0, its point the shape's centre and a zero normal.

use std::cell::RefCell;

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::math::{
    Trs, acos, euler_xyz_degrees_to_quat, quat_mul, quat_rotate, sin, sin_cos, sqrt,
};
use ludion_core::time::{GameTime, Q16_PER_TICK, TickRate};
use ludion_ecs::{ChildMap, SystemCtx, World};
use ludion_physics::{PhysicsError, PhysicsWorld, QueryFilter, ShapeQueries};
use ludion_spatial::Shape;

pub use ludion_components::melee::{
    MeleeArc, MeleeHit, MeleePose, MeleeSocket, MeleeSwing, MeleeSwingState,
};

use crate::diagnostics::report;
use crate::extract::LayerPose;
use crate::hierarchy::world_transform;
use crate::parent_joint::{SocketMiss, SocketRig, pose_chain, socket_rig};
use crate::sequences::bound::rebased_instant;

/// The most sub-steps one tick's sweep is cut into (see the module's step rule).
pub const MELEE_MAX_SUBSTEPS: u32 = 64;

/// A chord shorter than this is a spin in place: an overlap test, not a cast.
const MIN_CHORD: f32 = 1e-6;

const DEG_TO_RAD: f32 = core::f32::consts::PI / 180.0;

/// The probes the socket step rule samples one tick's world pose at, as intervals of `u`.
const SOCKET_PROBES: u32 = 8;

/// Where a swing's pose frame comes from this tick, resolved once per attacker per tick.
pub enum PoseSource<'a> {
    /// A hand-authored arc.
    Arc(&'a MeleeArc),
    /// A skin joint's clip pose, sampled in the sim.
    Socket(SocketSampler<'a>),
}

/// A socket swing's joint read for one tick: the skin, its resolved rig, `rel` (the skin's world
/// pose in the attacker frame at this tick), and the anchor mapping swing time to the gameplay
/// instant.
pub struct SocketSampler<'a> {
    world: &'a World,
    skin: EntityId,
    rig: &'a SocketRig,
    /// Scratch for the skin's layer poses, reused by every sample.
    layers: RefCell<Vec<LayerPose<'a>>>,
    rel: Trs,
    /// `ctx.game_instant` in Q16 ticks: the instant at swing time `end`.
    instant_q16: u64,
    /// The rebased instant the skin's `BlendClock` phases stand at: this tick's.
    clock_at: GameTime,
    /// The swing time this tick ends at before the end-of-swing clamp: `s0 + advance`, or `s0` on
    /// the insertion tick.
    end: f32,
    rate: TickRate,
}

impl SocketSampler<'_> {
    /// The gameplay instant at swing time `s`: `game_instant − round((end − s) · 65536)` in Q16.
    fn instant(&self, s: f32) -> GameTime {
        let back = (f64::from(self.end - s) * Q16_PER_TICK as f64)
            .round()
            .max(0.0);
        GameTime::from_q16(self.instant_q16.saturating_sub(back as u64), self.rate)
    }

    /// `rel ∘ joint ∘ (offset, rotation)`.
    fn local_pose(&self, swing: &MeleeSwing, s: f32) -> ([f32; 3], [f32; 4]) {
        let joint = pose_chain(
            self.world,
            self.skin,
            self.rig,
            self.instant(s),
            self.clock_at,
            &mut self.layers.borrow_mut(),
        );
        let shape = Trs {
            translation: swing.offset,
            rotation: euler_xyz_degrees_to_quat(swing.rotation),
            scale: [1.0; 3],
        };
        let posed = self.rel.mul_trs(&joint.mul_trs(&shape));
        (posed.translation, normalize(posed.rotation))
    }
}

/// The shape's centre and orientation in the attacker's local space at swing time `s` ticks.
///
/// The [`PoseSource`] match is the pose-source seam: every variant returns the same pair, and the
/// sweep never knows which one produced it.
pub fn local_pose(swing: &MeleeSwing, source: &PoseSource<'_>, s: f32) -> ([f32; 3], [f32; 4]) {
    match source {
        PoseSource::Arc(arc) => arc_local_pose(swing, arc, s),
        PoseSource::Socket(sampler) => sampler.local_pose(swing, s),
    }
}

/// [`local_pose`] for a hand-authored arc: the angle runs linearly from `from_deg` to `to_deg` over
/// `ticks`, turning the shape's `offset` and `rotation` about `axis` through `pivot`. A zero or
/// non-finite axis turns nothing.
pub fn arc_local_pose(swing: &MeleeSwing, arc: &MeleeArc, s: f32) -> ([f32; 3], [f32; 4]) {
    let turn = axis_angle(arc.axis, arc_angle(arc, s));
    let offset = quat_rotate(turn, swing.offset);
    let position = [
        arc.pivot[0] + offset[0],
        arc.pivot[1] + offset[1],
        arc.pivot[2] + offset[2],
    ];
    let rotation = normalize(quat_mul(turn, euler_xyz_degrees_to_quat(swing.rotation)));
    (position, rotation)
}

/// The arc's angle in radians at swing time `s` ticks, clamped to the arc's ends.
fn arc_angle(arc: &MeleeArc, s: f32) -> f32 {
    let ticks = arc.ticks.max(1) as f32;
    let t = (s / ticks).clamp(0.0, 1.0);
    (arc.from_deg + (arc.to_deg - arc.from_deg) * t) * DEG_TO_RAD
}

fn axis_angle(axis: [f32; 3], angle: f32) -> [f32; 4] {
    let len = sqrt(dot3(axis, axis));
    if !(len > 0.0 && len.is_finite()) {
        return IDENTITY;
    }
    let (sin, cos) = sin_cos(angle * 0.5);
    let k = sin / len;
    [axis[0] * k, axis[1] * k, axis[2] * k, cos]
}

const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn dot4(a: [f32; 4], b: [f32; 4]) -> f32 {
    (a[0] * b[0] + a[1] * b[1]) + (a[2] * b[2] + a[3] * b[3])
}

fn normalize(q: [f32; 4]) -> [f32; 4] {
    let len = sqrt(dot4(q, q));
    if !(len > 0.0 && len.is_finite()) {
        return IDENTITY;
    }
    [q[0] / len, q[1] / len, q[2] / len, q[3] / len]
}

/// `q1` flipped onto `q0`'s hemisphere, so the lerp between them takes the short way.
fn sign_aligned(q0: [f32; 4], q1: [f32; 4]) -> [f32; 4] {
    if dot4(q0, q1) < 0.0 {
        [-q1[0], -q1[1], -q1[2], -q1[3]]
    } else {
        q1
    }
}

/// The attacker's turn from `q0` to `q1` in radians, `2·acos(d)`. Near `d = 1`, where f32 `acos`
/// loses precision, the chord bound `2·|q0 − q1| ≤ 2Ω` takes over.
fn attacker_turn(q0: [f32; 4], q1: [f32; 4]) -> f32 {
    let q1 = sign_aligned(q0, q1);
    let d = dot4(q0, q1).clamp(-1.0, 1.0);
    let dq = [q0[0] - q1[0], q0[1] - q1[1], q0[2] - q1[2], q0[3] - q1[3]];
    (2.0 * acos(d)).max(2.0 * sqrt(dot4(dq, dq)))
}

/// Constant-rate rotation from `q0` to `q1` the short way, so the turn per sub-step is exactly
/// `φ / N`; nearly parallel quaternions nlerp.
fn slerp(q0: [f32; 4], q1: [f32; 4], u: f32) -> [f32; 4] {
    let q1 = sign_aligned(q0, q1);
    let omega = acos(dot4(q0, q1).clamp(-1.0, 1.0));
    let sin_omega = sin(omega);
    let (w0, w1) = if sin_omega < 1e-6 {
        (1.0 - u, u)
    } else {
        (
            sin((1.0 - u) * omega) / sin_omega,
            sin(u * omega) / sin_omega,
        )
    };
    normalize([
        q0[0] * w0 + q1[0] * w1,
        q0[1] * w0 + q1[1] * w1,
        q0[2] * w0 + q1[2] * w1,
        q0[3] * w0 + q1[3] * w1,
    ])
}

fn lerp3(a: [f32; 3], b: [f32; 3], u: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * u,
        a[1] + (b[1] - a[1]) * u,
        a[2] + (b[2] - a[2]) * u,
    ]
}

/// The attacker's world frame: translation and unit rotation `[x, y, z, w]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeleeFrame {
    /// World translation.
    pub translation: [f32; 3],
    /// World rotation, a unit quaternion.
    pub rotation: [f32; 4],
}

/// One tick's sweep: the attacker frame and swing time at its start and end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeleeSweep {
    /// The attacker frame at the tick's start.
    pub frame0: MeleeFrame,
    /// The attacker frame at the tick's end.
    pub frame1: MeleeFrame,
    /// Swing time in ticks at the tick's start.
    pub s0: f32,
    /// Swing time in ticks at the tick's end.
    pub s1: f32,
}

impl MeleeSweep {
    /// The shape's world pose at sweep parameter `u ∈ [0, 1]`.
    pub fn world_pose(&self, swing: &MeleeSwing, source: &PoseSource<'_>, u: f32) -> MeleeFrame {
        let frame_rotation = slerp(self.frame0.rotation, self.frame1.rotation, u);
        let frame_translation = lerp3(self.frame0.translation, self.frame1.translation, u);
        let (local_position, local_rotation) =
            local_pose(swing, source, self.s0 + (self.s1 - self.s0) * u);
        let offset = quat_rotate(frame_rotation, local_position);
        MeleeFrame {
            translation: [
                frame_translation[0] + offset[0],
                frame_translation[1] + offset[1],
                frame_translation[2] + offset[2],
            ],
            rotation: normalize(quat_mul(frame_rotation, local_rotation)),
        }
    }

    /// The number of sub-steps this tick is cut into (the module's step rule), and whether
    /// `MELEE_MAX_SUBSTEPS` capped it.
    pub fn substeps(&self, swing: &MeleeSwing, source: &PoseSource<'_>) -> (u32, bool) {
        steps_for(swing, self.bound(swing, source))
    }

    /// `B`, a bound in metres on how far any point of the shape travels this tick (the module's
    /// step rule) — for a socket, an estimate from probes; `0` for an unsweepable shape.
    pub fn bound(&self, swing: &MeleeSwing, source: &PoseSource<'_>) -> f32 {
        self.probed_bound(swing, source).0
    }

    /// [`bound`](MeleeSweep::bound), with the socket probe poses it was estimated from (none for
    /// an arc or an unsweepable shape).
    fn probed_bound(&self, swing: &MeleeSwing, source: &PoseSource<'_>) -> (f32, Vec<MeleeFrame>) {
        let Some((_, bound_r)) = shape_sizes(&swing.shape) else {
            return (0.0, Vec::new());
        };
        let arc = match source {
            PoseSource::Arc(arc) => arc,
            PoseSource::Socket(_) => {
                let probes: Vec<MeleeFrame> = (0..=SOCKET_PROBES)
                    .map(|k| self.world_pose(swing, source, k as f32 / SOCKET_PROBES as f32))
                    .collect();
                let mut travel = 0.0;
                let mut turn = 0.0;
                for pair in probes.windows(2) {
                    let (previous, next) = (pair[0], pair[1]);
                    let step = [
                        next.translation[0] - previous.translation[0],
                        next.translation[1] - previous.translation[1],
                        next.translation[2] - previous.translation[2],
                    ];
                    travel += sqrt(dot3(step, step));
                    turn += attacker_turn(previous.rotation, next.rotation);
                }
                return (travel + bound_r * turn, probes);
            }
        };
        let (pivot, swing_turn) = (
            arc.pivot,
            (arc_angle(arc, self.s1) - arc_angle(arc, self.s0)).abs(),
        );
        let reach = sqrt(dot3(pivot, pivot)) + sqrt(dot3(swing.offset, swing.offset)) + bound_r;
        let bound =
            reach * (swing_turn + attacker_turn(self.frame0.rotation, self.frame1.rotation));
        (bound, Vec::new())
    }

    /// This tick's plan: the step rule's count and bound, and the world pose at every sub-step
    /// boundary. A socket's probe at `j / 8` is reused for sub-step boundary `k / N` whenever the
    /// two are the same rational, so the same `f32` `u` and the same pose bits.
    fn plan(&self, swing: &MeleeSwing, source: &PoseSource<'_>) -> TickPlan {
        let (bound, probes) = self.probed_bound(swing, source);
        let (steps, capped) = steps_for(swing, bound);
        let poses = (0..=steps)
            .map(|k| {
                let probe = (k * SOCKET_PROBES)
                    .is_multiple_of(steps)
                    .then(|| probes.get((k * SOCKET_PROBES / steps) as usize))
                    .flatten();
                match probe {
                    Some(&pose) => pose,
                    None => self.world_pose(swing, source, k as f32 / steps as f32),
                }
            })
            .collect();
        TickPlan {
            steps,
            capped,
            bound,
            poses,
        }
    }
}

/// One attacker-tick's sweep, planned once: `poses[k]` is the world pose at `u = k / steps`.
struct TickPlan {
    steps: u32,
    capped: bool,
    bound: f32,
    poses: Vec<MeleeFrame>,
}

/// The step rule's sub-step count for a travel bound `bound`, and whether `MELEE_MAX_SUBSTEPS`
/// capped it; one step for an unsweepable shape.
fn steps_for(swing: &MeleeSwing, bound: f32) -> (u32, bool) {
    let Some((thickness, _)) = shape_sizes(&swing.shape) else {
        return (1, false);
    };
    let steps = (bound / (0.5 * thickness)).ceil();
    if steps.is_nan() {
        return (MELEE_MAX_SUBSTEPS, true);
    }
    // Saturating float-to-int cast: an infinite step count caps at the maximum.
    let steps = (steps as u32).max(1);
    (steps.min(MELEE_MAX_SUBSTEPS), steps > MELEE_MAX_SUBSTEPS)
}

/// `(thickness, bounding radius)` of a sweepable shape; `None` for any other.
fn shape_sizes(shape: &Shape) -> Option<(f32, f32)> {
    match *shape {
        Shape::Sphere { radius } => Some((radius, radius)),
        Shape::Capsule {
            half_height,
            radius,
        } => Some((radius, radius + half_height)),
        Shape::Box { half_extents: h } => Some((h[0].min(h[1]).min(h[2]), sqrt(dot3(h, h)))),
        Shape::Cylinder {
            half_height,
            radius,
        } => Some((
            radius.min(half_height),
            sqrt(radius * radius + half_height * half_height),
        )),
        _ => None,
    }
}

/// Sweeps one tick: every hit across the sub-steps, each entity once at its first contact, sorted
/// `(fraction, entity)`.
///
/// # Errors
/// A [`PhysicsError`] from the cast: an unknown layer or a shape physics cannot build.
pub fn sweep_tick(
    physics: &PhysicsWorld,
    swing: &MeleeSwing,
    source: &PoseSource<'_>,
    sweep: &MeleeSweep,
    filter: &QueryFilter,
) -> Result<Vec<MeleeHit>, PhysicsError> {
    sweep_with_plan(physics, swing, &sweep.plan(swing, source), filter)
}

/// [`sweep_tick`] over a planned tick: one shape build, one filter resolution and one BVH walk
/// over the box every sub-step's query lies in.
fn sweep_with_plan(
    physics: &PhysicsWorld,
    swing: &MeleeSwing,
    plan: &TickPlan,
    filter: &QueryFilter,
) -> Result<Vec<MeleeHit>, PhysicsError> {
    let (min, max) = plan_bounds(swing, plan);
    let queries = physics.shape_queries(&swing.shape, filter, min, max)?;
    sweep_planned(&queries, plan)
}

/// The box around every sub-step's shape: each pose's centre `± (bound_r · 1.001 + 1e-3)`. A
/// query that still leaves it walks the BVH, so the box sets speed, never results.
fn plan_bounds(swing: &MeleeSwing, plan: &TickPlan) -> ([f32; 3], [f32; 3]) {
    let reach = shape_sizes(&swing.shape).map_or(0.0, |(_, bound_r)| bound_r * 1.001 + 1e-3);
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for pose in &plan.poses {
        for i in 0..3 {
            min[i] = min[i].min(pose.translation[i] - reach);
            max[i] = max[i].max(pose.translation[i] + reach);
        }
    }
    (min, max)
}

/// Every hit across the plan's sub-steps, each entity once at its first contact, sorted
/// `(fraction, entity)`.
fn sweep_planned(
    queries: &ShapeQueries<'_>,
    plan: &TickPlan,
) -> Result<Vec<MeleeHit>, PhysicsError> {
    let steps = plan.steps;
    let mut hits: Vec<MeleeHit> = Vec::new();
    for k in 0..steps {
        let (start, end) = (plan.poses[k as usize], plan.poses[k as usize + 1]);
        let chord = [
            end.translation[0] - start.translation[0],
            end.translation[1] - start.translation[1],
            end.translation[2] - start.translation[2],
        ];
        let length = sqrt(dot3(chord, chord));
        let step_hits: Vec<MeleeHit> = if length < MIN_CHORD {
            queries
                .overlap(start.translation, start.rotation)?
                .into_iter()
                .map(|entity| MeleeHit {
                    entity: Some(entity),
                    fraction: k as f32 / steps as f32,
                    point: start.translation,
                    normal: [0.0; 3],
                })
                .collect()
        } else {
            queries
                .shape_cast(start.translation, start.rotation, chord, length)?
                .into_iter()
                .map(|hit| MeleeHit {
                    entity: Some(hit.entity),
                    fraction: ((k as f32 + hit.distance / length) / steps as f32).clamp(0.0, 1.0),
                    point: hit.point,
                    normal: hit.normal,
                })
                .collect()
        };
        for hit in step_hits {
            if !hits.iter().any(|seen| seen.entity == hit.entity) {
                hits.push(hit);
            }
        }
    }
    hits.sort_by(|a, b| {
        a.fraction
            .total_cmp(&b.fraction)
            .then_with(|| a.entity.cmp(&b.entity))
    });
    Ok(hits)
}

/// Whether `melee_step` has run in this world. Observation only: a resource, so never hashed or
/// snapshotted; [`report_unrun_melee`] reads it to tell a forgotten system from a held frame.
#[derive(Default, Clone, Copy)]
pub(crate) struct MeleeStepRan;

/// Reports a [`MeleeSwing`] in a world whose schedule never ran `melee_step`, once (`L1763`). A
/// bare host's empty schedule is not a game that forgot the system, so `game_systems` gates it.
/// Runs only after a tick. **Known limit:** a wrapper that calls `melee_step` only behind its own
/// guard warns until its first call.
pub(crate) fn report_unrun_melee(world: &mut World, game_systems: bool) {
    if !game_systems
        || world.resource::<MeleeStepRan>().is_some()
        || world.component_count::<MeleeSwing>() == 0
        || crate::diagnostics::is_latched(world, code::MELEE_STEP_NOT_RUN, "melee_step")
    {
        return;
    }
    let Some(id) = world.query_ids::<(&MeleeSwing,)>().next().map(|(id, _)| id) else {
        return;
    };
    let named = crate::scene_physics::entity_label(world, id);
    report(
        world,
        code::MELEE_STEP_NOT_RUN,
        "melee_step",
        format!(
            "{named} has a `MeleeSwing`, but no `melee_step` system ever ran, so it never sweeps \
             or hits: register `.system(\"melee_step\", melee_step)` after the system that starts \
             swings"
        ),
    );
}

/// The sub-steps the last [`melee_step`] swept, over every attacker. Observation only, for
/// benches: a resource, so never hashed or snapshotted.
#[doc(hidden)]
#[derive(Default, Clone, Copy, Debug)]
pub struct MeleeStepCounters {
    /// `Σ N` over the attackers whose sweep ran (the insertion tick's overlap counts as one); a
    /// faulted or idle attacker counts zero.
    pub substeps: u64,
}

/// Attackers per `par_join_fold` chunk: a tuning knob, not part of the determinism contract.
/// Outcomes merge in ascending entity order with no float reduction across attackers, so results
/// are the same at any thread count and chunk size.
const MELEE_PAR_CHUNK: usize = 8;

/// One attacker's tick as the serial pre-pass leaves it: its state already advanced to this
/// tick's end, and the sweep still to make, if any.
struct Job {
    attacker: EntityId,
    state: MeleeSwingState,
    sweep: Option<JobSweep>,
}

struct JobSweep {
    sweep: MeleeSweep,
    /// The attacker's world transform this tick.
    attacker_world: Trs,
    /// The swing time this tick ends at before the end-of-swing clamp.
    end: f32,
}

/// One sweeping attacker's result from the parallel region.
struct Outcome {
    attacker: EntityId,
    state: MeleeSwingState,
    fault: Option<(String, String)>,
    cap: Option<(String, String)>,
    substeps: u32,
}

/// Advances every [`MeleeSwing`] one tick and records its new hits on [`MeleeSwingState`], in
/// ascending entity order (the module docs have the rest).
pub fn melee_step(world: &mut World, ctx: &SystemCtx) {
    if world.resource::<MeleeStepRan>().is_none() {
        world.insert_resource(MeleeStepRan);
    }
    let stale: Vec<EntityId> = world
        .query_ids::<(&mut MeleeSwingState,)>()
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        if world.get::<MeleeSwing>(id).ok().flatten().is_none() {
            let _ = world.remove::<MeleeSwingState>(id);
        }
    }

    let (jobs, started) = plan_jobs(world, ctx);
    let read: &World = world;
    let children = jobs
        .iter()
        .any(|job| job.sweep.is_some())
        .then(|| ChildMap::build(read));
    let outcomes = read.par_join_fold::<(&MeleeSwing,), Vec<Outcome>, Vec<Outcome>>(
        MELEE_PAR_CHUNK,
        |rows| {
            rows.filter_map(|(attacker, (swing,))| {
                let index = jobs
                    .binary_search_by_key(&attacker, |job| job.attacker)
                    .ok()?;
                let job = &jobs[index];
                let swept = job.sweep.as_ref()?;
                Some(sweep_job(read, ctx, children.as_ref(), job, swept, swing))
            })
            .collect()
        },
        Vec::new(),
        |mut all, mut chunk| {
            all.append(&mut chunk);
            all
        },
    );

    let mut faults: Vec<(String, String)> = Vec::new();
    let mut capped: Vec<(String, String)> = Vec::new();
    let mut substeps: u64 = 0;
    let mut outcomes = outcomes.into_iter().peekable();
    for job in jobs {
        let state = match outcomes.next_if(|outcome| outcome.attacker == job.attacker) {
            Some(outcome) => {
                faults.extend(outcome.fault);
                capped.extend(outcome.cap);
                substeps += u64::from(outcome.substeps);
                outcome.state
            }
            None => job.state,
        };
        let _ = world.insert(job.attacker, state);
    }
    for attacker in started {
        if let Ok(Some(swing)) = world.get_mut::<MeleeSwing>(attacker) {
            swing.started = true;
        }
    }
    for (key, message) in faults {
        report(world, code::MELEE_SWEEP_FAILED, key, message);
    }
    for (key, message) in capped {
        report(world, code::MELEE_SUBSTEP_CAP, key, message);
    }
    world.insert_resource(MeleeStepCounters { substeps });
}

/// The serial pre-pass: every attacker's state advanced to this tick's end and its sweep, in
/// ascending entity order, and the attackers whose `started` flag to set.
fn plan_jobs(world: &mut World, ctx: &SystemCtx) -> (Vec<Job>, Vec<EntityId>) {
    let swings: Vec<(EntityId, MeleeSwing)> = world
        .query_ids::<(&MeleeSwing,)>()
        .map(|(id, (swing,))| (id, swing.clone()))
        .collect();
    let advance = if ctx.dt > 0.0 {
        ctx.game_dt / ctx.dt
    } else {
        0.0
    };

    let mut started: Vec<EntityId> = Vec::new();
    let mut jobs: Vec<Job> = Vec::with_capacity(swings.len());
    for (attacker, swing) in swings {
        let previous = world
            .get_mut::<MeleeSwingState>(attacker)
            .ok()
            .flatten()
            .map(|state| state.clone());
        let Some(pose) = world_transform(world, attacker) else {
            if let Some(mut state) = previous {
                state.new_hits = 0;
                jobs.push(Job {
                    attacker,
                    state,
                    sweep: None,
                });
            }
            continue;
        };
        let current = MeleeFrame {
            translation: pose.trs.translation,
            rotation: normalize(pose.trs.rotation),
        };
        let fresh =
            !matches!(&previous, Some(state) if swing.started && state.swing == swing.swing);
        let mut state = match previous {
            Some(state) if !fresh => state,
            _ => MeleeSwingState {
                swing: swing.swing,
                elapsed: 0.0,
                attacker_translation: current.translation,
                attacker_rotation: current.rotation,
                struck: Vec::new(),
                new_hits: 0,
                faulted: false,
                started_frame: ctx.frame.as_u64(),
            },
        };
        if !swing.started {
            started.push(attacker);
        }
        state.new_hits = 0;
        // The insertion tick sweeps nothing in swing time — at most the overlap at pose(0) — so a
        // swing covers instants `[N, N + ticks]`, aligned with a clip started on its tick.
        let s0 = state.elapsed;
        let (s1, end) = if fresh {
            (s0, s0)
        } else {
            (
                (s0 + advance).min(swing.duration_ticks() as f32).max(s0),
                s0 + advance,
            )
        };
        let sweep = ((s1 > s0 || (fresh && advance > 0.0)) && !state.faulted).then_some(JobSweep {
            sweep: MeleeSweep {
                frame0: MeleeFrame {
                    translation: state.attacker_translation,
                    rotation: state.attacker_rotation,
                },
                frame1: current,
                s0,
                s1,
            },
            attacker_world: pose.trs,
            end,
        });
        state.elapsed = s1;
        state.attacker_translation = current.translation;
        state.attacker_rotation = current.rotation;
        jobs.push(Job {
            attacker,
            state,
            sweep,
        });
    }
    (jobs, started)
}

/// One attacker's sweep, read-only against `world`: the rig, the pose source, the tick plan, the
/// cap message and the hits.
fn sweep_job(
    world: &World,
    ctx: &SystemCtx,
    children: Option<&ChildMap>,
    job: &Job,
    swept: &JobSweep,
    swing: &MeleeSwing,
) -> Outcome {
    let attacker = job.attacker;
    let mut outcome = Outcome {
        attacker,
        state: job.state.clone(),
        fault: None,
        cap: None,
        substeps: 0,
    };
    let state = &mut outcome.state;
    let rig = socket_rig_of(world, attacker, swing);
    let source = match rig.as_ref().map_err(SocketMiss::clone).and_then(|rig| {
        pose_source(
            world,
            ctx,
            attacker,
            &swept.attacker_world,
            swing,
            rig.as_ref(),
            swept.end,
        )
    }) {
        Ok(source) => source,
        Err(miss) => {
            state.faulted = true;
            outcome.fault = Some((
                format!("{attacker}/{}@{}/socket", swing.swing, state.started_frame),
                format!(
                    "MeleeSwing on {attacker} (swing {}) could not be swept: {}; it strikes \
                     nothing until its swing id changes ({})",
                    swing.swing,
                    miss.message(),
                    miss.help()
                ),
            ));
            return outcome;
        }
    };
    let plan = swept.sweep.plan(swing, &source);
    outcome.cap = cap_message(attacker, swing, &plan).map(|message| {
        (
            format!("{attacker}/{}@{}/cap", swing.swing, state.started_frame),
            message,
        )
    });
    let subtree = children.map_or_else(Vec::new, |children| children.descendants(attacker));
    match sweep_swing(world, attacker, &subtree, swing, &plan) {
        Ok(hits) => {
            let fresh: Vec<MeleeHit> = hits
                .into_iter()
                .filter(|hit| hit.entity.is_none_or(|e| !state.struck_entity(e)))
                .collect();
            state.new_hits = fresh.len() as u32;
            state.struck.extend(fresh);
            outcome.substeps = plan.steps;
        }
        Err(reason) => {
            state.faulted = true;
            outcome.fault = Some((
                format!("{attacker}/{}@{}", swing.swing, state.started_frame),
                format!(
                    "MeleeSwing on {attacker} (swing {}) could not be swept: {reason}; it \
                     strikes nothing until its swing id changes",
                    swing.swing
                ),
            ));
        }
    }
    outcome
}

/// `swing`'s socket rig for this tick, resolved once per attacker (see [`socket_rig`]); `None` for
/// an arc. Every [`SocketMiss`] but a skin with no `Transform` surfaces here, before the sweep.
fn socket_rig_of(
    world: &World,
    attacker: EntityId,
    swing: &MeleeSwing,
) -> Result<Option<SocketRig>, SocketMiss> {
    match &swing.pose {
        MeleePose::Arc(_) => Ok(None),
        MeleePose::Socket(socket) => {
            socket_rig(world, socket.skin.unwrap_or(attacker), &socket.joint).map(Some)
        }
    }
}

/// Resolves `swing`'s pose source for this tick over its resolved `rig` (a socket's); `end` is the
/// swing time this tick ends at before the end-of-swing clamp.
fn pose_source<'a>(
    world: &'a World,
    ctx: &SystemCtx,
    attacker: EntityId,
    attacker_world: &Trs,
    swing: &'a MeleeSwing,
    rig: Option<&'a SocketRig>,
    end: f32,
) -> Result<PoseSource<'a>, SocketMiss> {
    let (socket, rig) = match (&swing.pose, rig) {
        (MeleePose::Socket(socket), Some(rig)) => (socket, rig),
        (MeleePose::Arc(arc), _) => return Ok(PoseSource::Arc(arc)),
        (MeleePose::Socket(_), None) => return Err(SocketMiss::NotSkinned),
    };
    let skin = socket.skin.unwrap_or(attacker);
    let rel = if skin == attacker {
        Trs {
            scale: attacker_world.scale,
            ..Trs::IDENTITY
        }
    } else {
        let skin_world = world_transform(world, skin).ok_or(SocketMiss::NoSkin)?.trs;
        let frame = Trs {
            translation: attacker_world.translation,
            rotation: normalize(attacker_world.rotation),
            scale: [1.0; 3],
        };
        frame.localize(&skin_world)
    };
    Ok(PoseSource::Socket(SocketSampler {
        world,
        skin,
        rig,
        layers: RefCell::new(Vec::new()),
        rel,
        instant_q16: ctx.game_instant.as_q16(),
        clock_at: rebased_instant(world, skin, ctx.game_instant),
        end,
        rate: ctx.game_instant.rate(),
    }))
}

/// The `L4395` message when `MELEE_MAX_SUBSTEPS` caps this tick's sweep, or `None`.
fn cap_message(attacker: EntityId, swing: &MeleeSwing, plan: &TickPlan) -> Option<String> {
    if !plan.capped {
        return None;
    }
    let (thickness, _) = shape_sizes(&swing.shape)?;
    Some(format!(
        "MeleeSwing on {attacker} (swing {}) needs more than {MELEE_MAX_SUBSTEPS} sub-steps in one \
         tick: its sweep deviates up to {:.3} m from the true arc, more than half its thickness \
         ({:.3} m), so thin targets can be missed; spread it over more `ticks`, use a thicker \
         shape, or swing a smaller arc",
        swing.swing,
        plan.bound / plan.steps as f32,
        0.5 * thickness
    ))
}

/// One attacker's planned tick, or why it could not be swept.
fn sweep_swing(
    world: &World,
    attacker: EntityId,
    subtree: &[EntityId],
    swing: &MeleeSwing,
    plan: &TickPlan,
) -> Result<Vec<MeleeHit>, String> {
    if shape_sizes(&swing.shape).is_none() {
        return Err("its shape is not a sphere, box, capsule or cylinder".to_string());
    }
    let Some(physics) = world.resource::<PhysicsWorld>() else {
        return Ok(Vec::new());
    };
    let mut filter = QueryFilter::new()
        .exclude(attacker)
        .include_set(&swing.include)
        .ignore_set(&swing.ignore);
    for &entity in subtree {
        filter = filter.ignore_partner(entity);
    }
    if swing.sensors {
        filter = filter.include_sensors();
    }
    sweep_with_plan(physics, swing, plan, &filter).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn swing(from: f32, to: f32, ticks: u32) -> MeleeSwing {
        MeleeSwing {
            swing: 1,
            shape: Shape::Sphere { radius: 0.1 },
            offset: [0.0, 0.0, 1.0],
            rotation: [0.0, 0.0, 0.0],
            pose: MeleePose::Arc(MeleeArc {
                from_deg: from,
                to_deg: to,
                ticks,
                axis: [0.0, 1.0, 0.0],
                pivot: [0.0, 0.0, 0.0],
            }),
            include: Default::default(),
            ignore: Default::default(),
            sensors: false,
            started: false,
        }
    }

    fn arc(swing: &MeleeSwing) -> &MeleeArc {
        let MeleePose::Arc(arc) = &swing.pose else {
            unreachable!("an arc swing");
        };
        arc
    }

    fn src(swing: &MeleeSwing) -> PoseSource<'_> {
        PoseSource::Arc(arc(swing))
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < 1e-5)
    }

    const STILL: MeleeFrame = MeleeFrame {
        translation: [0.0; 3],
        rotation: IDENTITY,
    };

    #[test]
    fn the_arc_turns_the_offset_about_the_axis() {
        let swing = swing(0.0, 90.0, 2);
        let (start, _) = arc_local_pose(&swing, arc(&swing), 0.0);
        let (end, end_rotation) = arc_local_pose(&swing, arc(&swing), 2.0);
        assert!(near(start, [0.0, 0.0, 1.0]), "{start:?}");
        // +90° about +Y takes +Z to +X.
        assert!(near(end, [1.0, 0.0, 0.0]), "{end:?}");
        assert!((dot4(end_rotation, end_rotation) - 1.0).abs() < 1e-6);
        // Swing time past the end clamps.
        let (past, _) = arc_local_pose(&swing, arc(&swing), 5.0);
        assert_eq!(past, end);
    }

    #[test]
    fn the_pivot_moves_the_turn_centre_and_rotation_composes() {
        let mut swing = swing(0.0, 180.0, 1);
        let MeleePose::Arc(arc_mut) = &mut swing.pose else {
            unreachable!("an arc swing");
        };
        arc_mut.pivot = [0.0, 1.0, 0.0];
        swing.rotation = [90.0, 0.0, 0.0];
        let (end, rotation) = arc_local_pose(&swing, arc(&swing), 1.0);
        assert!(near(end, [0.0, 1.0, -1.0]), "{end:?}");
        let expected = quat_mul(
            axis_angle([0.0, 1.0, 0.0], core::f32::consts::PI),
            euler_xyz_degrees_to_quat([90.0, 0.0, 0.0]),
        );
        assert!((dot4(rotation, expected).abs() - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_zero_axis_turns_nothing() {
        let mut swing = swing(0.0, 90.0, 1);
        let MeleePose::Arc(arc_mut) = &mut swing.pose else {
            unreachable!("an arc swing");
        };
        arc_mut.axis = [0.0; 3];
        let (end, rotation) = arc_local_pose(&swing, arc(&swing), 1.0);
        assert_eq!(end, [0.0, 0.0, 1.0]);
        assert_eq!(rotation, IDENTITY);
    }

    #[test]
    fn the_world_pose_follows_the_attacker_frame() {
        let swing = swing(0.0, 0.0, 1);
        let quarter = axis_angle([0.0, 1.0, 0.0], core::f32::consts::FRAC_PI_2);
        let sweep = MeleeSweep {
            frame0: STILL,
            frame1: MeleeFrame {
                translation: [2.0, 0.0, 0.0],
                // The far hemisphere: nlerp must still take the short way.
                rotation: [-quarter[0], -quarter[1], -quarter[2], -quarter[3]],
            },
            s0: 0.0,
            s1: 1.0,
        };
        assert!(near(
            sweep.world_pose(&swing, &src(&swing), 0.0).translation,
            [0.0, 0.0, 1.0]
        ));
        assert!(near(
            sweep.world_pose(&swing, &src(&swing), 1.0).translation,
            [3.0, 0.0, 0.0]
        ));
        let half = sweep.world_pose(&swing, &src(&swing), 0.5).translation;
        let s = core::f32::consts::FRAC_1_SQRT_2;
        assert!(near(half, [1.0 + s, 0.0, s]), "{half:?}");
    }

    #[test]
    fn substeps_bound_the_deviation_by_half_the_thickness() {
        // reach 1.1, a 180° turn: B = 1.1·π, tol = 0.05 → ceil(69.1) caps at 64.
        let wide = swing(-90.0, 90.0, 1);
        let sweep = MeleeSweep {
            frame0: STILL,
            frame1: STILL,
            s0: 0.0,
            s1: 1.0,
        };
        assert_eq!(
            sweep.substeps(&wide, &src(&wide)),
            (MELEE_MAX_SUBSTEPS, true)
        );
        // A 10° turn: B = 1.1·0.1745 = 0.192 → ceil(3.84) = 4.
        let narrow = swing(0.0, 10.0, 1);
        assert_eq!(sweep.substeps(&narrow, &src(&narrow)), (4, false));
        // No turn at all is one step.
        let none = swing(0.0, 0.0, 1);
        assert_eq!(sweep.substeps(&none, &src(&none)), (1, false));
        // The attacker's own turn counts exactly: φ = π/2, B = 1.1·π/2 = 1.728 → ceil(34.56) = 35.
        let turning = MeleeSweep {
            frame1: MeleeFrame {
                translation: [0.0; 3],
                rotation: axis_angle([0.0, 1.0, 0.0], core::f32::consts::FRAC_PI_2),
            },
            ..sweep
        };
        assert_eq!(turning.substeps(&none, &src(&none)), (35, false));
    }

    #[test]
    fn the_attacker_frame_turns_at_a_constant_rate() {
        // A 170° attacker turn: slerp puts u = 0.25 at 42.5° and u = 0.5 at 85°; nlerp would put
        // u = 0.25 near 36°.
        let swing = swing(0.0, 0.0, 1);
        let sweep = MeleeSweep {
            frame0: STILL,
            frame1: MeleeFrame {
                translation: [0.0; 3],
                rotation: axis_angle([0.0, 1.0, 0.0], 170.0 * DEG_TO_RAD),
            },
            s0: 0.0,
            s1: 1.0,
        };
        for (u, deg) in [(0.25, 42.5_f32), (0.5, 85.0)] {
            let (sin, cos) = sin_cos(deg * DEG_TO_RAD);
            let at = sweep.world_pose(&swing, &src(&swing), u).translation;
            assert!(near(at, [sin, 0.0, cos]), "u = {u}: {at:?}");
        }
        // Nearly parallel frames take the nlerp path and stay unit.
        let tiny = MeleeSweep {
            frame1: MeleeFrame {
                translation: [0.0; 3],
                rotation: axis_angle([0.0, 1.0, 0.0], 1e-7),
            },
            ..sweep
        };
        let q = tiny.world_pose(&swing, &src(&swing), 0.5).rotation;
        assert!((dot4(q, q) - 1.0).abs() < 1e-6, "{q:?}");
    }

    #[test]
    fn a_capped_tick_explains_its_deviation_and_the_fix() {
        let sweep = MeleeSweep {
            frame0: STILL,
            frame1: STILL,
            s0: 0.0,
            s1: 1.0,
        };
        let attacker = EntityId::new(0, 0);
        let (narrow, wide) = (swing(0.0, 10.0, 1), swing(-90.0, 90.0, 1));
        let plan = |swing: &MeleeSwing| sweep.plan(swing, &src(swing));
        assert_eq!(cap_message(attacker, &narrow, &plan(&narrow)), None);
        // B = 1.1·π over 64 sub-steps: 0.054 m against 0.050 m.
        let message = cap_message(attacker, &wide, &plan(&wide)).unwrap();
        assert!(message.contains("0.054 m"), "{message}");
        assert!(message.contains("(0.050 m)"), "{message}");
        assert!(message.contains("more `ticks`"), "{message}");
    }

    #[test]
    fn shape_sizes_cover_the_four_shapes() {
        assert_eq!(
            shape_sizes(&Shape::Sphere { radius: 0.5 }),
            Some((0.5, 0.5))
        );
        assert_eq!(
            shape_sizes(&Shape::Capsule {
                half_height: 1.0,
                radius: 0.25
            }),
            Some((0.25, 1.25))
        );
        let (thickness, bound) = shape_sizes(&Shape::Box {
            half_extents: [0.3, 0.4, 1.2],
        })
        .unwrap();
        assert_eq!(thickness, 0.3);
        assert!((bound - 1.3).abs() < 1e-6, "{bound}");
        let (thickness, bound) = shape_sizes(&Shape::Cylinder {
            half_height: 0.3,
            radius: 0.4,
        })
        .unwrap();
        assert_eq!(thickness, 0.3);
        assert!((bound - 0.5).abs() < 1e-6, "{bound}");
        assert_eq!(shape_sizes(&Shape::Circle { radius: 1.0 }), None);
    }
}
