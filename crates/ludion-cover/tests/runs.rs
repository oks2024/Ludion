//! Runs of known scenes, curves, profiles, uneven ground and hollow meshes.

#[allow(dead_code)]
mod common;

use common::{
    Scene, Thing, V, box_mesh, distance, facing, ground, length, of, ramp_along_wall,
    stairs_along_wall, world_xz,
};
use ludion_core::math::{atan2, cos, sin_cos, tan};
use ludion_cover::{CoverConfig, EDGE, End, Run, all_runs};
use ludion_spatial::{CompoundPart, Shape};

const X: [f32; 2] = [1.0, 0.0];
const NX: [f32; 2] = [-1.0, 0.0];
const Z: [f32; 2] = [0.0, 1.0];
const NZ: [f32; 2] = [0.0, -1.0];

fn runs(scene: &Scene) -> Vec<Run> {
    let runs = all_runs(scene, &CoverConfig::default());
    assert!(!runs.is_empty());
    runs
}

/// The stretches of the runs along world `x`, sorted.
fn along_x(runs: &[&Run]) -> Vec<(f32, f32, [End; 2])> {
    let mut spans: Vec<(f32, f32, [End; 2])> = runs
        .iter()
        .map(|r| {
            let (a, b) = (world_xz(r, r.a)[0], world_xz(r, r.b)[0]);
            if a <= b {
                (a, b, r.ends)
            } else {
                (b, a, [r.ends[1], r.ends[0]])
            }
        })
        .collect();
    spans.sort_by(|p, q| p.0.total_cmp(&q.0));
    spans
}

fn close(a: f32, b: f32, within: f32) -> bool {
    (a - b).abs() <= within
}

#[test]
fn r1_a_box_on_a_floor_has_one_run_along_each_side() {
    let scene = Scene::new(&[
        ground(20.0),
        Thing::cuboid([0.0, 0.5, 0.0], [1.0, 0.5, 0.6]),
    ]);
    let runs = runs(&scene);
    assert_eq!(runs.len(), 4, "{runs:#?}");
    for (outward, long) in [(X, 1.2), (NX, 1.2), (Z, 2.0), (NZ, 2.0)] {
        let [run] = facing(&scene, &runs, 1, outward)[..] else {
            panic!("no single run facing {outward:?}");
        };
        assert!(close(length(run), long - 2.0 * EDGE, 1e-4), "{run:?}");
        assert_eq!(run.ends, [End::Corner; 2]);
        for sample in &run.samples {
            assert_eq!((sample.floor, sample.height), (0.0, 1.0));
            assert!(close(sample.offset, 0.4, 1e-4), "{sample:?}");
        }
        // `a` is on the left of a body facing the side.
        let along = [run.b[0] - run.a[0], run.b[1] - run.a[1]];
        assert!(along[0] * outward[1] - along[1] * outward[0] > 0.0);
    }
}

/// A station exactly in the plane where two parts meet must not see between them.
#[test]
fn r1_the_seam_of_two_abutting_parts_splits_no_run() {
    let part = |x: f32| CompoundPart {
        translation: [x, 0.0, 0.0],
        rotation: [0.0; 3],
        shape: Shape::Box {
            half_extents: [0.5, 0.5, 0.15],
        },
    };
    let wall = Shape::Compound {
        parts: vec![part(-0.5), part(0.5)],
    };
    let scene = Scene::new(&[ground(20.0), Thing::new([0.0, 0.5, 0.0], wall)]);
    let runs = runs(&scene);
    for outward in [Z, NZ] {
        let [run] = facing(&scene, &runs, 1, outward)[..] else {
            panic!("{runs:#?}");
        };
        assert!(close(length(run), 2.0 - 2.0 * EDGE, 1e-4), "{run:?}");
    }
}

