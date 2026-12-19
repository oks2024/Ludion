//! What the 3D avoidance solver guarantees, through its public API.

use ludion_core::math::sqrt;
use ludion_nav::{
    AvoidAgent, AvoidAgent3, AvoidNeighbor, AvoidNeighbor3, OrcaPlane, avoid_velocity,
    avoid_velocity_3d,
};

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

fn times(v: [f32; 3], k: f32) -> [f32; 3] {
    v.map(|c| c * k)
}

fn length(v: [f32; 3]) -> f32 {
    sqrt(dot(v, v))
}

fn finite(v: [f32; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

/// A body of radius 0.5 and top speed 3, looking 1.5 s ahead at 50 Hz.
fn agent(position: [f32; 3], velocity: [f32; 3], preferred: [f32; 3]) -> AvoidAgent3 {
    AvoidAgent3 {
        position,
        velocity,
        preferred,
        radius: 0.5,
        max_speed: 3.0,
        horizon_s: 1.5,
        dt: 0.02,
    }
}

fn neighbor(position: [f32; 3], velocity: [f32; 3], responsibility: f32) -> AvoidNeighbor3 {
    AvoidNeighbor3 {
        position,
        velocity,
        radius: 0.5,
        responsibility,
    }
}

fn solve(a: &AvoidAgent3, fixed: &[OrcaPlane], others: &[AvoidNeighbor3]) -> [f32; 3] {
    avoid_velocity_3d(a, fixed, others, &mut Vec::new(), &mut Vec::new())
}

/// How far `v` is on the forbidden side of `plane`; zero or less when permitted.
fn violation(plane: &OrcaPlane, v: [f32; 3]) -> f32 {
    -dot(plane.normal, sub(v, plane.point))
}

/// The closest two centres come within `horizon_s`, starting `offset` apart at relative velocity `v`.
fn closest_approach(offset: [f32; 3], v: [f32; 3], horizon_s: f32) -> f32 {
    let t = (dot(offset, v) / dot(v, v).max(1e-6)).clamp(0.0, horizon_s);
    length(sub(offset, times(v, t)))
}

/// Eight bodies on the corners of a cube around the origin, all closing in.
fn cluster() -> Vec<AvoidNeighbor3> {
    let mut bodies = Vec::new();
    for x in [-0.65, 0.65] {
        for y in [-0.65, 0.65] {
            for z in [-0.65, 0.65] {
                bodies.push(neighbor([x, y, z], times([x, y, z], -2.0), 0.5));
            }
        }
    }
    bodies
}

/// With nobody to avoid, the result is the preferred velocity cut to the top speed.
#[test]
fn alone_the_preferred_velocity_is_clamped() {
    let mut a = agent([0.0; 3], [0.0; 3], [0.0, 3.0, 4.0]);
    a.max_speed = 2.5;
    let v = solve(&a, &[], &[]);
    assert!(length(sub(v, [0.0, 1.5, 2.0])) < 1e-5, "{v:?}");
}

/// A neighbour taken with no responsibility does not constrain the agent.
#[test]
fn a_neighbor_with_no_responsibility_is_skipped() {
    let a = agent([1.0, 2.0, 3.0], [0.0; 3], [0.0, 6.0, 8.0]);
    let v = solve(&a, &[], &[neighbor([2.0, 2.0, 3.0], [0.0; 3], 0.0)]);
    assert!(length(sub(v, [0.0, 1.8, 2.4])) < 1e-5, "{v:?}");
}

/// Two bodies flying straight at each other lean to opposite sides and miss within the horizon.
#[test]
fn a_head_on_pair_parts_to_opposite_sides() {
    // Each axis with the side the first body takes: on the horizontal, the 2D solver's right.
    for (axis, side) in [
        ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
        ([0.6, 0.0, 0.8], [0.8, 0.0, -0.6]),
        ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
    ] {
        let p = times(axis, 4.0);
        let speed = times(axis, 2.0);
        let back = times(speed, -1.0);
        let va = solve(
            &agent([0.0; 3], speed, speed),
            &[],
            &[neighbor(p, back, 0.5)],
        );
        let vb = solve(
            &agent(p, back, back),
            &[],
            &[neighbor([0.0; 3], speed, 0.5)],
        );
        assert!(finite(va) && finite(vb), "{va:?} {vb:?}");
        assert!(dot(va, side) > 0.1 && dot(vb, side) < -0.1, "{va:?} {vb:?}");
        let miss = closest_approach(p, sub(va, vb), 1.5);
        assert!(miss >= 1.0 - 1e-3, "{axis:?} passes at {miss}");
    }
}

/// Bodies level with the agent give the 2D solver's direction, with no vertical motion.
#[test]
fn in_the_horizontal_plane_it_agrees_with_the_2d_solver() {
    type Body = ([f32; 2], [f32; 2], f32);
    let cases: [([f32; 2], &[Body]); 4] = [
        ([2.0, 0.0], &[([3.0, 0.0], [-1.0, 0.0], 0.5)]),
        ([2.0, 0.3], &[([2.0, 2.0], [0.0, -1.0], 0.5)]),
        ([1.5, 0.2], &[([0.4, 0.3], [0.0, 0.0], 0.5)]),
        (
            [2.0, 0.1],
            &[
                ([2.0, 0.2], [-1.0, 0.0], 1.0),
                ([2.5, 1.0], [-0.5, -0.5], 0.5),
            ],
        ),
    ];
    let lift = |v: [f32; 2]| [v[0], 0.0, v[1]];
    for (preferred, bodies) in cases {
        let flat = AvoidAgent {
            position: [0.0; 2],
            velocity: [1.0, 0.0],
            preferred,
            radius: 0.5,
            max_speed: 3.0,
            horizon_s: 1.5,
            dt: 0.02,
        };
        let near: Vec<_> = bodies
            .iter()
            .map(|&(position, velocity, responsibility)| AvoidNeighbor {
                position,
                velocity,
                radius: 0.5,
                responsibility,
            })
            .collect();
        let far: Vec<_> = bodies
            .iter()
            .map(|&(position, velocity, responsibility)| {
                neighbor(lift(position), lift(velocity), responsibility)
            })
            .collect();
        let expected = lift(avoid_velocity(&flat, &near, &mut Vec::new()));
        let a = agent([0.0; 3], lift(flat.velocity), lift(preferred));
        let v = solve(&a, &[], &far);
        assert!(v[1].abs() < 1e-6, "{v:?}");
        let unit = |a: [f32; 3]| times(a, 1.0 / length(a));
        assert!(
            length(sub(unit(v), unit(expected))) < 1e-2,
            "{v:?} vs {expected:?}"
        );
    }
}

/// When the neighbours cannot all be satisfied, the result is finite and still honours a fixed plane.
#[test]
fn an_infeasible_cluster_stays_finite_and_behind_the_fixed_plane() {
    let a = agent([0.0; 3], [0.0; 3], [1.0, 1.0, 0.5]);
    let ceiling = OrcaPlane {
        point: [0.0; 3],
        normal: [0.0, -1.0, 0.0],
    };
    let (mut planes, mut scratch) = (Vec::new(), Vec::new());
    let v = avoid_velocity_3d(&a, &[ceiling], &cluster(), &mut planes, &mut scratch);
    assert!(planes.iter().any(|p| violation(p, v) > 0.1), "feasible");
    assert!(finite(v), "{v:?}");
    assert!(violation(&ceiling, v) <= 1e-5, "{v:?}");
}

/// Two bodies already overlapping are apart after one step.
#[test]
fn an_overlap_is_resolved_within_one_step() {
    let mut a = agent([0.0; 3], [0.0; 3], [1.0, 0.0, 0.0]);
    a.max_speed = 20.0;
    let p = [0.6, 0.5, 0.2];
    let v = solve(&a, &[], &[neighbor(p, [0.0; 3], 1.0)]);
    let apart = length(sub(p, times(v, a.dt)));
    assert!(apart >= 1.0 - 1e-4, "{apart}");
}

/// What the caller's scratch vectors held before the call has no effect on the result.
#[test]
fn dirty_scratch_does_not_change_the_result() {
    let a = agent([0.0; 3], [0.5, 0.0, 0.0], [1.0, 1.0, 0.5]);
    let junk = OrcaPlane {
        point: [9.0; 3],
        normal: [1.0, 0.0, 0.0],
    };
    let (mut planes, mut scratch) = (vec![junk; 3], vec![junk; 5]);
    let mut run =
        || avoid_velocity_3d(&a, &[], &cluster(), &mut planes, &mut scratch).map(f32::to_bits);
    assert_eq!(run(), run());
    assert_eq!(run(), solve(&a, &[], &cluster()).map(f32::to_bits));
}
