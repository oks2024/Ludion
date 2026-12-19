//! Reciprocal velocity-obstacle avoidance in the xz plane (ORCA, van den Berg et al. 2011,
//! "Reciprocal n-body collision avoidance").
//!
//! One half-plane of permitted velocities per neighbour, then a 2D linear program picks the permitted
//! velocity closest to the preferred one. When the half-planes are jointly infeasible, a second program
//! minimises the worst violation instead. [`avoid_velocity_with`] also takes fixed lines, which that second
//! program never relaxes. Pure and allocation-free given the caller's `lines` scratch, so a
//! parallel phase can call it per agent.
//!
//! ```
//! use ludion_nav::{AvoidAgent, avoid_velocity};
//!
//! let agent = AvoidAgent {
//!     position: [0.0, 0.0], velocity: [0.0, 0.0], preferred: [3.0, 4.0],
//!     radius: 0.5, max_speed: 2.5, horizon_s: 1.5, dt: 0.02,
//! };
//! let mut lines = Vec::new();
//! let v = avoid_velocity(&agent, &[], &mut lines);
//! assert!((v[0] - 1.5).abs() < 1e-5 && (v[1] - 2.0).abs() < 1e-5); // preferred, clamped to max_speed
//! ```

use ludion_core::math::sqrt;

/// The sideways share of the preferred velocity added when there are neighbours: it breaks the exact
/// head-on symmetry, and each agent steers to its own right, so a pair part to opposite sides.
pub(crate) const RIGHT_BIAS: f32 = 0.01;

/// Below this a length, determinant or denominator counts as zero.
pub(crate) const EPSILON: f32 = 1e-6;

/// A neighbour as the avoiding agent sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AvoidNeighbor {
    /// World (x, z), metres.
    pub position: [f32; 2],
    /// Its current velocity, metres per second.
    pub velocity: [f32; 2],
    /// Body radius, metres.
    pub radius: f32,
    /// The share of the avoidance this agent takes: 0.5 for a reciprocal pair, 1 when the neighbour will not
    /// move aside, 0 for none (the neighbour is skipped).
    pub responsibility: f32,
}

/// The agent being steered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AvoidAgent {
    /// World (x, z), metres.
    pub position: [f32; 2],
    /// Its current velocity, metres per second.
    pub velocity: [f32; 2],
    /// The velocity it would take with nobody around.
    pub preferred: [f32; 2],
    /// Body radius, metres.
    pub radius: f32,
    /// The longest velocity it may take.
    pub max_speed: f32,
    /// How far ahead, in seconds, a predicted collision is avoided.
    pub horizon_s: f32,
    /// The step length; the cut-off of the already-colliding case.
    pub dt: f32,
}

/// The half-plane `{ v : dot(normal, v - point) >= 0 }` of permitted velocities.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrcaLine {
    /// A velocity on the boundary.
    pub point: [f32; 2],
    /// Unit length, pointing into the permitted side.
    pub normal: [f32; 2],
}

#[derive(Clone, Copy)]
enum Objective {
    /// The permitted velocity nearest this one.
    Closest([f32; 2]),
    /// The permitted velocity furthest along this unit direction.
    Direction([f32; 2]),
}

fn dot(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[1] - a[1] * b[0]
}

