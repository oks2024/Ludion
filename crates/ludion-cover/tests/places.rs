//! P1, P7 and P8: a window three ways, random scenes checked against the physics world, and the
//! exact lists of simple things.

#[allow(dead_code)]
mod common;

use common::fixtures::{KINDS, front, in_order, window};
use common::{Scene, Thing, V, blocks, box_mesh, crowd, ground, range};
use ludion_core::math::{sin_cos, sqrt};
use ludion_core::rng::DeterministicRng;
use ludion_cover::{CoverConfig, Place, PlaceEnd, all_runs, places};
use ludion_physics::QueryFilter;
use ludion_spatial::Shape;

use PlaceEnd::{Blocked, Corner, Level, Turn};

const SEED: u64 = 0xC0_7E;
/// As in `truth.rs`: curved shapes are hulls inscribed in the true ones.
const INSCRIBED: f32 = 0.005 + ludion_physics::FIT_SLACK;
const Z: [f32; 2] = [0.0, 1.0];
const NZ: [f32; 2] = [0.0, -1.0];
const X: [f32; 2] = [1.0, 0.0];
const NX: [f32; 2] = [-1.0, 0.0];

fn length(p: &Place) -> f32 {
    let d = [p.b[0] - p.a[0], p.b[2] - p.a[2]];
    sqrt(d[0] * d[0] + d[1] * d[1])
}

fn near(a: f32, b: f32, within: f32) -> bool {
    (a - b).abs() <= within
}

/// Everything but the id and the sources, within `tolerance`.
fn same(p: &Place, q: &Place, tolerance: f32) -> bool {
    let points = (0..3).all(|i| near(p.a[i], q.a[i], tolerance) && near(p.b[i], q.b[i], tolerance));
    points
        && (0..2).all(|i| near(p.facing[i], q.facing[i], 1e-4))
        && (0..2).all(|i| near(p.extent[i], q.extent[i], tolerance))
        && p.level == q.level
        && near(p.height, q.height, tolerance)
        && p.ends == q.ends
        && p.floor.len() == q.floor.len()
        && p.openings.len() == q.openings.len()
        && p.openings.iter().zip(&q.openings).all(|(a, b)| {
            near(a.from, b.from, tolerance)
                && near(a.to, b.to, tolerance)
                && near(a.bottom, b.bottom, tolerance)
                && near(a.top, b.top, tolerance)
        })
}

