//! The swept step at ±50 km: hits on thin targets, thread-count identity, and the speed under which
//! a shot no longer moves. Each case is compared with the same setup at the origin, positions taken
//! relative to the place in f64.

mod common;

use common::*;
use ludion_core::par;
use ludion_physics::PhysicsWorld;
use ludion_projectiles::{ProjectileDesc, ProjectilePool, Response, StepEvents, step};
use ludion_spatial::spatial3d::{Handle, Index3d};

/// The origin first: every row is compared with it.
const PLACES: [[f32; 3]; 9] = [
    [0.0, 0.0, 0.0],
    [49_999.713, 0.0, 0.0],
    [-49_999.713, 0.0, 0.0],
    [0.0, 49_999.713, 0.0],
    [0.0, -49_999.713, 0.0],
    [0.0, 0.0, 49_999.713],
    [0.0, 0.0, -49_999.713],
    [49_999.713, 10_000.37, -49_999.713],
    [-49_152.0, -10_000.37, 49_152.0],
];

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// `p - base` in f64, exact for f32 inputs.
fn rel(p: [f32; 3], base: [f32; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| f64::from(p[i]) - f64::from(base[i]))
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3)
        .map(|i| (a[i] - b[i]) * (a[i] - b[i]))
        .sum::<f64>()
        .sqrt()
}

/// One shot's first hit point relative to `base`, or `None` within a second.
fn shoot(
    physics: &PhysicsWorld,
    index: &Index3d,
    base: [f32; 3],
    desc: ProjectileDesc,
) -> Option<[f64; 3]> {
    let mut cfg = config(physics);
    cfg.targets = 1;
    let mut pool = ProjectilePool::with_capacity(2);
    pool.spawn(desc).unwrap();
    let mut events = StepEvents::with_capacity(4, 4);
    for _ in 0..60 {
        step(&mut pool, DT, physics, index, &cfg, &mut events);
        if let Some(hit) = events.hits.first() {
            return Some(rel(hit.point, base));
        }
    }
    None
}

/// Offsets of a shot from the line through the target's centre; the target's radius is 0.1.
const OFFSETS: [f32; 12] = [
    0.0, 0.05, 0.09, 0.095, 0.098, 0.099, 0.101, 0.102, 0.105, 0.11, 0.15, 0.3,
];

/// A 1 m physics wall and a 0.1 m-radius index sphere, both 20 m down range.
#[test]
fn swept_shots_hit_thin_targets_at_every_place() {
    for speed in [50.0f32, 1000.0] {
        let mut origin: Option<Vec<Option<[f64; 3]>>> = None;
        for base in PLACES {
            let wall = add(base, [20.0, 5.0, 0.0]);
            let (world, _) = box_world(&[(wall, [0.5, 2.0, 2.0])]);
            let physics = physics_ref(&world);
            let centre = add(base, [20.0, 0.0, 0.0]);
            let index = index_of(&[sphere(Handle::slot(1, 0), centre, 0.1, 1)]);

            let mut wall_error = 0.0f64;
            for i in 0..20 {
                let i = i as f32;
                let from = add(base, [0.0137 * i, 3.5 + 0.151 * i, 0.01 * i]);
                let desc = ProjectileDesc::new(from, [speed, 0.0, 0.0]);
                let point = shoot(physics, &index, base, desc)
                    .unwrap_or_else(|| panic!("{base:?} {speed} m/s: missed the wall, shot {i}"));
                let at = rel(from, base);
                let want = [rel(wall, base)[0] - 0.5, at[1], at[2]];
                wall_error = wall_error.max(dist(point, want));
            }

            let mut hits = Vec::new();
            let mut target_error = 0.0f64;
            for dy in OFFSETS {
                for sign in [-1.0f32, 1.0] {
                    let from = add(base, [0.0, sign * dy, 0.0]);
                    let desc = ProjectileDesc::new(from, [speed, 0.0, 0.0]);
                    let got = shoot(physics, &index, base, desc);
                    // The truth comes from the stored positions, which rounding may have moved.
                    let off = (f64::from(from[1]) - f64::from(centre[1])).abs();
                    assert_eq!(
                        got.is_some(),
                        off < f64::from(0.1f32),
                        "{base:?} {speed} m/s: offset {off}"
                    );
                    if let Some(point) = got {
                        let (c, r) = (rel(centre, base), f64::from(0.1f32));
                        let y = rel(from, base)[1];
                        let want = [c[0] - (r * r - off * off).sqrt(), y, c[2]];
                        target_error = target_error.max(dist(point, want));
                    }
                    hits.push(got);
                }
            }
            let reference = origin.get_or_insert_with(|| hits.clone());
            let apart = hits
                .iter()
                .zip(reference.iter())
                .filter_map(|(a, b)| Some(dist((*a)?, (*b)?)))
                .fold(0.0, f64::max);
            println!(
                "{base:?} | {speed} m/s | wall point {:.3} mm | target point {:.3} mm, vs origin {:.3} mm",
                wall_error * 1000.0,
                target_error * 1000.0,
                apart * 1000.0
            );
            assert!(
                wall_error <= 0.004,
                "{base:?}: wall point off by {wall_error}"
            );
            assert!(
                target_error <= 0.004,
                "{base:?}: target point off by {target_error}"
            );
        }
    }
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (self.next() % 10_000) as f32 / 10_000.0 * (hi - lo)
    }
}

