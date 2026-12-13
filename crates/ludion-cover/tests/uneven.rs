//! P6 and P9: levels over uneven ground, and the floor under a place.

#[allow(dead_code)]
mod common;

use common::fixtures::{BUMP_SEED, bumps, front, in_order, leaning_corridor, wall_on_bumps};
use common::{Scene, Thing, V, ground, ramp_along_wall, range, stairs_along_wall};
use ludion_core::math::{sin_cos, sqrt, tan};
use ludion_core::rng::DeterministicRng;
use ludion_cover::{CoverConfig, Place, PlaceEnd, all_runs, places};
use ludion_physics::QueryFilter;
use ludion_spatial::Shape;

use PlaceEnd::{Corner, Level};

const Z: [f32; 2] = [0.0, 1.0];
const NZ: [f32; 2] = [0.0, -1.0];

fn near(a: f32, b: f32, within: f32) -> bool {
    (a - b).abs() <= within
}

fn length(p: &Place) -> f32 {
    let d = [p.b[0] - p.a[0], p.b[2] - p.a[2]];
    sqrt(d[0] * d[0] + d[1] * d[1])
}

/// A wall the floor climbs along is high up to where its height passes the threshold, then low.
fn changes_once(scene: &Scene, at: f32, what: &str) {
    let found = places(scene, &CoverConfig::default());
    let [high, low] = in_order(&found, Z)[..] else {
        panic!("{what}: {:#?}", in_order(&found, Z));
    };
    assert_eq!((high.level, low.level), (1, 0), "{what}");
    assert_eq!((high.ends[1], low.ends[0]), (Corner, Level), "{what}");
    assert!(
        near(low.a[0], at, 3e-3),
        "{what}: {} against {at}",
        low.a[0]
    );
    let end = high.b[0] + 0.4;
    assert!(near(end, at, 3e-3), "{what}: {end} against {at}");
    assert!(high.height >= 1.6 && low.height < 1.6, "{what}");
}

#[test]
fn p6_a_wall_along_a_ramp_or_stairs_changes_level_once() {
    // The ramp passes through (0, 1.5) rising 20 degrees; a top of 3.2 is 1.6 over it here.
    let at = 0.1 / tan(20f32.to_radians());
    changes_once(&Scene::new(&ramp_along_wall(3.2)), at, "ramp");
    // The fourth step, at x = 0, leaves 1.45 m of a wall of 2.25.
    changes_once(&Scene::new(&stairs_along_wall(2.25)), 0.0, "stairs");
}

#[test]
fn p6_bumps_change_no_level() {
    let config = CoverConfig::default();
    for (top, level) in [(1.9, 1), (1.7, 1), (1.1, 0)] {
        let scene = wall_on_bumps(top);
        let found = places(&scene, &config);
        let what = format!("seed {BUMP_SEED:#x} top {top}");
        let along = front(&found, Z);
        let [place] = along[..] else {
            panic!("{what}: {along:#?}");
        };
        assert_eq!((place.level, place.ends), (level, [Corner; 2]), "{what}");
        assert!(length(place) > 5.1, "{what}: {place:?}");
        // The lowest the wall stands over the ground along the standing line.
        let physics = scene.physics();
        let lowest = (0..=600)
            .map(|i| {
                let x = -3.0 + 0.01 * i as f32;
                let hits = physics
                    .ray_cast(
                        [x, 0.5, place.a[2]],
                        [0.0, -1.0, 0.0],
                        1.0,
                        &QueryFilter::new(),
                    )
                    .unwrap();
                let floor = hits
                    .iter()
                    .map(|h| 0.5 - h.distance)
                    .fold(f32::NEG_INFINITY, f32::max);
                top - floor
            })
            .fold(f32::INFINITY, f32::min);
        assert!(
            near(place.height, lowest, 0.01),
            "{what}: {} against {lowest}",
            place.height
        );
    }
}

/// The floor under `(x, z)`, asked of the physics world from 0.6 m above `y`.
fn floor_under(scene: &Scene, x: f32, y: f32, z: f32) -> f32 {
    let hits = scene
        .physics()
        .ray_cast([x, y + 0.6, z], [0.0, -1.0, 0.0], 2.0, &QueryFilter::new())
        .unwrap();
    hits.iter()
        .map(|h| y + 0.6 - h.distance)
        .fold(f32::NEG_INFINITY, f32::max)
}