#[test]
fn p1_a_window_three_ways_gives_the_same_places() {
    let config = CoverConfig::default();
    for (half, yaw, shift) in [
        (3.0f32, 0.0f32, [0.0f32; 3]),
        (3.0, 17.0, [0.0; 3]),
        (3.0, 0.0, [50_000.0, 0.0, -50_000.0]),
        (25.0, 0.0, [0.0; 3]),
        (25.0, 17.0, [0.0; 3]),
    ] {
        let (sin, cos) = sin_cos(yaw.to_radians());
        // Along the wall and out of its front, from where the wall is.
        let along = |p: V| (p[0] - shift[0]) * cos - (p[2] - shift[2]) * sin;
        let out = |p: V| (p[0] - shift[0]) * sin + (p[2] - shift[2]) * cos;
        // What two constructions of one wall may differ by.
        let exact = 2e-3;
        let mut first: Option<Vec<Place>> = None;
        for kind in KINDS {
            let what = format!("{kind:?} half {half} yaw {yaw} shift {shift:?}");
            let found = places(&window(kind, half, yaw, shift), &config);
            assert_eq!(found.len(), 6, "{what}: {found:#?}");
            for face in [1.0f32, -1.0] {
                let outward = [sin * face, cos * face];
                let row = in_order(&found, outward);
                let [left, under, right] = row[..] else {
                    panic!("{what}: {row:#?}");
                };
                assert_eq!((left.level, under.level, right.level), (1, 0, 1), "{what}");
                assert_eq!(left.ends, [Corner; 2], "{what}: {left:?}");
                assert_eq!(under.ends, [Level; 2], "{what}: {under:?}");
                assert_eq!(right.ends, [Corner; 2], "{what}: {right:?}");
                // `a` and `b` along the wall, left to right as this face sees it.
                let want = |x0: f32, x1: f32| if face > 0.0 { [x0, x1] } else { [x1, x0] };
                let (first_high, last_high) = if face > 0.0 {
                    (left, right)
                } else {
                    (right, left)
                };
                for (place, [a, b], tolerance) in [
                    (first_high, want(-half + 0.4, -1.4), 6e-3),
                    (under, want(-1.0, 0.5), 3e-3),
                    (last_high, want(0.9, half - 0.4), 6e-3),
                ] {
                    assert!(
                        near(along(place.a), a, tolerance) && near(along(place.b), b, tolerance),
                        "{what} face {face}: {} {} against {a} {b}",
                        along(place.a),
                        along(place.b)
                    );
                    // One radius and `join_offset` out from the face.
                    let stand = if face > 0.0 { 0.45 } else { -0.7 };
                    assert!(near(out(place.a), stand, 4e-3), "{what}: {place:?}");
                    assert!(place.floor.is_empty(), "{what}: {place:?}");
                }
                let [opening] = under.openings[..] else {
                    panic!("{what}: {under:#?}");
                };
                assert!(
                    near(opening.from, 0.0, 6e-3)
                        && near(opening.to, 1.5, 6e-3)
                        && near(opening.bottom, 1.0, 1e-4)
                        && near(opening.top, 2.0, 1e-4),
                    "{what}: {opening:?}"
                );
                assert!(
                    left.openings.is_empty() && right.openings.is_empty(),
                    "{what}"
                );
                assert!(near(under.height, 1.0, 1e-4) && near(left.height, 2.6, 1e-4));
            }
            match &first {
                None => first = Some(found),
                Some(first) => {
                    for p in &found {
                        assert!(
                            first.iter().any(|q| same(p, q, exact)),
                            "{what}: no twin of {p:#?} in {first:#?}"
                        );
                    }
                }
            }
        }
    }
}

/// Two window tops side by side, under one flat wall top: each opening ends where its own does.
#[test]
fn p1_a_window_whose_top_steps_gives_two_openings() {
    let span = |x0: f32, x1: f32, y0: f32, y1: f32| Thing::span([x0, y0, -0.25], [x1, y1, 0.0]);
    let scene = Scene::new(&[
        ground(20.0),
        span(-3.0, 3.0, 0.0, 1.0),
        span(-3.0, -1.0, 1.0, 2.6),
        span(1.1, 3.0, 1.0, 2.6),
        span(-1.0, 0.1, 2.0, 2.6),
        span(0.1, 1.1, 2.3, 2.6),
    ]);
    let found = places(&scene, &CoverConfig::default());
    let row = in_order(&found, Z);
    let [_, under, _] = row[..] else {
        panic!("{row:#?}");
    };
    let [first, second] = under.openings[..] else {
        panic!("{under:#?}");
    };
    let edge = |along: f32| under.a[0] + along;
    assert!(
        near(edge(first.to), 0.1, 6e-3) && near(edge(second.from), 0.1, 6e-3),
        "{under:#?}"
    );
    assert!(
        near(first.top, 2.0, 1e-4) && near(second.top, 2.3, 1e-4),
        "{under:#?}"
    );
}

// --- P7 -----------------------------------------------------------------------------------------

