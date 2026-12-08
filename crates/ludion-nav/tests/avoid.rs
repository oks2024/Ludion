//! ORCA unit tests: the pure avoidance rule, no ECS.

use ludion_core::math::{cos, sin};
use ludion_nav::{AvoidAgent, AvoidNeighbor, avoid_velocity};

fn agent(position: [f32; 2], velocity: [f32; 2], preferred: [f32; 2]) -> AvoidAgent {
    AvoidAgent {
        position,
        velocity,
        preferred,
        radius: 0.5,
        max_speed: 1.0,
        horizon_s: 3.0,
        dt: 0.1,
    }
}

fn len(v: [f32; 2]) -> f32 {
    (v[0] * v[0] + v[1] * v[1]).sqrt()
}

#[test]
fn no_neighbors_returns_preferred_clamped() {
    let mut lines = Vec::new();
    let a = agent([0.0, 0.0], [0.0, 0.0], [3.0, 4.0]);
    let v = avoid_velocity(&a, &[], &mut lines);
    assert!(
        (v[0] - 0.6).abs() < 1e-5 && (v[1] - 0.8).abs() < 1e-5,
        "{v:?}"
    );
    let slow = agent([0.0, 0.0], [0.0, 0.0], [0.3, 0.0]);
    assert_eq!(avoid_velocity(&slow, &[], &mut lines), [0.3, 0.0]);
}

#[test]
fn head_on_pair_swaps_sides_without_overlap() {
    let mut lines = Vec::new();
    let dt = 0.1;
    let goals = [[5.0, 0.0], [-5.0, 0.0]];
    let mut pos = [[-5.0f32, 0.0], [5.0, 0.0]];
    let mut vel = [[0.0f32; 2]; 2];
    let mut min_dist = f32::MAX;
    for _ in 0..200 {
        let mut next = [[0.0f32; 2]; 2];
        for i in 0..2 {
            let j = 1 - i;
            let to_goal = [goals[i][0] - pos[i][0], goals[i][1] - pos[i][1]];
            let l = len(to_goal);
            let preferred = if l > 1e-4 {
                [to_goal[0] / l * l.min(1.0), to_goal[1] / l * l.min(1.0)]
            } else {
                [0.0; 2]
            };
            let a = agent(pos[i], vel[i], preferred);
            let n = AvoidNeighbor {
                position: pos[j],
                velocity: vel[j],
                radius: 0.5,
                responsibility: 0.5,
            };
            next[i] = avoid_velocity(&a, &[n], &mut lines);
        }
        vel = next;
        for i in 0..2 {
            pos[i] = [pos[i][0] + vel[i][0] * dt, pos[i][1] + vel[i][1] * dt];
        }
        min_dist = min_dist.min(len([pos[0][0] - pos[1][0], pos[0][1] - pos[1][1]]));
    }
    assert!(min_dist >= 1.0 - 1e-3, "min distance {min_dist}");
    assert!(
        pos[0][0] > 4.0 && pos[1][0] < -4.0,
        "did not swap sides: {pos:?}"
    );
}

#[test]
fn full_responsibility_passes_a_static_neighbor() {
    let mut lines = Vec::new();
    let dt = 0.1;
    let mut pos = [-5.0f32, 0.0];
    let mut vel = [0.0f32; 2];
    let obstacle = [0.0f32, 0.0];
    let mut min_dist = f32::MAX;
    for _ in 0..200 {
        let to_goal = [5.0 - pos[0], -pos[1]];
        let l = len(to_goal).max(1e-4);
        let preferred = [to_goal[0] / l * l.min(1.0), to_goal[1] / l * l.min(1.0)];
        let a = agent(pos, vel, preferred);
        let n = AvoidNeighbor {
            position: obstacle,
            velocity: [0.0; 2],
            radius: 0.5,
            responsibility: 1.0,
        };
        vel = avoid_velocity(&a, &[n], &mut lines);
        pos = [pos[0] + vel[0] * dt, pos[1] + vel[1] * dt];
        min_dist = min_dist.min(len([pos[0] - obstacle[0], pos[1] - obstacle[1]]));
    }
    assert!(min_dist >= 1.0 - 1e-3, "min distance {min_dist}");
    assert!(pos[0] > 4.0, "did not pass: {pos:?}");
}

#[test]
fn zero_responsibility_is_ignored() {
    let mut lines = Vec::new();
    let a = agent([0.0, 0.0], [1.0, 0.0], [1.0, 0.0]);
    let n = AvoidNeighbor {
        position: [1.2, 0.0],
        velocity: [0.0; 2],
        radius: 0.5,
        responsibility: 0.0,
    };
    assert_eq!(avoid_velocity(&a, &[n], &mut lines), [1.0, 0.0]);
}

#[test]
fn deterministic_and_order_independent() {
    let mut lines = Vec::new();
    let a = agent([0.0, 0.0], [1.0, 0.0], [1.0, 0.0]);
    let ns = [
        AvoidNeighbor {
            position: [2.0, 0.4],
            velocity: [-1.0, 0.0],
            radius: 0.5,
            responsibility: 0.5,
        },
        AvoidNeighbor {
            position: [2.5, -0.6],
            velocity: [-0.5, 0.2],
            radius: 0.4,
            responsibility: 1.0,
        },
        AvoidNeighbor {
            position: [-1.0, 1.5],
            velocity: [0.0, -0.5],
            radius: 0.5,
            responsibility: 0.5,
        },
    ];
    let first = avoid_velocity(&a, &ns, &mut lines);
    assert_eq!(first, avoid_velocity(&a, &ns, &mut lines));
    let mut reversed = ns;
    reversed.reverse();
    let second = avoid_velocity(&a, &reversed, &mut lines);
    assert!(
        (first[0] - second[0]).abs() < 1e-5 && (first[1] - second[1]).abs() < 1e-5,
        "{first:?} {second:?}"
    );
}