/// `at` against the physics world's own ray at random spots along every place; within 3 mm of a
/// riser either side's height will do.
fn follows_the_floor(scene: &Scene, found: &[Place], risers: &[f32], what: &str) {
    let mut rng = DeterministicRng::new(0xF1_00);
    assert!(!found.is_empty(), "{what}");
    for place in found {
        let long = length(place);
        for i in 0..200 {
            let along = range(&mut rng, 0.0, 1.0) * long;
            let [x, y, z] = place.at(along);
            let true_y = floor_under(scene, x, y, z);
            let riser = risers.iter().any(|r| (x - r).abs() <= 3e-3);
            let beside = [-3e-3f32, 3e-3]
                .iter()
                .any(|d| near(y, floor_under(scene, x + d, y, z), 0.04));
            assert!(
                near(y, true_y, 0.04) || (riser && beside),
                "{what} spot {i} of {place:?}: {y} over {true_y} at {x}"
            );
        }
        for end in [place.a, place.b] {
            let true_y = floor_under(scene, end[0], end[1], end[2]);
            if !risers.iter().any(|r| (end[0] - r).abs() <= 3e-3) {
                assert!(near(end[1], true_y, 5e-3), "{what}: {end:?} over {true_y}");
            }
        }
        assert_eq!(place.at(-0.5).map(f32::to_bits), place.a.map(f32::to_bits));
        assert_eq!(
            place.at(long + 0.5).map(f32::to_bits),
            place.b.map(f32::to_bits)
        );
    }
}

#[test]
fn p9_ramps_and_flat_ground_need_no_points() {
    let config = CoverConfig::default();

    let scene = Scene::new(&ramp_along_wall(3.2));
    let found = places(&scene, &config);
    let row: Vec<Place> = front(&found, Z).into_iter().cloned().collect();
    assert!(row.iter().all(|p| p.floor.is_empty()), "{row:#?}");
    assert_eq!(row.len(), 2);
    follows_the_floor(&scene, &row, &[], "ramp along");

    let flat = places(
        &Scene::new(&[
            ground(20.0),
            Thing::span([-2.0, 0.0, -0.3], [2.0, 2.0, 0.0]),
        ]),
        &config,
    );
    assert!(flat.iter().all(|p| p.floor.is_empty()), "{flat:#?}");

    // Ground that falls 20 degrees away from the wall, through (0, 1) at its front.
    let (sin, cos) = sin_cos(20f32.to_radians());
    let centre = [
        0.0,
        1.0 - 2.0 * tan(20f32.to_radians()) - 0.25 * cos,
        2.0 - 0.25 * sin,
    ];
    let slope = Thing::cuboid(centre, [6.0, 0.25, 2.4])
        .turned([20.0, 0.0, 0.0])
        .scenery();
    let wall = Thing::span([-2.0, -1.0, -0.3], [2.0, 3.0, 0.0]);
    let scene = Scene::new(&[slope, wall]);
    let found = places(&scene, &config);
    let row: Vec<Place> = front(&found, Z).into_iter().cloned().collect();
    assert_eq!(row.len(), 1, "{found:#?}");
    assert!(row[0].floor.is_empty() && row[0].a[1] < 0.9, "{row:#?}");
    follows_the_floor(&scene, &row, &[], "ramp away");
}

#[test]
fn p9_bumpy_ground_and_narrow_treads() {
    let config = CoverConfig::default();
    let scene = wall_on_bumps(1.9);
    let found = places(&scene, &config);
    let row: Vec<Place> = front(&found, Z).into_iter().cloned().collect();
    follows_the_floor(&scene, &row, &[], "bumps");
    assert!(!bumps().triangles.is_empty());

    // Treads of 0.12 m: two risers in one station spacing.
    let mut things = vec![
        ground(20.0),
        Thing::span([-2.0, -1.0, -0.3], [2.0, 3.2, 0.0]),
    ];
    let risers: Vec<f32> = (0..6).map(|i| -0.3 + 0.12 * i as f32).collect();
    for (i, &x) in risers.iter().enumerate() {
        let far = if i == 5 { 3.0 } else { x + 0.12 };
        things.push(Thing::span([x, 0.0, 0.0], [far, 0.1 * (i + 1) as f32, 3.0]).scenery());
    }
    let scene = Scene::new(&things);
    let found = places(&scene, &config);
    let row: Vec<Place> = front(&found, Z).into_iter().cloned().collect();
    assert_eq!(row.len(), 1, "{found:#?}");
    exact_steps(&row[0], &risers, 0.1);
    follows_the_floor(&scene, &row, &risers, "narrow treads");
}

/// `floor` is two points for each riser inside the place, `rise` apart, and `at` on a riser is the
/// upper tread.
fn exact_steps(place: &Place, risers: &[f32], rise: f32) {
    let toward = (place.b[0] - place.a[0]).signum();
    let long = length(place);
    let mut inside: Vec<(f32, usize)> = risers
        .iter()
        .enumerate()
        .map(|(i, &x)| ((x - place.a[0]) * toward, i))
        .filter(|&(along, _)| along > 0.0 && along < long)
        .collect();
    inside.sort_by(|p, q| p.0.total_cmp(&q.0));
    assert!(!inside.is_empty(), "{place:?}");
    assert_eq!(place.floor.len(), 2 * inside.len(), "{place:#?}");
    for (pair, (along, i)) in place.floor.chunks(2).zip(inside) {
        let low = rise * i as f32;
        let high = rise * (i + 1) as f32;
        let (first, second) = if toward > 0.0 {
            (low, high)
        } else {
            (high, low)
        };
        assert!(
            near(pair[0][0], along, 2e-3) && pair[0][0] == pair[1][0],
            "riser {i} at {along}: {pair:?}"
        );
        assert!(
            near(pair[0][1], first, 2e-3) && near(pair[1][1], second, 2e-3),
            "riser {i}: {pair:?} against {first} {second}"
        );
        let on = place.at(pair[0][0])[1];
        assert!(near(on, high, 2e-3), "on riser {i}: {on} against {high}");
        // Just beside it, each side's own tread.
        let beside = [-0.01, 0.01].map(|d: f32| place.at(pair[0][0] + d)[1]);
        assert!(
            near(beside[0], first, 2e-3) && near(beside[1], second, 2e-3),
            "beside riser {i}: {beside:?}"
        );
    }
}