#[test]
fn r1_an_inner_corner_is_blocked() {
    let scene = Scene::new(&[
        ground(20.0),
        Thing::span([0.0, 0.0, 0.0], [3.0, 1.0, 0.6]),
        Thing::span([0.0, 0.0, 0.6], [0.6, 1.0, 3.0]),
    ]);
    let runs = runs(&scene);
    let [first] = facing(&scene, &runs, 1, Z)[..] else {
        panic!("{runs:#?}");
    };
    // The body stops one radius short of the other box's face at x = 0.6.
    let spans = along_x(&[first]);
    assert!(close(spans[0].0, 1.0, 0.005), "{spans:?}");
    assert_eq!(spans[0].2, [End::Blocked, End::Corner]);
    let [second] = facing(&scene, &runs, 2, X)[..] else {
        panic!("{runs:#?}");
    };
    let near = [second.a, second.b]
        .map(|p| world_xz(second, p)[1])
        .into_iter()
        .fold(f32::INFINITY, f32::min);
    assert!(close(near, 1.0, 0.005), "{second:?}");
    assert!(second.ends.contains(&End::Blocked));
}

#[test]
fn r1_a_side_against_a_wall_has_no_run() {
    let scene = Scene::new(&[
        ground(20.0),
        Thing::cuboid([0.0, 0.5, 0.0], [0.5, 0.5, 0.6]),
        Thing::span([-4.0, 0.0, -2.0], [4.0, 1.0, -0.6]).scenery(),
    ]);
    let runs = runs(&scene);
    assert_eq!(runs.len(), 3, "{runs:#?}");
    assert!(facing(&scene, &runs, 1, NZ).is_empty());
    for outward in [X, NX] {
        let [run] = facing(&scene, &runs, 1, outward)[..] else {
            panic!("{runs:#?}");
        };
        assert!(run.ends.contains(&End::Blocked), "{run:?}");
        let near = [run.a, run.b]
            .map(|p| world_xz(run, p)[1])
            .into_iter()
            .fold(f32::INFINITY, f32::min);
        assert!(close(near, -0.2, 0.005), "{run:?}");
    }
}

#[test]
fn r1_a_platform_edge_is_a_ledge() {
    let scene = Scene::new(&[
        Thing::cuboid([0.0, -3.5, 0.0], [20.0, 0.5, 20.0]).scenery(),
        Thing::span([-10.0, -0.5, -5.0], [0.0, 0.0, 5.0]).scenery(),
        Thing::span([-2.0, 0.0, 0.0], [2.0, 1.0, 0.3]),
    ]);
    let runs = runs(&scene);
    for outward in [Z, NZ] {
        let [run] = facing(&scene, &runs, 2, outward)[..] else {
            panic!("{runs:#?}");
        };
        let [(_, end, ends)] = along_x(&[run])[..] else {
            panic!();
        };
        assert!(close(end, 0.0, 0.0015), "{run:?}");
        assert_eq!(ends[1], End::Ledge);
    }
}

#[test]
fn r1_two_storeys_beside_one_wall_both_have_runs() {
    let scene = Scene::new(&[
        ground(20.0),
        Thing::span([-2.0, 0.0, -0.3], [2.0, 6.0, 0.0]),
        Thing::span([-4.0, 2.8, 0.0], [4.0, 3.0, 3.0]).scenery(),
    ]);
    let runs = runs(&scene);
    let mut floors: Vec<f32> = facing(&scene, &runs, 1, Z)
        .iter()
        .map(|r| {
            assert!(close(length(r), 4.0 - 2.0 * EDGE, 1e-4), "{r:?}");
            r.samples[0].floor + r.origin[1]
        })
        .collect();
    floors.sort_by(f32::total_cmp);
    assert_eq!(floors, [0.0, 3.0], "{runs:#?}");
}

#[test]
fn r1_a_low_step_is_walked_over_and_a_high_one_is_not() {
    for (rise, holds) in [(0.3, true), (0.4, false)] {
        let scene = Scene::new(&[
            ground(20.0),
            Thing::span([-3.0, 0.0, -0.3], [3.0, 2.0, 0.0]),
            Thing::span([0.0, 0.0, 0.0], [4.0, rise, 3.0]).scenery(),
        ]);
        let runs = runs(&scene);
        let spans = along_x(&facing(&scene, &runs, 1, Z));
        let [low, high] = spans[..] else {
            panic!("rise {rise}: {spans:?}");
        };
        assert!(close(high.0, 0.0, 0.0015), "rise {rise}: {spans:?}");
        let hole = high.0 - low.1;
        if holds {
            assert!(hole <= 0.002, "rise {rise}: {spans:?}");
            assert_eq!((low.2[1], high.2[0]), (End::Band, End::Band));
        } else {
            // The higher block is in the way of a body standing just below it.
            assert!(hole > 0.1, "rise {rise}: {spans:?}");
            assert_eq!(low.2[1], End::Blocked, "rise {rise}");
        }
    }
}

