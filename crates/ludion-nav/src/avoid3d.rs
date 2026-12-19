//! Reciprocal velocity-obstacle avoidance in three dimensions (ORCA, van den Berg et al. 2011): the
//! permitted velocity closest to the preferred one, under fixed half-spaces that are never relaxed.
//!
//! One half-space of permitted velocities per neighbour, then an incremental linear program (a plane
//! against the speed ball, a line on that plane against the disc) picks the velocity. When the neighbour
//! half-spaces are jointly infeasible, a second program minimises the worst violation of them. Pure and
//! allocation-free given the caller's two scratch vectors, so a parallel phase can call it per agent.
//!
//! ```
//! use ludion_nav::{AvoidAgent3, avoid_velocity_3d};
//!
//! let agent = AvoidAgent3 {
//!     position: [0.0; 3], velocity: [0.0; 3], preferred: [0.0, 3.0, 4.0],
//!     radius: 0.5, max_speed: 2.5, horizon_s: 1.5, dt: 0.02,
//! };
//! let v = avoid_velocity_3d(&agent, &[], &[], &mut Vec::new(), &mut Vec::new());
//! assert!((v[1] - 1.5).abs() < 1e-5 && (v[2] - 2.0).abs() < 1e-5); // preferred, clamped to max_speed
//! ```

use ludion_core::math::sqrt;

use crate::avoid::{EPSILON, RIGHT_BIAS};

/// A relative velocity whose share across the line of sight is below this is head-on: what is left is
/// rounding, and its sign must not choose the passing side.
const HEAD_ON: f32 = 1e-5;

/// A neighbour as the avoiding agent sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AvoidNeighbor3 {
    /// World position, metres.
    pub position: [f32; 3],
    /// Its current velocity, metres per second.
    pub velocity: [f32; 3],
    /// Body radius, metres.
    pub radius: f32,
    /// The share of the avoidance this agent takes: 0.5 for a reciprocal pair, 1 when the neighbour will not
    /// move aside, 0 for none (the neighbour is skipped).
    pub responsibility: f32,
}

/// The agent being steered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AvoidAgent3 {
    /// World position, metres.
    pub position: [f32; 3],
    /// Its current velocity, metres per second.
    pub velocity: [f32; 3],
    /// The velocity it would take with nobody around.
    pub preferred: [f32; 3],
    /// Body radius, metres.
    pub radius: f32,
    /// The longest velocity it may take.
    pub max_speed: f32,
    /// How far ahead, in seconds, a predicted collision is avoided.
    pub horizon_s: f32,
    /// The step length; the cut-off of the already-colliding case.
    pub dt: f32,
}

/// The half-space `{ v : dot(normal, v - point) >= 0 }` of permitted velocities.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrcaPlane {
    /// A velocity on the boundary.
    pub point: [f32; 3],
    /// Unit length, pointing into the permitted side.
    pub normal: [f32; 3],
}

#[derive(Clone, Copy)]
enum Objective {
    /// The permitted velocity nearest this one.
    Closest([f32; 3]),
    /// The permitted velocity furthest along this unit direction.
    Direction([f32; 3]),
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn length(a: [f32; 3]) -> f32 {
    sqrt(dot(a, a))
}

fn clamp_length(a: [f32; 3], max: f32) -> [f32; 3] {
    let len_sq = dot(a, a);
    if len_sq > max * max {
        scale(a, max / sqrt(len_sq))
    } else {
        a
    }
}

/// The part of `a` across the unit vector `axis`.
fn reject(a: [f32; 3], axis: [f32; 3]) -> [f32; 3] {
    sub(a, scale(axis, dot(a, axis)))
}

/// The unit perpendicular of `d` that every tie takes: `+Y x d`, on the horizontal the 2D solver's right;
/// `+X x d` when `d` is vertical; `+X` when there is no `d`.
fn side_of(d: [f32; 3]) -> [f32; 3] {
    let least = EPSILON * length(d);
    for axis in [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0]] {
        let c = cross(axis, d);
        let len = length(c);
        if len > least {
            return scale(c, 1.0 / len);
        }
    }
    [1.0, 0.0, 0.0]
}