/// What a place claims at `along`, asked of the physics world.
fn holds(scene: &Scene, config: &CoverConfig, place: &Place, along: f32, context: &str) {
    let physics = scene.physics();
    let filter = QueryFilter::new();
    let [x, y, z] = place.at(along);
    let tall = config.height - config.step_height;
    let body = Shape::Capsule {
        half_height: tall * 0.5 - config.radius,
        radius: config.radius - INSCRIBED,
    };
    let centre = [x, y + config.step_height + tall * 0.5, z];
    let hit = physics
        .overlap(&body, centre, [0.0, 0.0, 0.0, 1.0], &filter)
        .unwrap();
    assert!(hit.is_empty(), "{context}: no room at {centre:?} {hit:?}");
    let towards = [place.facing[0], 0.0, place.facing[1]];
    let side = [-place.facing[1], 0.0, place.facing[0]];
    let hits = |shift: f32, height: f32| {
        // A ray exactly in the plane where two parts meet grazes both.
        let shift = shift + 1e-4;
        let from = [x + side[0] * shift, y + height, z + side[2] * shift];
        !physics
            .ray_cast(from, towards, 3.0, &filter)
            .unwrap()
            .is_empty()
    };
    // A miss that a gap no wider than `join_gap` explains: something within it on both sides.
    let closed = |shift: f32, height: f32| {
        let steps = (config.join_gap / 0.01) as i32;
        let left = (1..=steps).find(|&i| hits(shift - 0.01 * i as f32, height));
        let right = (1..=steps).find(|&i| hits(shift + 0.01 * i as f32, height));
        left.zip(right)
            .is_some_and(|(l, r)| (l + r) as f32 * 0.01 <= config.join_gap + 0.02)
    };
    let mut gap: Option<(f32, f32)> = None;
    let mut k = 1;
    while (k as f32) * 0.05 <= place.height - 0.05 + 1e-4 {
        let height = k as f32 * 0.05;
        let hit = hits(0.0, height) || closed(0.0, height);
        gap = match (hit, gap) {
            (true, _) => None,
            (false, Some((first, _))) => Some((first, height)),
            (false, None) => Some((height, height)),
        };
        if let Some((first, last)) = gap {
            let allowed = if first <= 0.05 {
                config.floor_gap
            } else {
                config.min_opening
            };
            assert!(
                last - first < allowed,
                "{context}: open from {first} to {last} below {} at {:?}",
                place.height,
                [x, y, z]
            );
        }
        k += 1;
    }
    // The body's shoulders are behind the side too, one radius to each way less a centimetre, up
    // to what the level asks. A place narrower than the body leaves its edges out: half of
    // `min_width` to each way is behind it, except toward a `Turn` or `Level` end.
    let narrow = place.extent[1] - place.extent[0] < 2.0 * config.radius - 0.02;
    let reach = if narrow {
        (config.min_width * 0.5).min(config.radius) - 0.01
    } else {
        config.radius - 0.01
    };
    let top = config.levels[place.level].height - config.level_tolerance;
    for (end, shift) in [(0, -reach), (1, reach)] {
        // Neighbours on a curve meet without a margin: plan 03 accepts that the shoulder of a
        // body at a `Turn` end looks past its own straight stretch.
        let past = [along - reach, along + reach - length(place)][end];
        if (narrow && matches!(place.ends[end], Turn | Level))
            || (place.ends[end] == Turn && [past < 0.0, past > 0.0][end])
        {
            continue;
        }
        let mut open = 0.0;
        for k in 1.. {
            let height = k as f32 * 0.05;
            if height > top - 0.05 + 1e-4 {
                break;
            }
            open = if hits(shift, height) || closed(shift, height) {
                0.0
            } else {
                open + 0.05
            };
            let allowed = if height <= config.floor_gap + 1e-4 {
                config.floor_gap
            } else {
                config.min_opening
            };
            assert!(
                open <= allowed + 1e-4,
                "{context}: shoulder {end} at {along} open at {height}"
            );
        }
    }
}