#[test]
fn r1_a_box_too_low_to_hide_behind_has_none() {
    let scene = Scene::new(&[
        ground(20.0),
        Thing::cuboid([0.0, 0.3, 0.0], [1.0, 0.3, 0.6]),
        Thing::cuboid([8.0, 0.5, 0.0], [1.0, 0.5, 0.6]),
    ]);
    let runs = runs(&scene);
    assert!(of(&scene, &runs, 1).is_empty(), "{runs:#?}");
    assert_eq!(of(&scene, &runs, 2).len(), 4);
}

/// The runs ordered around a pillar at the origin, walking from `a` to `b`.
fn around(mut runs: Vec<Run>) -> Vec<Run> {
    runs.sort_by(|p, q| {
        atan2(q.outward[1], q.outward[0]).total_cmp(&atan2(p.outward[1], p.outward[0]))
    });
    runs
}

#[test]
fn r3_a_barrel_is_hidden_behind_from_every_side() {
    let barrel = Shape::Cylinder {
        half_height: 0.5,
        radius: 0.3,
    };
    let scene = Scene::new(&[ground(20.0), Thing::new([0.0, 0.5, 0.0], barrel)]);
    let runs = around(runs(&scene));
    assert!((6..=7).contains(&runs.len()), "{}: {runs:#?}", runs.len());
    for (i, run) in runs.iter().enumerate() {
        let next = &runs[(i + 1) % runs.len()];
        let turn = atan2(run.outward[1], run.outward[0]) - atan2(next.outward[1], next.outward[0]);
        let turn = turn.to_degrees().rem_euclid(360.0);
        assert!(turn < 70.0, "{turn}: {runs:#?}");
    }
}

#[test]
fn r3_a_pillar_has_runs_all_around() {
    let pillar = Shape::Cylinder {
        half_height: 1.0,
        radius: 5.0,
    };
    let scene = Scene::new(&[ground(20.0), Thing::new([0.0, 1.0, 0.0], pillar)]);
    let runs = around(runs(&scene));
    assert!(runs.len() > 8);
    for (i, run) in runs.iter().enumerate() {
        let next = &runs[(i + 1) % runs.len()];
        let gap = distance(world_xz(run, run.b), world_xz(next, next.a));
        assert!(gap <= 0.05, "gap {gap} after run {i}: {runs:#?}");
    }
}

#[test]
fn r3_a_lying_cylinder_keeps_its_long_sides_at_any_height() {
    let tank = Shape::Cylinder {
        half_height: 1.5,
        radius: 0.5,
    };
    for k in 0..20 {
        let dy = k as f32 * 0.025;
        let scene = Scene::new(&[
            Thing::cuboid([0.0, dy - 0.5, 0.0], [20.0, 0.5, 20.0]).scenery(),
            Thing::new([0.0, dy + 0.5, 0.0], tank.clone()).turned([0.0, 0.0, 90.0]),
        ]);
        let runs = runs(&scene);
        for outward in [Z, NZ] {
            let long: Vec<f32> = facing(&scene, &runs, 1, outward)
                .iter()
                .map(|r| length(r))
                .collect();
            assert!(
                long.iter().any(|&l| close(l, 3.0, 0.02)),
                "shift {dy} {outward:?}: {long:?}"
            );
        }
    }
}

/// A 6 m wall with a window from `x = -1` to `0.5` between `y = 1` and `2`, as one mesh.
fn windowed() -> Vec<(V, V)> {
    vec![
        ([-3.0, 0.0, -0.3], [3.0, 1.0, 0.0]),
        ([-3.0, 1.0, -0.3], [-1.0, 2.0, 0.0]),
        ([0.5, 1.0, -0.3], [3.0, 2.0, 0.0]),
        ([-3.0, 2.0, -0.3], [3.0, 2.6, 0.0]),
    ]
}