/// The velocity for `agent` among `neighbors` closest to its preferred one. The `fixed` half-spaces are
/// never relaxed. `planes` and `scratch` are caller scratch, cleared on entry.
///
/// With neighbours present the preferred velocity is nudged 1% to the agent's right, so exactly head-on
/// pairs part instead of deadlocking. When the fixed half-spaces are infeasible on their own, the
/// neighbours are ignored and the result satisfies the fixed ones that came before the first impossible one.
pub fn avoid_velocity_3d(
    agent: &AvoidAgent3,
    fixed: &[OrcaPlane],
    neighbors: &[AvoidNeighbor3],
    planes: &mut Vec<OrcaPlane>,
    scratch: &mut Vec<OrcaPlane>,
) -> [f32; 3] {
    planes.clear();
    scratch.clear();
    planes.extend_from_slice(fixed);
    let hard = fixed.len();
    for n in neighbors {
        if n.responsibility <= 0.0 {
            continue;
        }
        planes.push(neighbor_plane(agent, n));
    }
    let mut preferred = agent.preferred;
    if planes.len() > hard {
        let lean = RIGHT_BIAS * length(preferred);
        preferred = add(preferred, scale(side_of(preferred), lean));
    }
    let objective = Objective::Closest(clamp_length(preferred, agent.max_speed));
    let mut result = [0.0; 3];
    if solve(&planes[..hard], agent.max_speed, objective, &mut result) < hard {
        return result;
    }
    let failed = solve(planes, agent.max_speed, objective, &mut result);
    if failed < planes.len() {
        relax(planes, scratch, hard, failed, agent.max_speed, &mut result);
    }
    result
}

fn neighbor_plane(agent: &AvoidAgent3, n: &AvoidNeighbor3) -> OrcaPlane {
    let p = sub(n.position, agent.position);
    let v = sub(agent.velocity, n.velocity);
    let radius = agent.radius + n.radius;
    let dist_sq = dot(p, p);
    let radius_sq = radius * radius;

    // `u` is the shortest change to `v` that reaches the boundary of the velocity obstacle; `normal` points
    // out of it.
    let (u, normal);
    if dist_sq > radius_sq {
        let inv_tau = 1.0 / agent.horizon_s;
        let w = sub(v, scale(p, inv_tau));
        let w_len_sq = dot(w, w);
        let along = dot(w, p);
        if along < 0.0 && along * along > radius_sq * w_len_sq {
            // Closest to the cut-off sphere.
            let w_len = sqrt(w_len_sq);
            normal = scale(w, 1.0 / w_len);
            u = scale(normal, radius * inv_tau - w_len);
        } else {
            // Closest to the cone's side, in the plane through its axis and `v`.
            let dist = sqrt(dist_sq);
            let axis = scale(p, 1.0 / dist);
            let across = reject(w, axis);
            let across_len = length(across);
            let q = if across_len > HEAD_ON * sqrt(w_len_sq) {
                scale(across, 1.0 / across_len)
            } else {
                side_of(axis)
            };
            let cos = sqrt(dist_sq - radius_sq) / dist;
            let sin = radius / dist;
            let tangent = add(scale(axis, cos), scale(q, sin));
            normal = sub(scale(q, cos), scale(axis, sin));
            u = sub(scale(tangent, dot(v, tangent)), v);
        }
    } else {
        // Already overlapping: resolve within one step.
        let inv_dt = 1.0 / agent.dt;
        let w = sub(v, scale(p, inv_dt));
        let w_len = length(w);
        normal = if w_len > EPSILON {
            scale(w, 1.0 / w_len)
        } else {
            side_of(p)
        };
        u = scale(normal, radius * inv_dt - w_len);
    }
    OrcaPlane {
        point: add(agent.velocity, scale(u, n.responsibility)),
        normal,
    }
}

/// The sequential 3D program: returns the index of the first plane that cannot be satisfied, leaving
/// `result` optimal for those before it, or `planes.len()`.
fn solve(
    planes: &[OrcaPlane],
    max_speed: f32,
    objective: Objective,
    result: &mut [f32; 3],
) -> usize {
    *result = match objective {
        Objective::Closest(target) => clamp_length(target, max_speed),
        Objective::Direction(dir) => scale(dir, max_speed),
    };
    for (i, plane) in planes.iter().enumerate() {
        if dot(plane.normal, sub(*result, plane.point)) < 0.0 {
            match solve_on_plane(planes, i, max_speed, objective) {
                Some(found) => *result = found,
                None => return i,
            }
        }
    }
    planes.len()
}