fn sub(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn scale(a: [f32; 2], s: f32) -> [f32; 2] {
    [a[0] * s, a[1] * s]
}

fn clamp_length(a: [f32; 2], max: f32) -> [f32; 2] {
    let len_sq = dot(a, a);
    if len_sq > max * max {
        scale(a, max / sqrt(len_sq))
    } else {
        a
    }
}

/// The ORCA velocity for `agent` among `neighbors`: the permitted velocity closest to `agent.preferred`, at
/// most `agent.max_speed` long. With neighbours present the preferred velocity is nudged 1% to the agent's
/// right, so exactly head-on pairs part instead of deadlocking. `lines` is scratch, cleared on entry.
pub fn avoid_velocity(
    agent: &AvoidAgent,
    neighbors: &[AvoidNeighbor],
    lines: &mut Vec<OrcaLine>,
) -> [f32; 2] {
    avoid_velocity_with(agent, &[], neighbors, lines)
}

/// [`avoid_velocity`] under `fixed` half-planes that are never relaxed for a neighbour's sake: when the
/// neighbour lines are infeasible, only their violation is traded off. When the fixed lines are infeasible on
/// their own, the neighbours are ignored and the result satisfies the fixed lines that came before the first
/// impossible one. `lines` is scratch, cleared on entry.
pub fn avoid_velocity_with(
    agent: &AvoidAgent,
    fixed: &[OrcaLine],
    neighbors: &[AvoidNeighbor],
    lines: &mut Vec<OrcaLine>,
) -> [f32; 2] {
    lines.clear();
    lines.extend_from_slice(fixed);
    let hard = fixed.len();
    for n in neighbors {
        if n.responsibility <= 0.0 {
            continue;
        }
        lines.push(neighbor_line(agent, n));
    }
    let count = lines.len();
    let preferred = if count > hard {
        [
            agent.preferred[0] + agent.preferred[1] * RIGHT_BIAS,
            agent.preferred[1] - agent.preferred[0] * RIGHT_BIAS,
        ]
    } else {
        agent.preferred
    };
    let mut result = [0.0; 2];
    let objective = Objective::Closest(preferred);
    if linear_program_2(&lines[..hard], agent.max_speed, objective, &mut result) < hard {
        return result;
    }
    let failed = linear_program_2(lines, agent.max_speed, objective, &mut result);
    if failed < count {
        linear_program_3(lines, hard, failed, agent.max_speed, &mut result);
    }
    result
}

fn neighbor_line(agent: &AvoidAgent, n: &AvoidNeighbor) -> OrcaLine {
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
            // Closest to the cut-off circle.
            let w_len = sqrt(w_len_sq);
            normal = scale(w, 1.0 / w_len);
            u = scale(normal, radius * inv_tau - w_len);
        } else {
            let leg = sqrt(dist_sq - radius_sq);
            let (tangent, out) = if cross(p, w) > 0.0 {
                let t = scale(
                    [p[0] * leg - p[1] * radius, p[0] * radius + p[1] * leg],
                    1.0 / dist_sq,
                );
                (t, [-t[1], t[0]])
            } else {
                let t = scale(
                    [p[0] * leg + p[1] * radius, -p[0] * radius + p[1] * leg],
                    1.0 / dist_sq,
                );
                (t, [t[1], -t[0]])
            };
            normal = out;
            u = sub(scale(tangent, dot(v, tangent)), v);
        }
    } else {
        // Already overlapping: resolve within one step.
        let inv_dt = 1.0 / agent.dt;
        let w = sub(v, scale(p, inv_dt));
        let w_len = sqrt(dot(w, w));
        normal = if w_len > EPSILON {
            scale(w, 1.0 / w_len)
        } else {
            [1.0, 0.0]
        };
        u = scale(normal, radius * inv_dt - w_len);
    }
    OrcaLine {
        point: [
            agent.velocity[0] + u[0] * n.responsibility,
            agent.velocity[1] + u[1] * n.responsibility,
        ],
        normal,
    }
}

/// Sequential 2D program: returns the index of the first line that cannot be satisfied, or `lines.len()`.
fn linear_program_2(
    lines: &[OrcaLine],
    max_speed: f32,
    objective: Objective,
    result: &mut [f32; 2],
) -> usize {
    *result = match objective {
        Objective::Closest(preferred) => clamp_length(preferred, max_speed),
        Objective::Direction(dir) => scale(dir, max_speed),
    };
    for i in 0..lines.len() {
        if dot(lines[i].normal, sub(*result, lines[i].point)) < 0.0 {
            let before = *result;
            if !linear_program_1(lines, i, max_speed, objective, result) {
                *result = before;
                return i;
            }
        }
    }
    lines.len()
}