#[test]
fn r4_the_height_under_a_window_is_the_sill() {
    let scene = Scene::with_meshes(
        &[ground(20.0), Thing::mesh([0.0; 3], "wall")],
        vec![("wall", box_mesh(&windowed()))],
    );
    let runs = runs(&scene);
    let [run] = facing(&scene, &runs, 1, Z)[..] else {
        panic!("{runs:#?}");
    };
    assert!(close(length(run), 6.0 - 2.0 * EDGE, 1e-3), "{run:?}");
    let left = world_xz(run, run.a)[0];
    let (mut edges, mut under, mut beside) = (Vec::new(), 0, 0);
    for pair in run.samples.windows(2) {
        if pair[0].height != pair[1].height {
            edges.push((left + pair[0].s, left + pair[1].s));
        }
    }
    for sample in &run.samples {
        let x = left + sample.s;
        let gap = sample.opening.expect("the wall ends below the scan");
        if x > -1.0 && x < 0.5 {
            assert!(close(sample.height, 1.0, 1e-5), "{x}: {sample:?}");
            assert!(close(gap.bottom, 1.0, 1e-5) && close(gap.top.unwrap(), 2.0, 1e-5));
            under += 1;
        } else {
            assert!(close(sample.height, 2.6, 1e-5), "{x}: {sample:?}");
            assert!(gap.top.is_none(), "{x}: {sample:?}");
            beside += 1;
        }
    }
    assert!(under > 3 && beside > 10);
    assert_eq!(edges.len(), 2, "{edges:?}");
    for (edge, (before, after)) in [-1.0, 0.5].into_iter().zip(edges) {
        assert!(
            close(before, edge, 0.002) && close(after, edge, 0.002),
            "{edge}: {before} {after}"
        );
    }
}

#[test]
fn r4_the_gap_under_a_solid_and_the_opening_above_one_have_limits() {
    for (under, runs_expected) in [(0.19, 4), (0.21, 0)] {
        let scene = Scene::new(&[
            ground(20.0),
            Thing::span([-1.0, under, -0.5], [1.0, under + 1.0, 0.5]),
            Thing::cuboid([8.0, 0.5, 0.0], [1.0, 0.5, 0.6]),
        ]);
        let runs = runs(&scene);
        assert_eq!(of(&scene, &runs, 1).len(), runs_expected, "gap {under}");
    }
    for (opening, height) in [(0.29, 2.0), (0.31, 1.0)] {
        let scene = Scene::new(&[
            ground(20.0),
            Thing::span([-1.0, 0.0, -0.5], [1.0, 1.0, 0.5]),
            Thing::span([-1.0, 1.0 + opening, -0.5], [1.0, 2.0, 0.5]).scenery(),
        ]);
        let runs = runs(&scene);
        assert_eq!(runs.len(), 4);
        for sample in runs.iter().flat_map(|r| &r.samples) {
            assert!(
                close(sample.height, height, 1e-5),
                "opening {opening}: {sample:?}"
            );
        }
    }
}

/// Checks that the runs along `+z` of the wall, end to end, cover `x` from -2 to 2 and that the
/// protection ends at `top` everywhere.
fn covers_the_wall(scene: &Scene, top: f32, what: &str) {
    let runs = runs(scene);
    let along = facing(scene, &runs, 1, Z);
    let spans = along_x(&along);
    assert!(spans.len() > 3, "{what}: {spans:?}");
    assert!(close(spans[0].0, -2.0 + EDGE, 1e-4), "{what}: {spans:?}");
    assert!(
        close(spans[spans.len() - 1].1, 2.0 - EDGE, 1e-4),
        "{what}: {spans:?}"
    );
    for pair in spans.windows(2) {
        assert!(pair[1].0 - pair[0].1 <= 0.002, "{what}: {spans:?}");
        assert_eq!(
            (pair[0].2[1], pair[1].2[0]),
            (End::Band, End::Band),
            "{what}: {spans:?}"
        );
    }
    for run in along {
        for sample in &run.samples {
            let reached = run.origin[1] + sample.floor + sample.height;
            assert!(close(reached, top, 1e-3), "{what}: {reached} {sample:?}");
        }
    }
}

#[test]
fn r5_a_wall_along_a_ramp_or_stairs_is_covered_end_to_end() {
    covers_the_wall(&Scene::new(&ramp_along_wall(3.2)), 3.2, "ramp");
    covers_the_wall(&Scene::new(&stairs_along_wall(2.2)), 2.2, "stairs");
}