#[test]
fn p7_every_place_is_true_of_the_physics_world() {
    let config = CoverConfig::default();
    let mut rng = DeterministicRng::new(SEED);
    let (mut total, mut long) = (0, 0);
    for case in 0..30 {
        let things = crowd(&mut rng, case);
        let scene = Scene::with_meshes(&things, vec![("blocks", box_mesh(&blocks()))]);
        for run in all_runs(&scene, &config) {
            let offsets = run.samples.iter().map(|s| s.offset);
            let low = offsets.clone().fold(f32::INFINITY, f32::min);
            let high = offsets.fold(f32::NEG_INFINITY, f32::max);
            assert!(
                high - low <= config.join_offset + 1e-5,
                "seed {SEED:#x} case {case}: {run:?}"
            );
        }
        let found = places(&scene, &config);
        assert!(
            found.len() > 5,
            "seed {SEED:#x} case {case}: {}",
            found.len()
        );
        let mut ids: Vec<u64> = found.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), found.len(), "seed {SEED:#x} case {case}: ids");
        for place in &found {
            let long_enough = length(place);
            let context = format!("seed {SEED:#x} case {case} {place:?}");
            let mut spots = vec![0.0, long_enough];
            spots.extend((0..4).map(|_| range(&mut rng, 0.0, 1.0) * long_enough));
            for along in spots {
                holds(&scene, &config, place, along, &context);
            }
            if long_enough > 0.0 {
                long += 1;
                if place.ends[0] == Corner {
                    assert!(place.extent[0] <= -config.radius + 1e-3, "{context}");
                }
                if place.ends[1] == Corner {
                    assert!(
                        place.extent[1] >= long_enough + config.radius - 1e-3,
                        "{context}"
                    );
                }
            }
            total += 1;
        }
    }
    assert!(total > 500 && long > 150, "{total} {long}");
}

// --- P8 -----------------------------------------------------------------------------------------

/// `(out of the side, a, b, ends)` in `[x, z]`.
type Want = ([f32; 2], [f32; 2], [f32; 2], [PlaceEnd; 2]);

#[track_caller]
fn exactly(things: &[Thing], level: usize, wanted: &[Want]) {
    let mut all = vec![ground(20.0)];
    all.extend_from_slice(things);
    let found = places(&Scene::new(&all), &CoverConfig::default());
    assert_eq!(found.len(), wanted.len(), "{found:#?}");
    for &(outward, a, b, ends) in wanted {
        assert!(
            front(&found, outward).iter().any(|p| {
                near(p.a[0], a[0], 6e-3)
                    && near(p.a[2], a[1], 6e-3)
                    && near(p.b[0], b[0], 6e-3)
                    && near(p.b[2], b[1], 6e-3)
                    && p.ends == ends
                    && p.level == level
                    && p.a[1] == 0.0
            }),
            "no {outward:?} {a:?} {b:?} {ends:?} in {found:#?}"
        );
    }
}

const BOTH: [PlaceEnd; 2] = [Corner; 2];

#[test]
fn p8_a_box_an_l_and_a_u() {
    let crate_box = Thing::cuboid([0.0, 0.5, 0.0], [1.0, 0.5, 0.6]);
    exactly(
        &[crate_box],
        0,
        &[
            (Z, [-0.6, 1.05], [0.6, 1.05], BOTH),
            (NZ, [0.6, -1.05], [-0.6, -1.05], BOTH),
            (X, [1.45, 0.2], [1.45, -0.2], BOTH),
            (NX, [-1.45, -0.2], [-1.45, 0.2], BOTH),
        ],
    );

    let l = [
        Thing::span([0.0, 0.0, 0.0], [3.0, 1.0, 0.6]),
        Thing::span([0.0, 0.0, 0.6], [0.6, 1.0, 3.0]),
    ];
    exactly(
        &l,
        0,
        &[
            (NZ, [2.6, -0.45], [0.4, -0.45], BOTH),
            (NX, [-0.45, 0.4], [-0.45, 2.6], BOTH),
            // The arms' tips are 0.6 m wide: a point each.
            (X, [3.45, 0.3], [3.45, 0.3], BOTH),
            (Z, [0.3, 3.45], [0.3, 3.45], BOTH),
            (Z, [1.0, 1.05], [2.6, 1.05], [Blocked, Corner]),
            (X, [1.05, 2.6], [1.05, 1.0], [Corner, Blocked]),
        ],
    );

    let u = [
        Thing::span([0.0, 0.0, 0.0], [3.0, 1.0, 0.6]),
        Thing::span([0.0, 0.0, 0.6], [0.6, 1.0, 2.4]),
        Thing::span([2.4, 0.0, 0.6], [3.0, 1.0, 2.4]),
    ];
    exactly(
        &u,
        0,
        &[
            (NZ, [2.6, -0.45], [0.4, -0.45], BOTH),
            (NX, [-0.45, 0.4], [-0.45, 2.0], BOTH),
            (X, [3.45, 2.0], [3.45, 0.4], BOTH),
            (Z, [0.3, 2.85], [0.3, 2.85], BOTH),
            (Z, [2.7, 2.85], [2.7, 2.85], BOTH),
            (Z, [1.0, 1.05], [2.0, 1.05], [Blocked; 2]),
            (X, [1.05, 2.0], [1.05, 1.0], [Corner, Blocked]),
            (NX, [1.95, 1.0], [1.95, 2.0], [Blocked, Corner]),
        ],
    );
}

