//! Target help: choose one target for an attacker from caller-supplied candidates, keep it until
//! another is clearly better, test clear view lazily, switch left or right, and turn a yaw toward
//! it at a limited rate.
//!
//! Pure and deterministic: every function is a plain function of its inputs (no world, no
//! parallelism), so results are thread-count invariant by construction. Ordering is a pinned total
//! order — score, then [`Handle`] — independent of candidate order. Handles must be unique within
//! one call, as in [`spatial3d`](crate::spatial3d).
//!
//! Angles are in degrees on the horizontal x/z plane (y is up): yaw 0 looks along −Z and positive
//! yaw turns left, so `dir(yaw) = (−sin yaw, −cos yaw)`. Distances are 3D.
//!
//! ```
//! use ludion_spatial::spatial3d::Handle;
//! use ludion_spatial::target::{choose, turn_toward, Candidate, TargetQuery, TargetScratch};
//!
//! let candidates = [
//!     Candidate { handle: Handle::slot(0, 0), position: [0.0, 0.0, -3.0] }, // ahead (yaw 0)
//!     Candidate { handle: Handle::slot(1, 0), position: [-3.0, 0.0, 0.0] }, // left (yaw 90)
//!     Candidate { handle: Handle::slot(2, 0), position: [3.0, 0.0, 0.0] },  // right (yaw −90)
//! ];
//! // The stick points left (world −X), so the left target wins over the one ahead.
//! let query = TargetQuery { stick: Some([-1.0, 0.0]), ..TargetQuery::default() };
//! let mut scratch = TargetScratch::default();
//! let choice = choose(&query, &candidates, &mut scratch, |_, _| true);
//! let pick = choice.pick.expect("a target in range and in the cone");
//! assert_eq!(pick.handle, Handle::slot(1, 0));
//! assert_eq!(choice.view_checks, 1);
//!
//! // Turn from facing 0 toward it at 180°/s over one 0.1 s tick: an 18° step.
//! let yaw = turn_toward(query.origin, 0.0, pick.position, 180.0, 0.1);
//! assert_eq!(yaw, 18.0);
//! ```

use std::cmp::Ordering;

use ludion_core::math;

use crate::spatial3d::{Handle, Neighbor};

/// Degrees per radian.
const DEG: f32 = 180.0 / std::f32::consts::PI;
/// Radians per degree.
const RAD: f32 = std::f32::consts::PI / 180.0;
/// A stick with `x² + z²` below this is treated as released.
const STICK_DEAD_SQ: f32 = 1e-6;

/// One target the caller offers to [`choose`] or [`switch`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    /// The target's identity; unique within one call.
    pub handle: Handle,
    /// The target's world position.
    pub position: [f32; 3],
}

impl From<&Neighbor> for Candidate {
    /// The neighbor's handle and its volume center.
    fn from(n: &Neighbor) -> Self {
        Self {
            handle: n.handle,
            position: n.center,
        }
    }
}

/// The attacker's side of a target choice: where it stands, where it aims, and the tunables.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TargetQuery {
    /// The attacker's world position.
    pub origin: [f32; 3],
    /// The attacker's facing yaw in degrees, used as the aim when the stick is released.
    pub facing_yaw_deg: f32,
    /// The stick as a world x/z direction. `None`, or `x² + z² < 1e-6`, means "use the facing".
    /// Only its bearing is used, so it needs no normalising.
    pub stick: Option<[f32; 2]>,
    /// The 3D reach, inclusive: a candidate with `d² > max_distance²` is skipped. Default 4.0.
    pub max_distance: f32,
    /// The half-angle of the aim cone in degrees, inclusive: a candidate with
    /// `|angle off aim| > max_angle_deg` is skipped. Default 60.0.
    pub max_angle_deg: f32,
    /// The weight of `|angle| / max_angle_deg` in the score. Default 1.0.
    pub angle_weight: f32,
    /// The weight of `distance / max_distance` in the score. Default 0.5.
    pub distance_weight: f32,
    /// The previous pick, which earns the [`keep_margin`](Self::keep_margin) bonus and the gate
    /// slacks.
    pub keep: Option<Handle>,
    /// The score bonus of the kept target, in score units. Default 0.25.
    pub keep_margin: f32,
    /// Degrees added to `max_angle_deg` for the kept target's cone gate only, so a target at the
    /// cone edge does not flicker in and out. Negative or non-finite counts as 0. Default 10.0.
    pub keep_angle_slack_deg: f32,
    /// Metres added to `max_distance` for the kept target's range gate only. Negative or
    /// non-finite counts as 0. Default 0.5.
    pub keep_distance_slack: f32,
    /// The most `clear_view` calls one [`choose`] or [`switch`] makes. Default 3.
    pub max_view_checks: u32,
}