/// The stairs, seen from a wall on each side of them: up one way, down the other.
#[test]
fn p9_a_stair_is_two_points_a_riser_up_and_down() {
    let config = CoverConfig::default();
    let mut things = stairs_along_wall(3.2);
    let facing_back: V = [2.0, 3.2, 3.3];
    things.push(Thing::span([-2.0, -1.0, 3.0], facing_back));
    let scene = Scene::new(&things);
    let found = places(&scene, &config);
    let risers: Vec<f32> = (0..6).map(|i| -1.8 + 0.6 * i as f32).collect();
    for outward in [Z, NZ] {
        // The wall behind has a face each way; take the one over the stairs.
        let row: Vec<Place> = front(&found, outward)
            .into_iter()
            .filter(|p| p.a[2] > 0.0 && p.a[2] < 3.0)
            .cloned()
            .collect();
        assert_eq!(row.len(), 1, "{outward:?}: {found:#?}");
        exact_steps(&row[0], &risers, 0.2);
        follows_the_floor(&scene, &row, &risers, "stairs");
    }
}

/// A leaning face over a climbing floor moves the standing line: every place has to stay where
/// the room was proven, which the wall opposite leaves no more than.
#[test]
fn p7_a_place_stays_in_the_room_that_was_proven() {
    let config = CoverConfig::default();
    let scene = leaning_corridor();
    let runs = all_runs(&scene, &config);
    for run in &runs {
        let offsets = run.samples.iter().map(|s| s.offset);
        let low = offsets.clone().fold(f32::INFINITY, f32::min);
        let high = offsets.fold(f32::NEG_INFINITY, f32::max);
        assert!(high - low <= config.join_offset + 1e-5, "{run:?}");
    }
    let found = places(&scene, &config);
    assert!(!front(&found, Z).is_empty(), "{found:#?}");
    let physics = scene.physics();
    let tall = config.height - config.step_height;
    let body = Shape::Capsule {
        half_height: tall * 0.5 - config.radius,
        radius: config.radius - (0.005 + ludion_physics::FIT_SLACK),
    };
    let mut rng = DeterministicRng::new(0x1E_A2);
    for place in &found {
        for _ in 0..100 {
            let [x, y, z] = place.at(range(&mut rng, 0.0, 1.0) * length(place));
            let centre = [x, y + config.step_height + tall * 0.5, z];
            let hit = physics
                .overlap(&body, centre, [0.0, 0.0, 0.0, 1.0], &QueryFilter::new())
                .unwrap();
            assert!(hit.is_empty(), "no room at {centre:?} of {place:?}");
        }
    }
}

/// Where the offsets move fast, cutting a run for its spread leaves no hole.
#[test]
fn p7_a_run_cut_for_its_spread_goes_on_where_it_stopped() {
    // A face leaning 29 degrees over a floor climbing 25.
    let (sin, cos) = sin_cos(25f32.to_radians());
    let lean = tan(29f32.to_radians());
    let wall = Thing::cuboid(
        [0.0, 1.5, -0.5 / sin_cos(29f32.to_radians()).1 - 1.5 * lean],
        [2.0, 2.0, 0.5],
    )
    .turned([-29.0, 0.0, 0.0]);
    let ramp = Thing::cuboid([0.25 * sin, 1.0 - 0.25 * cos, 0.5], [3.0, 0.25, 2.5])
        .turned([0.0, 0.0, 25.0])
        .scenery();
    let scene = Scene::new(&[ground(20.0), ramp, wall]);
    let runs = all_runs(&scene, &CoverConfig::default());
    let mut front: Vec<_> = runs.iter().filter(|r| r.outward[1] > 0.9).collect();
    front.sort_by(|p, q| (p.origin[0] + p.a[0]).total_cmp(&(q.origin[0] + q.a[0])));
    assert!(front.len() > 8, "{front:#?}");
    // Runs of one slice share the side line.
    let mut joints = 0;
    for pair in front.windows(2) {
        if near(pair[0].a[1], pair[1].a[1], 1e-3) {
            let hole = pair[1].origin[0] + pair[1].a[0] - pair[0].origin[0] - pair[0].b[0];
            assert!(hole < 3e-3, "{hole}: {pair:#?}");
            joints += 1;
        }
    }
    assert!(joints > 5, "{joints}");
}