#[test]
fn r5_a_tilted_face_has_one_standing_line_at_every_slice() {
    let config = CoverConfig::default();
    for degrees in [20.0f32, -20.0] {
        let mut lines = Vec::new();
        for k in 0..10 {
            let dy = k as f32 * 0.05;
            let scene = Scene::new(&[
                Thing::cuboid([0.0, dy - 0.5, 0.0], [20.0, 0.5, 20.0]).scenery(),
                Thing::cuboid([0.0, dy + 1.0, 0.0], [2.0, 1.2, 0.5]).turned([degrees, 0.0, 0.0]),
            ]);
            let runs = runs(&scene);
            let [run] = facing(&scene, &runs, 1, Z)[..] else {
                panic!("tilt {degrees} shift {dy}: {runs:#?}");
            };
            let sample = run.samples[0];
            lines.push(world_xz(run, run.a)[1] + sample.offset);
        }
        // The +z face is `z' = 0.5`, turned about x through the centre, 1 m above the floor.
        let t = degrees.to_radians().abs();
        let face_at_floor = 0.5 / cos(t) + if degrees < 0.0 { 1.0 } else { -1.0 } * tan(t);
        // A face turned by -20 degrees about x looks up; by +20, it overhangs.
        let want = face_at_floor
            + if degrees < 0.0 {
                config.radius * (1.0 - sin_cos(t).0) / cos(t)
            } else {
                config.radius / cos(t) + (config.height - config.radius) * tan(t)
            };
        for line in &lines {
            assert!(close(*line, want, 2e-3), "tilt {degrees}: {want} {lines:?}");
        }
    }
}

/// Where each sample of each run of `thing` has its body's axis.
fn standing(scene: &Scene, runs: &[Run], thing: usize) -> Vec<[f32; 2]> {
    of(scene, runs, thing)
        .iter()
        .flat_map(|run| {
            run.samples.iter().map(|s| {
                let along = length(run);
                let t = if along > 0.0 { s.s / along } else { 0.0 };
                let on = [
                    run.a[0] + (run.b[0] - run.a[0]) * t + run.outward[0] * s.offset,
                    run.a[1] + (run.b[1] - run.a[1]) * t + run.outward[1] * s.offset,
                ];
                world_xz(run, on)
            })
        })
        .collect()
}

#[test]
fn r6_nothing_is_found_inside_a_closed_mesh() {
    let room = box_mesh(&[([-3.0, 0.0, -3.0], [3.0, 3.0, 3.0])]);
    let scene = Scene::with_meshes(
        &[
            ground(20.0),
            Thing::mesh([0.0; 3], "room").scenery(),
            Thing::cuboid([0.0, 0.5, 0.0], [0.5, 0.5, 0.5]),
            Thing::cuboid([3.0, 0.5, 0.0], [1.0, 0.5, 0.5]),
        ],
        vec![("room", room)],
    );
    let runs = runs(&scene);
    assert!(of(&scene, &runs, 2).is_empty(), "{runs:#?}");
    let half_in = standing(&scene, &runs, 3);
    assert!(!half_in.is_empty());
    for p in half_in {
        assert!(p[0].abs() > 3.0 || p[1].abs() > 3.0, "inside: {p:?}");
    }
}

#[test]
fn r6_a_one_sided_sheet_hides_nothing_behind_it() {
    // An L of two quads, the box behind it inside the L's bounds; wound to face away from the box.
    let sheet = ludion_physics::TriangleMesh {
        vertices: vec![
            [-3.0, 0.0, 0.0],
            [3.0, 0.0, 0.0],
            [3.0, 3.0, 0.0],
            [-3.0, 3.0, 0.0],
            [-3.0, 0.0, -4.0],
            [-3.0, 3.0, -4.0],
        ],
        triangles: vec![[0, 1, 2], [0, 2, 3], [4, 0, 3], [4, 3, 5]],
        hash: 6,
        ..Default::default()
    };
    let scene = Scene::with_meshes(
        &[
            ground(20.0),
            Thing::mesh([0.0; 3], "sheet").scenery(),
            Thing::cuboid([0.0, 0.5, -2.0], [0.5, 0.5, 0.5]),
        ],
        vec![("sheet", sheet)],
    );
    let runs = runs(&scene);
    assert_eq!(of(&scene, &runs, 2).len(), 4, "{runs:#?}");
}
