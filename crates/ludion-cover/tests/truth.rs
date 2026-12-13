//! Random scenes, every run checked against the physics world's own queries.

#[allow(dead_code)]
mod common;

use common::{Scene, V, blocks, box_mesh, crowd, distance, length, world_xz};
use ludion_core::rng::DeterministicRng;
use ludion_cover::{CoverConfig, Run, Sample, all_runs};
use ludion_physics::QueryFilter;
use ludion_spatial::Shape;

const SEED: u64 = 0xC0_7E;
/// The view's curved shapes are hulls inscribed about 5 mm inside the true ones, and its fit
/// allows 1 mm of reach.
const INSCRIBED: f32 = 0.005 + ludion_physics::FIT_SLACK;
/// A ray exactly in the plane where two parts meet grazes both.
const NUDGE: f32 = 1e-4;

/// The point of `run` at `s`, `out` from its side.
fn point(run: &Run, s: f32, out: f32, y: f32) -> V {
    let t = if length(run) > 0.0 {
        s / length(run)
    } else {
        0.0
    };
    let p = world_xz(
        run,
        [
            run.a[0] + (run.b[0] - run.a[0]) * t + run.outward[0] * out,
            run.a[1] + (run.b[1] - run.a[1]) * t + run.outward[1] * out,
        ],
    );
    [p[0], y, p[1]]
}

/// What a sample claims, asked of the physics world.
fn holds(scene: &Scene, config: &CoverConfig, run: &Run, sample: &Sample, context: &str) {
    let physics = scene.physics();
    let filter = QueryFilter::new();
    let floor = run.origin[1] + sample.floor;
    let tall = config.height - config.step_height;
    let body = Shape::Capsule {
        half_height: tall * 0.5 - config.radius,
        radius: config.radius - INSCRIBED,
    };
    for margin in [config.join_offset, 2.0 * config.join_offset] {
        let y = floor + config.step_height + tall * 0.5;
        let centre = point(run, sample.s, sample.offset + margin, y);
        let hit = physics
            .overlap(&body, centre, [0.0, 0.0, 0.0, 1.0], &filter)
            .unwrap();
        assert!(hit.is_empty(), "{context}: no room at {centre:?} {hit:?}");
    }
    let above = point(run, sample.s, sample.offset, floor + config.step_height);
    let down = physics
        .ray_cast(above, [0.0, -1.0, 0.0], 1.0, &filter)
        .unwrap();
    let found = down
        .iter()
        .map(|h| above[1] - h.distance)
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        (found - floor).abs() < 0.02,
        "{context}: floor {floor} is {found}"
    );
    let towards = [-run.outward[0], 0.0, -run.outward[1]];
    let far = sample.offset + config.join_offset + config.depth;
    // The first and last heights that miss, of the gap being walked.
    let mut gap: Option<(f32, f32)> = None;
    let mut k = 1;
    while (k as f32) * 0.05 <= sample.height - 0.05 + 1e-4 {
        let y = k as f32 * 0.05;
        let from = point(
            run,
            sample.s + NUDGE,
            sample.offset + config.join_offset,
            floor + y,
        );
        let hit = !physics
            .ray_cast(from, towards, far, &filter)
            .unwrap()
            .is_empty();
        gap = match (hit, gap) {
            (true, _) => None,
            (false, Some((first, _))) => Some((first, y)),
            (false, None) => Some((y, y)),
        };
        if let Some((first, last)) = gap {
            let allowed = if first <= 0.05 {
                config.floor_gap
            } else {
                config.min_opening
            };
            assert!(
                last - first < allowed,
                "{context}: open from {first} to {last} below {}",
                sample.height
            );
        }
        k += 1;
    }
}

/// Whether two samples see the same profile.
fn alike(a: &Sample, b: &Sample) -> bool {
    (a.floor - b.floor).abs() < 1e-3
        && (a.height - b.height).abs() < 1e-3
        && (a.offset - b.offset).abs() < 1e-3
        && a.opening.map(|g| g.top.is_some()) == b.opening.map(|g| g.top.is_some())
}

#[test]
fn r2_every_sample_is_true_of_the_physics_world() {
    let config = CoverConfig::default();
    let mut rng = DeterministicRng::new(SEED);
    let (mut samples, mut between, mut kinds) = (0, 0, [0usize; 5]);
    for case in 0..30 {
        let things = crowd(&mut rng, case);
        let scene = Scene::with_meshes(&things, vec![("blocks", box_mesh(&blocks()))]);
        let runs = all_runs(&scene, &config);
        assert!(!runs.is_empty(), "seed {SEED:#x} case {case}");
        for run in &runs {
            let thing = scene.thing(run.entity);
            let context = format!(
                "seed {SEED:#x} case {case} thing {thing} {:?}",
                things[thing]
            );
            assert!(
                (distance(run.outward, [0.0; 2]) - 1.0).abs() < 1e-4,
                "{context}"
            );
            kinds[match &things[thing].shape {
                Shape::Box { .. } => 0,
                Shape::Cylinder { .. } => 1,
                Shape::Capsule { .. } => 2,
                Shape::Compound { .. } => 3,
                _ => 4,
            }] += 1;
            for sample in &run.samples {
                holds(&scene, &config, run, sample, &context);
                samples += 1;
            }
            for pair in run.samples.windows(2) {
                if alike(&pair[0], &pair[1]) && pair[1].s - pair[0].s > 0.01 {
                    let middle = Sample {
                        s: (pair[0].s + pair[1].s) * 0.5,
                        height: pair[0].height.min(pair[1].height),
                        ..pair[0]
                    };
                    holds(&scene, &config, run, &middle, &context);
                    between += 1;
                }
            }
        }
    }
    assert!(samples > 3000 && between > 2000, "{samples} {between}");
    assert!(kinds.iter().all(|&n| n > 30), "{kinds:?}");
}
