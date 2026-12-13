//! Large solids are cut into cells, and the cells' runs fit together.

#[allow(dead_code)]
mod common;

use common::{Scene, Thing, V, box_mesh, distance, ground, world_xz};
use ludion_core::math::sin_cos;
use ludion_core::rng::DeterministicRng;
use ludion_cover::{CoverConfig, CoverWorld, EDGE, End, Run, all_runs, reach, unit_runs, units};
use ludion_spatial::{CompoundPart, Shape};

const SEED: u64 = 0xCE_11;
const HALF: f32 = 25.0;
const THICK: f32 = 0.15;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Box,
    Compound,
    Mesh,
}

/// The wall as boxes about its middle, `x` along it, with a window from `window` if asked.
fn boxes(kind: Kind, window: Option<[f32; 2]>) -> Vec<(V, V)> {
    let span = |x0: f32, x1: f32, y0: f32, y1: f32| ([x0, y0, -THICK], [x1, y1, THICK]);
    match window {
        Some([w0, w1]) => vec![
            span(-HALF, HALF, 0.0, 1.0),
            span(-HALF, w0, 1.0, 1.6),
            span(w1, HALF, 1.0, 1.6),
            span(-HALF, HALF, 1.6, 2.0),
        ],
        None if kind == Kind::Compound => (0..5)
            .map(|i| {
                let x = -HALF + 10.0 * i as f32;
                span(x, x + 10.0, 0.0, 2.0)
            })
            .collect(),
        None => vec![span(-HALF, HALF, 0.0, 2.0)],
    }
}

fn wall(kind: Kind, window: Option<[f32; 2]>, yaw: f32, shift: f32) -> Scene {
    // Turning about y by `yaw` takes +x to (cos, -sin).
    let (sin, cos) = sin_cos(yaw.to_radians());
    let at = [cos * shift, 0.0, -sin * shift];
    let floor = ground(60.0);
    let parts = boxes(kind, window);
    let mut meshes = Vec::new();
    let thing = match kind {
        Kind::Box => Thing::cuboid([at[0], 1.0, at[2]], [HALF, 1.0, THICK]),
        Kind::Compound => {
            let parts = parts
                .iter()
                .map(|&(min, max)| CompoundPart {
                    translation: std::array::from_fn(|i| (min[i] + max[i]) * 0.5),
                    rotation: [0.0; 3],
                    shape: Shape::Box {
                        half_extents: std::array::from_fn(|i| (max[i] - min[i]) * 0.5),
                    },
                })
                .collect();
            Thing::new(at, Shape::Compound { parts })
        }
        Kind::Mesh => {
            meshes.push(("wall", box_mesh(&parts)));
            Thing::mesh(at, "wall")
        }
    };
    Scene::with_meshes(&[floor, thing.turned([0.0, yaw, 0.0])], meshes)
}

/// The runs of one long side against the analytic wall.
fn check(runs: &[Run], side: f32, yaw: f32, shift: f32, window: Option<[f32; 2]>, what: &str) {
    let (sin, cos) = sin_cos(yaw.to_radians());
    let u = [cos, -sin];
    let n = [sin * side, cos * side];
    let along = |p: [f32; 2]| p[0] * u[0] + p[1] * u[1] - shift;
    let mut spans = Vec::new();
    for run in runs.iter().filter(|r| distance(r.outward, n) < 0.05) {
        for p in [run.a, run.b] {
            let p = world_xz(run, p);
            let out = p[0] * n[0] + p[1] * n[1];
            assert!((out - THICK).abs() < 1e-3, "{what}: off the line {out}");
        }
        let (a, b) = (along(world_xz(run, run.a)), along(world_xz(run, run.b)));
        // `a` is on the left of a body facing the wall.
        for sample in &run.samples {
            let t = a + (b - a) * (sample.s / (b - a).abs());
            let floor = run.origin[1] + sample.floor;
            assert!(floor.abs() < 1e-3, "{what}: floor {floor}");
            let inside = window.map(|[w0, w1]| (t - w0).min(w1 - t));
            if inside.is_some_and(|d| d.abs() < 0.002) {
                continue;
            }
            let want = if inside.is_some_and(|d| d > 0.0) {
                1.0
            } else {
                2.0
            };
            assert!(
                (sample.height - want).abs() < 1e-3,
                "{what}: height {} at {t}",
                sample.height
            );
        }
        spans.push(if a < b {
            (a, b, run.ends)
        } else {
            (b, a, [run.ends[1], run.ends[0]])
        });
    }
    spans.sort_by(|p, q| p.0.total_cmp(&q.0));
    assert!(!spans.is_empty(), "{what}");
    let first = spans[0].0;
    let last = spans[spans.len() - 1].1;
    assert!(
        (first - (-HALF + EDGE)).abs() < 1e-3 && (last - (HALF - EDGE)).abs() < 1e-3,
        "{what}: extent {first} {last} {spans:?}"
    );
    let mut cuts = 0;
    for pair in spans.windows(2) {
        let hole = pair[1].0 - pair[0].1;
        match (pair[0].2[1], pair[1].2[0]) {
            (End::Cut, End::Cut) => {
                assert!(hole.abs() <= 1e-3, "{what}: {hole} at a cut {spans:?}");
                cuts += 1;
            }
            // Where two parts of a compound abut and their outlines are not bit for bit joined.
            (End::Corner, End::Corner) => {
                assert!(
                    hole <= 2.0 * EDGE + 1e-3,
                    "{what}: {hole} at a seam {spans:?}"
                );
            }
            ends => panic!("{what}: {ends:?} {spans:?}"),
        }
    }
    assert!(cuts >= 2, "{what}: {spans:?}");
}