/// Where `other` cuts the plane of unit `normal` through `base`: the in-plane unit normal `m` and offset
/// `h` with `dot(m, x) >= h` permitted at `base + x`. Parallel planes have no cut; the error then says
/// whether `other` forbids the whole plane.
fn cut(other: &OrcaPlane, normal: [f32; 3], base: [f32; 3]) -> Result<([f32; 3], f32), bool> {
    let m = reject(other.normal, normal);
    let len = length(m);
    let gap = dot(other.normal, sub(other.point, base));
    if len <= EPSILON {
        return Err(gap > 0.0);
    }
    Ok((scale(m, 1.0 / len), gap / len))
}

/// The best point on plane `i` that satisfies planes `0..i` inside the speed ball.
fn solve_on_plane(
    planes: &[OrcaPlane],
    i: usize,
    max_speed: f32,
    objective: Objective,
) -> Option<[f32; 3]> {
    let normal = planes[i].normal;
    // The disc is centred at the plane's closest point to the origin: `point` can be far enough out that
    // an intersection computed from it is rounding error.
    let offset = dot(planes[i].point, normal);
    let disc_sq = max_speed * max_speed - offset * offset;
    if disc_sq < 0.0 {
        return None;
    }
    let base = scale(normal, offset);
    let mut x = match objective {
        Objective::Closest(target) => {
            clamp_length(reject(sub(target, base), normal), sqrt(disc_sq))
        }
        Objective::Direction(dir) => {
            let across = reject(dir, normal);
            let len = length(across);
            if len > EPSILON {
                scale(across, sqrt(disc_sq) / len)
            } else {
                [0.0; 3]
            }
        }
    };
    for j in 0..i {
        let (m, h) = match cut(&planes[j], normal, base) {
            Ok(line) => line,
            Err(true) => return None,
            Err(false) => continue,
        };
        if dot(m, x) >= h {
            continue;
        }
        let root_sq = disc_sq - h * h;
        if root_sq < 0.0 {
            return None;
        }
        let foot = scale(m, h);
        let along = cross(normal, m);
        let root = sqrt(root_sq);
        let (mut t_min, mut t_max) = (-root, root);
        for earlier in &planes[..j] {
            let Ok((m_k, h_k)) = cut(earlier, normal, base) else {
                continue;
            };
            let denom = dot(m_k, along);
            let num = dot(m_k, foot) - h_k;
            if denom.abs() <= EPSILON {
                if num < 0.0 {
                    return None;
                }
                continue;
            }
            let bound = -num / denom;
            if denom > 0.0 {
                t_min = t_min.max(bound);
            } else {
                t_max = t_max.min(bound);
            }
            if t_min > t_max {
                return None;
            }
        }
        let t = match objective {
            Objective::Closest(target) => dot(sub(sub(target, base), foot), along),
            // An objective square to the line leaves every point equal; staying central keeps level
            // traffic level.
            Objective::Direction(dir) => match dot(dir, along) {
                slope if slope > EPSILON => t_max,
                slope if slope < -EPSILON => t_min,
                _ => 0.0,
            },
        }
        .clamp(t_min, t_max);
        x = add(foot, scale(along, t));
    }
    Some(add(base, x))
}