fn desc(base: [f32; 3], rng: &mut Lcg) -> ProjectileDesc {
    let at = [
        rng.range(0.0, 60.0),
        rng.range(0.5, 6.0),
        rng.range(0.0, 60.0),
    ];
    let velocity = [
        rng.range(-40.0, 40.0),
        rng.range(-5.0, 5.0),
        rng.range(-40.0, 40.0),
    ];
    let mut d = ProjectileDesc::new(add(base, at), velocity);
    d.gravity_scale = rng.range(0.0, 1.0);
    d.drag = rng.range(0.0, 0.2);
    d.radius = if rng.next().is_multiple_of(2) {
        0.0
    } else {
        0.1
    };
    d.lifetime = rng.range(0.2, 2.0);
    d.tag = rng.next();
    d.response = match rng.next() % 4 {
        0 => Response::Despawn,
        1 => Response::Reflect {
            restitution: 0.75,
            max_bounces: 3,
        },
        2 => Response::Pierce { max: 3 },
        _ => Response::Stop,
    };
    d
}

/// 30 ticks of 2,000 shots among boxes and index spheres at `base`, with despawn and respawn: the
/// pool digest of every tick and the bits of every event.
fn trace(base: [f32; 3]) -> (Vec<u64>, Vec<u32>) {
    let grid = || (0..5u32).flat_map(|i| (0..5u32).map(move |j| (i, j)));
    let boxes: Vec<_> = grid()
        .map(|(i, j)| {
            let at = [6.0 + 12.0 * i as f32, 3.0, 6.0 + 12.0 * j as f32];
            (add(base, at), [1.5, 3.0, 1.5])
        })
        .collect();
    let (world, _) = box_world(&boxes);
    let physics = physics_ref(&world);
    let items: Vec<_> = grid()
        .map(|(i, j)| {
            let at = add(base, [12.0 * i as f32, 2.0, 12.0 * j as f32]);
            sphere(Handle::slot(10_000 + i * 5 + j, 0), at, 1.25, 1)
        })
        .collect();
    let index = index_of(&items);
    let mut cfg = config(physics);
    cfg.gravity = [0.0, -9.8, 0.0];
    cfg.targets = 1;

    let mut rng = Lcg(7);
    let mut pool = ProjectilePool::with_capacity(2_600);
    for _ in 0..2_000 {
        pool.spawn(desc(base, &mut rng)).unwrap();
    }
    let mut events = StepEvents::with_capacity(8_192, 2_600);
    let (mut digests, mut bits) = (Vec::new(), Vec::new());
    for _ in 0..30 {
        step(&mut pool, DT, physics, &index, &cfg, &mut events);
        for h in &events.hits {
            bits.extend([h.id.index, h.id.generation, h.handle.index]);
            bits.extend(h.point.map(f32::to_bits));
            bits.extend(h.normal.map(f32::to_bits));
            bits.extend(h.velocity.map(f32::to_bits));
            bits.extend([h.t.to_bits(), h.tag, h.outcome as u32]);
        }
        for e in &events.expired {
            bits.extend([e.id.index, e.id.generation, e.tag]);
            bits.extend(e.position.map(f32::to_bits));
        }
        let ids: Vec<_> = pool.ids().collect();
        for id in ids.iter().step_by(7) {
            pool.despawn(*id);
        }
        for _ in 0..40 {
            let _ = pool.spawn(desc(base, &mut rng));
        }
        digests.push(pool.digest());
    }
    (digests, bits)
}

#[test]
fn digest_and_events_are_identical_at_any_thread_count_at_50_km() {
    for base in [PLACES[0], PLACES[3], PLACES[7]] {
        let one = par::with_threads(1, || trace(base));
        println!("{base:?}: {} event words", one.1.len());
        assert!(one.1.len() > 5_000, "{base:?}: too few events");
        for n in [2, 8] {
            assert!(
                par::with_threads(n, || trace(base)) == one,
                "{base:?}: {n} threads diverge"
            );
        }
    }
}

const SPEEDS: [f32; 6] = [0.1, 0.5, 1.0, 1.2, 3.0, 50.0];

/// A shot's step is a whole tick, so at 50 km one slower than 0.12 m/s rounds away and one from
/// 1.2 m/s up keeps its speed within 10 %. `--nocapture` prints every row.
#[test]
fn slow_flight_has_a_threshold_at_50_km() {
    println!("place | axis | speed error % at {SPEEDS:?} m/s over 10 s");
    for base in PLACES {
        let axis = (0..3).fold(0, |best, i| {
            if base[i].abs() > base[best].abs() {
                i
            } else {
                best
            }
        });
        let out_there = base[axis].abs() > 32_768.0;
        let physics = empty_physics();
        let cfg = config(&physics);
        let index = Index3d::new();
        let errors = SPEEDS.map(|v| {
            let mut velocity = [0.0; 3];
            velocity[axis] = v;
            let mut desc = ProjectileDesc::new(base, velocity);
            desc.lifetime = 100.0;
            let mut pool = ProjectilePool::with_capacity(2);
            let id = pool.spawn(desc).unwrap();
            let mut events = StepEvents::with_capacity(4, 4);
            for _ in 0..600 {
                step(&mut pool, DT, &physics, &index, &cfg, &mut events);
            }
            let moved = f64::from(pool.position(id).unwrap()[axis]) - f64::from(base[axis]);
            let asked = f64::from(v) * 10.0;
            (moved - asked) / asked * 100.0
        });
        let cells = errors.map(|e| format!("{e:+.1}"));
        println!("{base:?} | {axis} | {}", cells.join(" "));
        for (v, error) in SPEEDS.into_iter().zip(errors) {
            if !out_there || v >= 1.2 {
                assert!(error.abs() <= 10.0, "{base:?} {v} m/s: {error} %");
            } else if v <= 0.1 {
                assert!(error <= -99.0, "{base:?} {v} m/s moved: {error} %");
            }
        }
    }
}