/// The best point on line `i` that satisfies lines `0..i` inside the speed disc; false when there is none.
fn linear_program_1(
    lines: &[OrcaLine],
    i: usize,
    max_speed: f32,
    objective: Objective,
    result: &mut [f32; 2],
) -> bool {
    let line = lines[i];
    let dir = [-line.normal[1], line.normal[0]];
    // The line is parametrised from its closest point to the origin: `line.point` can be far enough out
    // that the disc intersection computed from it is rounding error.
    let offset = dot(line.point, line.normal);
    let disc = max_speed * max_speed - offset * offset;
    if disc < 0.0 {
        return false;
    }
    let base = scale(line.normal, offset);
    let root = sqrt(disc);
    let (mut t_min, mut t_max) = (-root, root);
    for other in &lines[..i] {
        let denom = dot(other.normal, dir);
        let num = dot(other.normal, base) - dot(other.normal, other.point);
        if denom.abs() <= EPSILON {
            if num < 0.0 {
                return false;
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
            return false;
        }
    }
    let t = match objective {
        Objective::Closest(preferred) => dot(sub(preferred, base), dir).clamp(t_min, t_max),
        Objective::Direction(wanted) => {
            if dot(wanted, dir) > 0.0 {
                t_max
            } else {
                t_min
            }
        }
    };
    *result = [base[0] + dir[0] * t, base[1] + dir[1] * t];
    true
}

/// The lines are jointly infeasible from `begin` on: minimise the worst violation of those past the first
/// `hard`, which stay constraints. Projected lines are pushed after the originals and truncated again.
fn linear_program_3(
    lines: &mut Vec<OrcaLine>,
    hard: usize,
    begin: usize,
    max_speed: f32,
    result: &mut [f32; 2],
) {
    let count = lines.len();
    let mut worst = 0.0f32;
    for i in begin.max(hard)..count {
        let line = lines[i];
        if -dot(line.normal, sub(*result, line.point)) <= worst {
            continue;
        }
        lines.truncate(count);
        lines.extend_from_within(..hard);
        for k in hard..i {
            let other = lines[k];
            let diff = sub(other.normal, line.normal);
            let len = sqrt(dot(diff, diff));
            if len <= EPSILON {
                continue;
            }
            // Where both lines are violated equally, held by its distance from the origin: their
            // intersection can lie arbitrarily far out when they are nearly parallel.
            let normal = scale(diff, 1.0 / len);
            let offset = (dot(other.normal, other.point) - dot(line.normal, line.point)) / len;
            lines.push(OrcaLine {
                point: scale(normal, offset),
                normal,
            });
        }
        let mut candidate = *result;
        let failed = linear_program_2(
            &lines[count..],
            max_speed,
            Objective::Direction(line.normal),
            &mut candidate,
        );
        if failed >= lines.len() - count {
            *result = candidate;
        }
        lines.truncate(count);
        worst = (-dot(line.normal, sub(*result, line.point))).max(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(preferred: [f32; 2], max_speed: f32) -> AvoidAgent {
        AvoidAgent {
            position: [0.0, 0.0],
            velocity: [1.0, 0.0],
            preferred,
            radius: 0.5,
            max_speed,
            horizon_s: 1.5,
            dt: 0.02,
        }
    }

    fn neighbor(position: [f32; 2], velocity: [f32; 2], responsibility: f32) -> AvoidNeighbor {
        AvoidNeighbor {
            position,
            velocity,
            radius: 0.5,
            responsibility,
        }
    }

    fn ring() -> Vec<AvoidNeighbor> {
        [
            [1.1, 0.0],
            [0.55, 0.95],
            [-0.55, 0.95],
            [-1.1, 0.0],
            [-0.55, -0.95],
            [0.55, -0.95],
        ]
        .iter()
        .map(|&p| neighbor(p, [-p[0], -p[1]], 0.5))
        .collect()
    }

    fn pinned_cases() -> Vec<[u32; 2]> {
        let cases = [
            (
                agent([2.0, 0.0], 3.0),
                vec![neighbor([3.0, 0.0], [-1.0, 0.0], 0.5)],
            ),
            (
                agent([2.0, 0.3], 3.0),
                vec![neighbor([2.0, 2.0], [0.0, -1.0], 0.5)],
            ),
            (agent([1.0, 0.7], 2.0), ring()),
            (
                agent([1.5, 0.2], 3.0),
                vec![neighbor([0.4, 0.3], [0.0, 0.0], 0.5)],
            ),
            (
                agent([2.0, 0.1], 3.0),
                vec![
                    neighbor([2.0, 0.2], [-1.0, 0.0], 1.0),
                    neighbor([1.5, -1.0], [0.0, 0.5], 0.0),
                    neighbor([2.5, 1.0], [-0.5, -0.5], 0.5),
                ],
            ),
            (
                agent([4.0, 3.0], 2.0),
                vec![neighbor([2.5, 1.5], [-1.0, -0.5], 0.5)],
            ),
        ];
        let mut lines = Vec::new();
        cases
            .iter()
            .map(|(a, n)| avoid_velocity(a, n, &mut lines).map(f32::to_bits))
            .collect()
    }

    fn fixed_line(point: [f32; 2], normal: [f32; 2]) -> OrcaLine {
        OrcaLine { point, normal }
    }

    fn violation(line: &OrcaLine, v: [f32; 2]) -> f32 {
        -dot(line.normal, sub(v, line.point))
    }

    #[test]
    fn a_fixed_line_holds_when_the_neighbors_are_infeasible() {
        let (a, n) = (agent([1.0, 0.7], 2.0), ring());
        let line = fixed_line([0.0, 0.0], [-1.0, 0.0]);
        let mut lines = Vec::new();
        assert!(violation(&line, avoid_velocity(&a, &n, &mut lines)) > 0.1);
        let v = avoid_velocity_with(&a, &[line], &n, &mut lines);
        assert!(violation(&line, v) <= 1e-5, "{v:?}");
    }

    #[test]
    fn fixed_lines_hold_with_no_neighbors() {
        let fixed = [
            fixed_line([0.5, 0.0], [-1.0, 0.0]),
            fixed_line([0.0, 0.25], [0.0, -1.0]),
        ];
        let v = avoid_velocity_with(&agent([2.0, 1.0], 3.0), &fixed, &[], &mut Vec::new());
        assert_eq!(v, [0.5, 0.25]);
    }

    #[test]
    fn no_fixed_lines_is_avoid_velocity() {
        let (a, n) = (agent([1.0, 0.7], 2.0), ring());
        let mut lines = Vec::new();
        assert_eq!(
            avoid_velocity_with(&a, &[], &n, &mut lines).map(f32::to_bits),
            avoid_velocity(&a, &n, &mut lines).map(f32::to_bits)
        );
    }

    #[test]
    fn avoid_velocity_bits_are_pinned() {
        // Head-on, crossing, infeasible ring, overlapping, responsibilities 1 / 0 / 0.5, over max speed.
        assert_eq!(
            pinned_cases(),
            [
                [1071930413, 3206642071],
                [1067806585, 3202117419],
                [1057132030, 3149629952],
                [3222712974, 3220042115],
                [1069294168, 3213726954],
                [1073703890, 1040819499],
            ]
        );
    }
}