/// The planes are jointly infeasible from `begin` on: minimise the worst violation of those past the first
/// `hard`, which stay constraints.
fn relax(
    planes: &[OrcaPlane],
    scratch: &mut Vec<OrcaPlane>,
    hard: usize,
    begin: usize,
    max_speed: f32,
    result: &mut [f32; 3],
) {
    let mut worst = 0.0f32;
    for i in begin..planes.len() {
        let plane = planes[i];
        if -dot(plane.normal, sub(*result, plane.point)) <= worst {
            continue;
        }
        scratch.clear();
        scratch.extend_from_slice(&planes[..hard]);
        for other in &planes[hard..i] {
            let diff = sub(other.normal, plane.normal);
            let len = length(diff);
            if len <= EPSILON {
                continue;
            }
            // Where `other` is violated no more than `plane`, held by its distance from the origin: the
            // two boundaries can meet arbitrarily far out when they are nearly parallel.
            let normal = scale(diff, 1.0 / len);
            let offset = (dot(other.normal, other.point) - dot(plane.normal, plane.point)) / len;
            scratch.push(OrcaPlane {
                point: scale(normal, offset),
                normal,
            });
        }
        let mut candidate = *result;
        let objective = Objective::Direction(plane.normal);
        if solve(scratch, max_speed, objective, &mut candidate) == scratch.len() {
            *result = candidate;
        }
        worst = -dot(plane.normal, sub(*result, plane.point));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(velocity: [f32; 3], preferred: [f32; 3]) -> AvoidAgent3 {
        AvoidAgent3 {
            position: [0.0; 3],
            velocity,
            preferred,
            radius: 0.5,
            max_speed: 3.0,
            horizon_s: 1.5,
            dt: 0.02,
        }
    }

    fn still(position: [f32; 3]) -> AvoidNeighbor3 {
        AvoidNeighbor3 {
            position,
            velocity: [0.0; 3],
            radius: 0.5,
            responsibility: 1.0,
        }
    }

    fn plane(point: [f32; 3], normal: [f32; 3]) -> OrcaPlane {
        OrcaPlane { point, normal }
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        length(sub(a, b)) < 1e-4
    }

    fn solve_fixed(preferred: [f32; 3], fixed: &[OrcaPlane]) -> [f32; 3] {
        let a = agent([0.0; 3], preferred);
        avoid_velocity_3d(&a, fixed, &[], &mut Vec::new(), &mut Vec::new())
    }

    #[test]
    fn a_slow_approach_meets_the_cap_and_a_fast_one_the_cone() {
        let n = still([4.0, 0.0, 0.0]);
        let slow = neighbor_plane(&agent([1.0, 0.0, 0.0], [0.0; 3]), &n);
        assert!(near(slow.normal, [-1.0, 0.0, 0.0]), "{slow:?}");
        // The cap's near pole, at (distance - radius) / horizon.
        assert!(near(slow.point, [2.0, 0.0, 0.0]), "{slow:?}");

        let fast = neighbor_plane(&agent([3.0, 0.5, 0.0], [0.0; 3]), &n);
        assert!(
            near(fast.normal, [-0.25, sqrt(15.0) / 4.0, 0.0]),
            "{fast:?}"
        );
        assert!(dot(fast.normal, fast.point).abs() < 1e-5, "{fast:?}");
    }

    #[test]
    fn a_fixed_plane_cuts_the_ball() {
        let lid = plane([0.0, 1.0, 0.0], [0.0, -1.0, 0.0]);
        let v = solve_fixed([0.0, 3.0, 0.0], &[lid]);
        assert!(near(v, [0.0, 1.0, 0.0]), "{v:?}");
        // Past the rim of the cut disc, of radius sqrt(9 - 1).
        let floor = plane([0.0, 1.0, 0.0], [0.0, 1.0, 0.0]);
        let v = solve_fixed([9.0, 0.0, 0.0], &[floor]);
        assert!(near(v, [sqrt(8.0), 1.0, 0.0]), "{v:?}");
    }

    #[test]
    fn three_fixed_planes_meet_in_a_corner() {
        let fixed = [
            plane([0.5, 0.0, 0.0], [-1.0, 0.0, 0.0]),
            plane([0.0, 0.25, 0.0], [0.0, -1.0, 0.0]),
            plane([0.0, 0.0, 0.75], [0.0, 0.0, -1.0]),
        ];
        let v = solve_fixed([2.0, 1.0, 1.5], &fixed);
        assert!(near(v, [0.5, 0.25, 0.75]), "{v:?}");
    }

    #[test]
    fn an_impossible_fixed_plane_keeps_those_before_it() {
        let fixed = [
            plane([1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]),
            plane([2.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        ];
        let v = solve_fixed([3.0, 0.0, 0.0], &fixed);
        assert!(near(v, [1.0, 0.0, 0.0]), "{v:?}");
    }

    #[test]
    fn opposed_neighbor_planes_share_the_violation() {
        let planes = [
            plane([1.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            plane([-1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]),
        ];
        let mut v = [1.0, 0.0, 0.0];
        relax(&planes, &mut Vec::new(), 0, 1, 3.0, &mut v);
        assert!(v[0].abs() < 1e-5, "{v:?}");
    }
}