#[test]
fn p8_a_column_and_the_narrowest_boxes() {
    let column: Vec<Thing> = (0..3)
        .map(|i| Thing::cuboid([0.0, 0.3 + 0.6 * i as f32, 0.0], [0.3, 0.3, 0.3]))
        .collect();
    exactly(
        &column,
        1,
        &[
            (Z, [0.0, 0.75], [0.0, 0.75], BOTH),
            (NZ, [0.0, -0.75], [0.0, -0.75], BOTH),
            (X, [0.75, 0.0], [0.75, 0.0], BOTH),
            (NX, [-0.75, 0.0], [-0.75, 0.0], BOTH),
        ],
    );

    // Too narrow on `±z`, wide enough on `±x`.
    exactly(
        &[Thing::cuboid([0.0, 0.5, 0.0], [0.225, 0.5, 0.6])],
        0,
        &[
            (X, [0.675, 0.2], [0.675, -0.2], BOTH),
            (NX, [-0.675, -0.2], [-0.675, 0.2], BOTH),
        ],
    );
    exactly(
        &[Thing::cuboid([0.0, 0.5, 0.0], [0.275, 0.5, 0.6])],
        0,
        &[
            (Z, [0.0, 1.05], [0.0, 1.05], BOTH),
            (NZ, [0.0, -1.05], [0.0, -1.05], BOTH),
            (X, [0.725, 0.2], [0.725, -0.2], BOTH),
            (NX, [-0.725, -0.2], [-0.725, 0.2], BOTH),
        ],
    );
}

/// Places around the origin, clockwise seen from above, which is `a` to `b`.
fn around(mut found: Vec<Place>) -> Vec<Place> {
    let angle = |p: &Place| ludion_core::math::atan2(-p.facing[1], -p.facing[0]);
    found.sort_by(|p, q| angle(q).total_cmp(&angle(p)));
    found
}

#[test]
fn p8_a_barrel_and_a_round_tower() {
    let config = CoverConfig::default();
    let barrel = Shape::Cylinder {
        half_height: 0.5,
        radius: 0.3,
    };
    let scene = Scene::new(&[ground(20.0), Thing::new([0.0, 0.5, 0.0], barrel)]);
    let found = places(&scene, &config);
    assert!((6..=7).contains(&found.len()), "{found:#?}");
    for place in &found {
        assert_eq!(place.a, place.b, "{place:?}");
        assert_eq!(place.ends, BOTH, "{place:?}");
    }

    let tower = Shape::Cylinder {
        half_height: 1.0,
        radius: 5.0,
    };
    let scene = Scene::new(&[ground(20.0), Thing::new([0.0, 1.0, 0.0], tower)]);
    let found = around(places(&scene, &config));
    assert!(found.len() > 8, "{found:#?}");
    for (i, place) in found.iter().enumerate() {
        let next = &found[(i + 1) % found.len()];
        let gap = [next.a[0] - place.b[0], next.a[2] - place.b[2]];
        let gap = sqrt(gap[0] * gap[0] + gap[1] * gap[1]);
        assert!(gap < 0.2, "{gap} after {i}: {found:#?}");
        assert_eq!(place.ends, [Turn; 2], "{found:#?}");
    }
}