#[test]
fn r8_the_cells_of_a_long_wall_fit_together() {
    let config = CoverConfig::default();
    let mut rng = DeterministicRng::new(SEED);
    for case in 0..20 {
        let shift = rng.next_f32() * 32.0 - 16.0;
        for (kind, yaw) in [
            (Kind::Box, 0.0),
            (Kind::Box, 17.0),
            (Kind::Compound, 0.0),
            (Kind::Compound, 17.0),
            (Kind::Mesh, 0.0),
            (Kind::Mesh, 17.0),
        ] {
            // A window over the world's origin, where the cells meet.
            let window = (case % 2 == 0 && kind != Kind::Box).then(|| [-shift - 1.0, -shift + 1.2]);
            let what = format!("seed {SEED:#x} case {case} {kind:?} yaw {yaw} shift {shift}");
            let scene = wall(kind, window, yaw, shift);
            assert!(units(&scene, 1, &config).len() >= 4, "{what}");
            let runs = all_runs(&scene, &config);
            for side in [1.0, -1.0] {
                check(&runs, side, yaw, shift, window, &what);
            }
        }
    }
}

/// A 200 m slab with a block on every tenth metre, all one mesh.
fn relief() -> Vec<(V, V)> {
    let mut rng = DeterministicRng::new(SEED + 1);
    let mut boxes = vec![([-100.0, -0.5, -100.0], [100.0, 0.0, 100.0])];
    for i in -10..10 {
        for j in -10..10 {
            let x = 10.0 * i as f32 + 3.0 + 4.0 * rng.next_f32();
            let z = 10.0 * j as f32 + 3.0 + 4.0 * rng.next_f32();
            let top = 0.8 + 1.2 * rng.next_f32();
            boxes.push(([x - 1.5, 0.0, z - 1.0], [x + 1.5, top, z + 1.0]));
        }
    }
    boxes
}

#[test]
fn r8_a_change_to_the_world_stays_within_its_reach() {
    let config = CoverConfig::default();
    let blocks = relief();
    // Just off the +x side of one block, in its way.
    let (min, max) = blocks[1 + 20 * 13 + 8];
    let added = Thing::span([max[0] + 0.3, 0.0, min[2]], [max[0] + 1.5, 2.0, max[2]]);
    let build = |things: &[Thing]| Scene::with_meshes(things, vec![("relief", box_mesh(&blocks))]);
    let land = Thing::mesh([0.0; 3], "relief");
    let before = build(std::slice::from_ref(&land));
    let after = build(&[land, added.clone().scenery()]);
    let added = after.solids()[1];
    let reach = reach(&config);
    let work = units(&before, 0, &config);
    assert_eq!(work, units(&after, 0, &config));
    assert!(work.len() > 150);
    let (mut missed, mut changed, mut runs) = (0, 0, 0);
    for unit in work {
        let was = unit_runs(&before, unit, &config);
        let now = unit_runs(&after, unit, &config);
        runs += was.len();
        let [x, z] = unit.cell.expect("a large solid");
        let land = after.solids()[0];
        let low = [x as f32 * 16.0, land.min[1], z as f32 * 16.0];
        let high = [low[0] + 16.0, land.max[1], low[2] + 16.0];
        let misses = (0..3).any(|k| {
            let low = low[k].max(land.min[k]) - reach[k];
            let high = high[k].min(land.max[k]) + reach[k];
            added.min[k] > high || added.max[k] < low
        });
        if misses {
            assert_eq!(format!("{was:?}"), format!("{now:?}"), "{unit:?}");
            missed += 1;
        } else if was != now {
            changed += 1;
        }
    }
    assert!(
        missed > 150 && changed >= 1 && runs > 1000,
        "{missed} {changed} {runs}"
    );
}