#[test]
fn deep_overlap_stays_within_max_speed() {
    let a = AvoidAgent {
        position: [0.0, 0.0],
        velocity: [2.4629107, 0.32130337],
        preferred: [-2.551475, 3.0805802],
        radius: 0.4,
        max_speed: 4.0,
        horizon_s: 1.5,
        dt: 1.0 / 60.0,
    };
    let neighbor = |position, velocity, responsibility| AvoidNeighbor {
        position,
        velocity,
        radius: 0.4,
        responsibility,
    };
    let ns = [
        neighbor([0.015288687, 0.014653075], [1.0851846, -0.46965623], 0.5),
        neighbor([-0.0048375176, -0.0067245485], [2.7324271, 0.36365986], 0.5),
        neighbor([0.012840182, 0.01939539], [-3.6564188, 0.44423008], 0.5),
        neighbor([-0.011126763, -0.011173169], [3.2899466, 3.7684789], 0.5),
        neighbor([-0.008273529, 0.01692297], [-1.0983047, -1.9758599], 1.0),
    ];
    let v = avoid_velocity(&a, &ns, &mut Vec::new());
    assert!(len(v) <= 4.0 + 1e-4, "{v:?} is {} m/s", len(v));
}

/// A 64-bit linear congruential generator: the fuzz inputs are the same on every run.
struct Lcg(u64);

impl Lcg {
    /// In `[0, 1]`.
    fn unit(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as f32 / (1u64 << 31) as f32
    }

    fn velocity(&mut self) -> [f32; 2] {
        [self.unit() * 8.0 - 4.0, self.unit() * 8.0 - 4.0]
    }
}

/// Random crowds, most of them overlapping: no result may be longer than `max_speed`.
fn fuzz_speed_bound(trials: u32) {
    let mut rng = Lcg(22);
    let mut lines = Vec::new();
    let mut ns = Vec::new();
    let mut coincident = 0u32;
    for trial in 0..trials {
        let spread = [0.05, 0.5, 2.0, 6.0][trial as usize % 4];
        let count = 1 + ((rng.unit() * 8.0) as usize).min(7);
        ns.clear();
        for _ in 0..count {
            ns.push(AvoidNeighbor {
                position: [(rng.unit() - 0.5) * spread, (rng.unit() - 0.5) * spread],
                velocity: rng.velocity(),
                radius: 0.4,
                responsibility: if rng.unit() < 0.5 { 0.5 } else { 1.0 },
            });
        }
        let velocity = rng.velocity();
        // Degenerate crowds: a neighbour on the agent's own spot at the agent's own velocity, which
        // leaves the overlap case no direction to part along, and one neighbour twice over, which
        // repeats its ORCA line.
        if trial % 5 == 0 {
            ns[0].position = [0.0, 0.0];
            ns[0].velocity = velocity;
            coincident += 1;
        }
        if trial % 7 == 0 {
            ns.push(ns[0]);
        }
        let angle = rng.unit() * std::f32::consts::TAU;
        let a = AvoidAgent {
            position: [0.0, 0.0],
            velocity,
            preferred: [cos(angle) * 4.0, sin(angle) * 4.0],
            radius: 0.4,
            max_speed: 4.0,
            horizon_s: 1.5,
            dt: 1.0 / 60.0,
        };
        let v = avoid_velocity(&a, &ns, &mut lines);
        assert!(
            v[0].is_finite() && v[1].is_finite() && len(v) <= a.max_speed + 1e-4,
            "trial {trial}: {v:?} is {} m/s for {a:?} among {ns:?}",
            len(v)
        );
    }
    assert!(coincident > 0, "no trial reached the same-spot fallback");
}

#[test]
fn a_neighbour_on_the_same_spot_at_the_same_velocity_takes_the_fallback() {
    let velocity = [1.0, 0.5];
    let a = AvoidAgent {
        position: [0.0, 0.0],
        velocity,
        preferred: [0.0, 0.0],
        radius: 0.4,
        max_speed: 4.0,
        horizon_s: 1.5,
        dt: 1.0 / 60.0,
    };
    let n = AvoidNeighbor {
        position: a.position,
        velocity,
        radius: 0.4,
        responsibility: 0.5,
    };
    let v = avoid_velocity(&a, &[n], &mut Vec::new());
    assert!(v[0].is_finite() && v[1].is_finite(), "{v:?}");
    assert!(len(v) <= a.max_speed + 1e-4, "{v:?} is {} m/s", len(v));
    // The fallback parts along +x; the preferred velocity alone would stand still.
    assert!(v[0] > velocity[0], "did not part along +x: {v:?}");
}

#[test]
fn orca_speed_never_exceeds_max_speed() {
    fuzz_speed_bound(200_000);
}

#[test]
#[ignore = "the long run of orca_speed_never_exceeds_max_speed"]
fn orca_speed_never_exceeds_max_speed_long() {
    fuzz_speed_bound(2_000_000);
}