impl Default for TargetQuery {
    /// Origin at zero, facing yaw 0, no stick, no kept target, and the documented tunables.
    fn default() -> Self {
        Self {
            origin: [0.0; 3],
            facing_yaw_deg: 0.0,
            stick: None,
            max_distance: 4.0,
            max_angle_deg: 60.0,
            angle_weight: 1.0,
            distance_weight: 0.5,
            keep: None,
            keep_margin: 0.25,
            keep_angle_slack_deg: 10.0,
            keep_distance_slack: 0.5,
            max_view_checks: 3,
        }
    }
}

/// The chosen target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TargetPick {
    /// The target.
    pub handle: Handle,
    /// The target's position, as supplied.
    pub position: [f32; 3],
    /// For [`choose`], the score (lower is better, keep bonus included); for [`switch`], the
    /// absolute bearing step `|rel|` in degrees from the current target (0 when it stays).
    pub score: f32,
    /// `true` when the pick is the kept target ([`choose`]) or the unchanged current one
    /// ([`switch`]).
    pub kept: bool,
}

/// The result of [`choose`] or [`switch`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TargetChoice {
    /// The pick, or `None` when no candidate passed the gates and the view walk, or the query's
    /// origin or fallback facing is not finite.
    pub pick: Option<TargetPick>,
    /// How many times `clear_view` was called.
    pub view_checks: u32,
}

/// Which way [`switch`] steps from the current target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Toward positive relative bearing (counter-clockwise seen from above).
    Left,
    /// Toward negative relative bearing.
    Right,
}

#[derive(Clone, Copy, Debug)]
struct Scored {
    handle: Handle,
    position: [f32; 3],
    score: f32,
    d2: f32,
    kept: bool,
}

/// Caller-owned working memory for [`choose`] and [`switch`]: cleared on entry, and allocation
/// free once it has grown to the candidate count.
#[derive(Clone, Debug, Default)]
pub struct TargetScratch {
    scored: Vec<Scored>,
}

/// The horizontal direction `(x, z)` of a yaw in degrees.
fn dir_of_yaw(yaw_deg: f32) -> [f32; 2] {
    let (s, c) = math::sin_cos(yaw_deg * RAD);
    [-s, -c]
}

/// The yaw in degrees of a horizontal direction `(x, z)`; 0 for the zero vector.
fn yaw_of_dir(d: [f32; 2]) -> f32 {
    math::atan2(-d[0], -d[1]) * DEG
}

/// The signed horizontal angle in degrees from yaw `from` to the bearing of `offset`, positive
/// meaning left; 0 for a zero horizontal offset.
fn signed_angle(from_yaw_deg: f32, offset: [f32; 2]) -> f32 {
    if offset[0] == 0.0 && offset[1] == 0.0 {
        return 0.0;
    }
    wrap_deg(yaw_of_dir(offset) - from_yaw_deg)
}

fn offset(origin: [f32; 3], p: [f32; 3]) -> [f32; 3] {
    [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]]
}

fn len_sq(v: [f32; 3]) -> f32 {
    v[0] * v[0] + v[1] * v[1] + v[2] * v[2]
}

fn finite3(p: [f32; 3]) -> bool {
    p.iter().all(|c| c.is_finite())
}

/// `(score, kept first, handle)` ascending.
fn score_order(a: &Scored, b: &Scored) -> Ordering {
    a.score
        .total_cmp(&b.score)
        .then(b.kept.cmp(&a.kept))
        .then(a.handle.cmp(&b.handle))
}

/// `v ≤ max`, false when either is NaN, so a gate written as `!within(..)` skips a NaN.
fn within(v: f32, max: f32) -> bool {
    v <= max
}

/// A slack tunable: negative or non-finite counts as 0.
fn slack(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

/// The aim direction: the stick when it is finite and outside the dead zone, otherwise the
/// facing; `None` when the facing it falls back to is not finite.
fn aim_dir(q: &TargetQuery) -> Option<[f32; 2]> {
    match q.stick {
        Some(s)
            if s[0].is_finite()
                && s[1].is_finite()
                && s[0] * s[0] + s[1] * s[1] >= STICK_DEAD_SQ =>
        {
            Some(s)
        }
        _ if q.facing_yaw_deg.is_finite() => Some(dir_of_yaw(q.facing_yaw_deg)),
        _ => None,
    }
}

/// `(score, d², handle)` ascending.
fn switch_order(a: &Scored, b: &Scored) -> Ordering {
    a.score
        .total_cmp(&b.score)
        .then(a.d2.total_cmp(&b.d2))
        .then(a.handle.cmp(&b.handle))
}

/// Walks `scored` in order, calling `clear_view` at most `max` times; the first `true` wins.
fn view_walk(
    scored: &[Scored],
    max: u32,
    keep: Option<Handle>,
    mut clear_view: impl FnMut(Handle, [f32; 3]) -> bool,
) -> TargetChoice {
    let mut checks = 0;
    for s in scored {
        if checks >= max {
            break;
        }
        checks += 1;
        if clear_view(s.handle, s.position) {
            return TargetChoice {
                pick: Some(TargetPick {
                    handle: s.handle,
                    position: s.position,
                    score: s.score,
                    kept: keep == Some(s.handle),
                }),
                view_checks: checks,
            };
        }
    }
    TargetChoice {
        pick: None,
        view_checks: checks,
    }
}

/// Chooses one target among `candidates`.
///
/// 1. **Aim:** `q.stick` when it is `Some`, finite and has `x² + z² ≥ 1e-6`, otherwise the
///    direction of `q.facing_yaw_deg`. A non-finite `q.origin`, or a non-finite facing the aim
///    falls back to, gives no pick and no checks.
/// 2. **Gates:** a candidate passes only if its position is finite, its 3D
///    `d² ≤ max_distance²` and `|angle| ≤ max_angle_deg` (a NaN fails both), where `angle` is the
///    signed horizontal angle from the aim to the candidate's bearing (positive is left; 0 for a
///    candidate directly above or below the origin). The kept target's gates are widened by
///    `keep_distance_slack` and `keep_angle_slack_deg`.
/// 3. **Score** (lower is better):
///    `angle_weight·|angle|/max_angle_deg + distance_weight·dist/max_distance`. A non-positive or
///    non-finite `max_angle_deg` or `max_distance` gives no pick and no checks.
/// 4. **Hysteresis:** the candidate whose handle is `q.keep` scores `score − keep_margin`, so a
///    challenger wins only by beating the kept target's raw score by more than the margin. Inside
///    its slack the kept target still scores against the plain `max_angle_deg` and
///    `max_distance`, so a term may exceed 1. A kept handle that is absent or gated out earns
///    nothing, and the pick has `kept: false`.
/// 5. **Lazy clear view:** the gated candidates are walked in `(score, kept first, handle)` order,
///    calling `clear_view` at most `q.max_view_checks` times; the first `true` is the pick. The
///    kept target's check counts like any other. `max_view_checks == 0` never picks; pass
///    `|_, _| true` for no view test.
///
/// The result is independent of candidate order. Handles must be unique.
pub fn choose(
    q: &TargetQuery,
    candidates: &[Candidate],
    scratch: &mut TargetScratch,
    clear_view: impl FnMut(Handle, [f32; 3]) -> bool,
) -> TargetChoice {
    scratch.scored.clear();
    let none = TargetChoice {
        pick: None,
        view_checks: 0,
    };
    let valid = |v: f32| v.is_finite() && v > 0.0;
    if !valid(q.max_angle_deg) || !valid(q.max_distance) || !finite3(q.origin) {
        return none;
    }
    let Some(aim) = aim_dir(q) else {
        return none;
    };
    let aim_yaw = yaw_of_dir(aim);
    let max_d2 = q.max_distance * q.max_distance;
    let keep_distance = q.max_distance + slack(q.keep_distance_slack);
    let keep_d2 = keep_distance * keep_distance;
    let keep_angle = q.max_angle_deg + slack(q.keep_angle_slack_deg);
    for c in candidates {
        if !finite3(c.position) {
            continue;
        }
        let kept = q.keep == Some(c.handle);
        let (gate_d2, gate_angle) = if kept {
            (keep_d2, keep_angle)
        } else {
            (max_d2, q.max_angle_deg)
        };
        let o = offset(q.origin, c.position);
        let d2 = len_sq(o);
        if !within(d2, gate_d2) {
            continue;
        }
        let angle = signed_angle(aim_yaw, [o[0], o[2]]).abs();
        if !within(angle, gate_angle) {
            continue;
        }
        let mut score = q.angle_weight * angle / q.max_angle_deg
            + q.distance_weight * math::sqrt(d2) / q.max_distance;
        if kept {
            score -= q.keep_margin;
        }
        scratch.scored.push(Scored {
            handle: c.handle,
            position: c.position,
            score,
            d2,
            kept,
        });
    }
    scratch.scored.sort_unstable_by(score_order);
    debug_assert!(
        no_duplicate_handles(&scratch.scored),
        "target candidates must have unique handles"
    );
    view_walk(&scratch.scored, q.max_view_checks, q.keep, clear_view)
}

/// Debug-only uniqueness check: sorts a copy by handle.
fn no_duplicate_handles(scored: &[Scored]) -> bool {
    let mut handles: Vec<Handle> = scored.iter().map(|s| s.handle).collect();
    handles.sort_unstable();
    handles.windows(2).all(|w| w[0] != w[1])
}

/// Steps from `current` to the next target on `side`.
///
/// `current` must be among `candidates`; when it is not, this is [`choose`] with `keep = None`.
/// Otherwise the other candidates with a finite position inside the 3D range gate are measured by
/// their signed horizontal bearing `rel` relative to `current`'s bearing from `q.origin`
/// (wrapped to `[-180, 180)`): [`Side::Left`] takes `rel > 0`, [`Side::Right`] takes `rel < 0`,
/// with no wrap past ±180. They are walked in `(|rel|, 3D distance, handle)` order through the
/// same lazy view walk as [`choose`]. The aim cone is **not** applied: switching is an explicit
/// request. The pick's `score` is `|rel|` in degrees.
///
/// When no candidate lies on that side, or none passes the view walk, the pick is `current` with
/// `kept: true` and score 0, and no further `clear_view` call is made. That stay-on-current
/// result is returned unchecked: no range, view or hidden test is re-run on `current`.
///
/// A non-finite `q.origin` gives no pick and no checks. A non-finite stick counts as released
/// when this falls back to [`choose`].
pub fn switch(
    q: &TargetQuery,
    current: Handle,
    side: Side,
    candidates: &[Candidate],
    scratch: &mut TargetScratch,
    clear_view: impl FnMut(Handle, [f32; 3]) -> bool,
) -> TargetChoice {
    if !finite3(q.origin) {
        return TargetChoice {
            pick: None,
            view_checks: 0,
        };
    }
    let Some(cur) = candidates.iter().find(|c| c.handle == current) else {
        let fallback = TargetQuery { keep: None, ..*q };
        return choose(&fallback, candidates, scratch, clear_view);
    };
    scratch.scored.clear();
    let cur_off = offset(q.origin, cur.position);
    let cur_yaw = signed_angle(0.0, [cur_off[0], cur_off[2]]);
    let range_ok = q.max_distance.is_finite() && q.max_distance > 0.0;
    let max_d2 = q.max_distance * q.max_distance;
    if range_ok {
        for c in candidates {
            if c.handle == current || !finite3(c.position) {
                continue;
            }
            let o = offset(q.origin, c.position);
            let d2 = len_sq(o);
            if !within(d2, max_d2) {
                continue;
            }
            let rel = signed_angle(cur_yaw, [o[0], o[2]]);
            let on_side = match side {
                Side::Left => rel > 0.0,
                Side::Right => rel < 0.0,
            };
            if on_side {
                scratch.scored.push(Scored {
                    handle: c.handle,
                    position: c.position,
                    score: rel.abs(),
                    d2,
                    kept: false,
                });
            }
        }
    }
    scratch.scored.sort_unstable_by(switch_order);
    let walked = view_walk(&scratch.scored, q.max_view_checks, None, clear_view);
    if walked.pick.is_some() {
        return walked;
    }
    TargetChoice {
        pick: Some(TargetPick {
            handle: cur.handle,
            position: cur.position,
            score: 0.0,
            kept: true,
        }),
        view_checks: walked.view_checks,
    }
}

/// The yaw in degrees that faces `target` from `origin` on the x/z plane, wrapped to
/// `[-180, 180)`; `None` when the two are horizontally coincident.
pub fn yaw_toward(origin: [f32; 3], target: [f32; 3]) -> Option<f32> {
    let dx = target[0] - origin[0];
    let dz = target[2] - origin[2];
    if dx == 0.0 && dz == 0.0 {
        return None;
    }
    Some(wrap_deg(yaw_of_dir([dx, dz])))
}

/// Wraps an angle in degrees into `[-180, 180)` for every finite input; a non-finite input
/// returns NaN.
pub fn wrap_deg(a: f32) -> f32 {
    let w = a - 360.0 * ((a + 180.0) / 360.0).floor();
    if w >= 180.0 {
        w - 360.0
    } else if w < -180.0 {
        w + 360.0
    } else {
        w
    }
}

/// Turns `facing_yaw_deg` toward `target` by at most `max_deg_per_s · dt` degrees, the short way
/// round; the result is wrapped to `[-180, 180)`.
///
/// With `delta = wrap_deg(yaw_toward − facing)` and `step = max_deg_per_s · dt`: when
/// `|delta| ≤ step` the result is exactly the wrapped [`yaw_toward`]; otherwise it is
/// `wrap_deg(facing + step · signum(delta))`. The facing comes back wrapped and unchanged when
/// `target` is horizontally coincident with `origin`, when `max_deg_per_s` or `dt` is negative or
/// non-finite, or when `step == 0`.
pub fn turn_toward(
    origin: [f32; 3],
    facing_yaw_deg: f32,
    target: [f32; 3],
    max_deg_per_s: f32,
    dt: f32,
) -> f32 {
    let facing = wrap_deg(facing_yaw_deg);
    let ok = |v: f32| v.is_finite() && v >= 0.0;
    if !ok(max_deg_per_s) || !ok(dt) {
        return facing;
    }
    let Some(want) = yaw_toward(origin, target) else {
        return facing;
    };
    let step = max_deg_per_s * dt;
    if step == 0.0 {
        return facing;
    }
    let delta = wrap_deg(want - facing);
    if delta.abs() <= step {
        want
    } else {
        wrap_deg(facing + step * delta.signum())
    }
}
