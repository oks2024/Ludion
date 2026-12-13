//! A side that ends just beyond the last place to stand: the body does not stick out past it.

#[allow(dead_code)]
mod common;

use common::fixtures::front;
use common::{Scene, Thing};
use ludion_core::ids::EntityId;
use ludion_core::math::sin_cos;
use ludion_cover::{CoverConfig, End, Place, PlaceEnd, Run, Sample, Tail, join_runs, places};

const RADIUS: f32 = 0.4;

/// A box from its corners, offering or not.
type Box3 = ([f32; 3], [f32; 3], bool);

/// The wall, from `x = -2` to 2 and 2 m high, its front at `z = 0`.
const WALL: Box3 = ([-2.0, 0.0, -0.3], [2.0, 2.0, 0.0], true);

/// A floor that ends at `x = end`.
fn floor(end: f32) -> Box3 {
    ([-10.0, -1.0, -10.0], [end, 0.0, 10.0], false)
}

/// A box beside the wall, its face at `x = face`, `top` high.
fn beside(face: f32, top: f32) -> Box3 {
    ([face, 0.0, -0.3], [face + 0.6, top, 1.0], false)
}

/// The place in front of the wall, seen along the wall: how far it goes toward the side that is
/// cut short, how far its protection does, and why it ends there. `mirror` puts that side on the
/// left, and `yaw` turns the scene.
struct Seen {
    stop: f32,
    protected: f32,
    end: PlaceEnd,
    place: Place,
}

fn seen(boxes: &[Box3], mirror: bool, yaw: f32) -> Seen {
    let (sin, cos) = sin_cos(yaw.to_radians());
    // Turning about y by `yaw` takes +x to `along` and +z to `out`.
    let (along, out) = ([cos, -sin], [sin, cos]);
    let sign = if mirror { -1.0 } else { 1.0 };
    let things: Vec<Thing> = boxes
        .iter()
        .map(|&(min, max, offers)| {
            let x = (min[0] + max[0]) * 0.5 * sign;
            let z = (min[2] + max[2]) * 0.5;
            let thing = Thing::cuboid(
                [
                    x * along[0] + z * out[0],
                    (min[1] + max[1]) * 0.5,
                    x * along[1] + z * out[1],
                ],
                std::array::from_fn(|i| (max[i] - min[i]) * 0.5),
            )
            .turned([0.0, yaw, 0.0]);
            if offers { thing } else { thing.scenery() }
        })
        .collect();
    let found = places(&Scene::new(&things), &CoverConfig::default());
    let high: Vec<&Place> = front(&found, out)
        .into_iter()
        .filter(|p| p.level == 1)
        .collect();
    assert_eq!(high.len(), 1, "{found:#?}");
    let place = high[0].clone();
    let x = |p: [f32; 3]| (p[0] * along[0] + p[2] * along[1]) * sign;
    let length = x(place.b) - x(place.a);
    let (stop, protected, end) = if mirror {
        // `a` is on the right once mirrored, seen along the unmirrored wall.
        (x(place.a), x(place.a) - place.extent[0], place.ends[0])
    } else {
        let protected = x(place.a) + place.extent[1];
        (x(place.a) + length, protected, place.ends[1])
    };
    Seen {
        stop,
        protected,
        end,
        place,
    }
}

/// The places along the wall's front, `mirror` swapping left and right in the whole scene.
fn in_front(boxes: &[Box3], mirror: bool) -> Vec<Place> {
    let things: Vec<Thing> = boxes
        .iter()
        .map(|&(min, max, offers)| {
            let (x0, x1) = if mirror {
                (-max[0], -min[0])
            } else {
                (min[0], max[0])
            };
            let thing = Thing::span([x0, min[1], min[2]], [x1, max[1], max[2]]);
            if offers { thing } else { thing.scenery() }
        })
        .collect();
    let found = places(&Scene::new(&things), &CoverConfig::default());
    // A box beside the wall has a front of its own, farther out.
    let along_wall = front(&found, [0.0, 1.0])
        .into_iter()
        .filter(|p| p.a[2] < 1.0);
    along_wall.cloned().collect()
}

/// Every way of looking at the same scene.
fn every_way(boxes: &[Box3], check: impl Fn(&Seen, &str)) {
    for mirror in [false, true] {
        for yaw in [0.0f32, 23.0] {
            check(
                &seen(boxes, mirror, yaw),
                &format!("mirror {mirror} yaw {yaw}"),
            );
        }
    }
}

#[track_caller]
fn assert_end(got: &Seen, stop: f32, protected: f32, end: PlaceEnd, what: &str) {
    assert!(
        (got.stop - stop).abs() < 0.02
            && (got.protected - protected).abs() < 0.01
            && got.end == end,
        "{what}: stops at {} protected to {} ({:?}), wanted {stop} and {protected} ({end:?})\n{:#?}",
        got.stop,
        got.protected,
        got.end,
        got.place
    );
}

#[test]
fn a_floor_that_ends_just_short_of_the_wall_leaves_the_body_behind_it() {
    // The floor moved 2 cm; the place must not move by more.
    for end in [2.0, 1.98, 1.8] {
        every_way(&[floor(end), WALL], |got, what| {
            assert_end(
                got,
                2.0 - RADIUS,
                2.0,
                PlaceEnd::Corner,
                &format!("{end} {what}"),
            );
        });
    }
}

#[test]
fn a_floor_that_ends_well_short_of_the_wall_stays_a_ledge() {
    every_way(&[floor(1.5), WALL], |got, what| {
        assert_end(got, 1.5, 1.5 + RADIUS, PlaceEnd::Ledge, what);
    });
}

#[test]
fn a_low_box_beside_the_wall_does_not_protect_past_its_end() {
    // 2.35 leaves a gap of 0.35 m beside the wall, 2.15 one that is closed up to the box.
    for face in [2.35, 2.15, 2.0] {
        every_way(&[floor(10.0), WALL, beside(face, 0.65)], |got, what| {
            assert_end(
                got,
                2.0 - RADIUS,
                2.0,
                PlaceEnd::Corner,
                &format!("{face} {what}"),
            );
        });
    }
}

#[test]
fn a_tall_box_beside_the_wall_protects() {
    // 2.02082 and 2.04419 are met within 0.2 mm by a last station to the left.
    for face in [2.02, 2.02082, 2.04419, 2.15, 2.19] {
        every_way(&[floor(10.0), WALL, beside(face, 2.0)], |got, what| {
            let stop = face - RADIUS;
            assert_end(
                got,
                stop,
                stop + RADIUS,
                PlaceEnd::Blocked,
                &format!("{face} {what}"),
            );
        });
    }
    // Farther than a closed gap, it is seen between the two.
    every_way(&[floor(10.0), WALL, beside(2.35, 2.0)], |got, what| {
        assert_end(got, 2.0 - RADIUS, 2.0, PlaceEnd::Corner, what);
    });
}

#[test]
fn a_tiled_wall_ends_as_one_piece_does() {
    let tile = |from: f32, to: f32| ([from, 0.0, -0.3], [to, 2.0, 0.0], true);
    let tiles = [tile(-2.0, -0.5), tile(-0.5, 0.9), tile(0.9, 2.0)];
    for (extra, stop) in [(floor(1.98), 2.0 - RADIUS), (floor(10.0), 2.0 - RADIUS)] {
        let mut boxes = tiles.to_vec();
        boxes.push(extra);
        if extra.1[0] > 2.0 {
            boxes.push(beside(2.35, 0.65));
        }
        every_way(&boxes, |got, what| {
            assert_end(got, stop, 2.0, PlaceEnd::Corner, what);
        });
    }
}

#[test]
fn a_side_narrow_between_its_stations_is_measured_as_far_as_it_protects() {
    let short = ([-0.3, 0.0, -0.3], [0.3, 2.0, 0.0], true);
    // Stations from -0.3 to the floor's end are under `min_width` apart; the wall is not.
    let got = seen(&[floor(0.05), short], false, 0.0);
    assert!(
        got.place.a[0].abs() < 0.01 && got.place.a == got.place.b,
        "{:#?}",
        got.place
    );
    // The floor ends where the point would have 0.2 m of wall on its left, under a quarter.
    for mirror in [false, true] {
        let found = in_front(&[floor(-0.1), short], mirror);
        assert!(found.is_empty(), "mirror {mirror}: {found:#?}");
    }
}

#[test]
fn a_standing_point_needs_protection_on_both_sides() {
    // The floor ends at -1.89: a body there would stick out 0.29 m past the wall's other end.
    for mirror in [false, true] {
        let found = in_front(&[floor(-1.89), WALL], mirror);
        assert!(found.is_empty(), "mirror {mirror}: {found:#?}");
        // Another 2 cm of floor gives the room, 0.25 m from the end.
        let found = in_front(&[floor(-1.74), WALL], mirror);
        assert_eq!(found.len(), 1, "mirror {mirror}: {found:#?}");
    }
}

#[test]
fn a_refused_high_stretch_leaves_a_low_place() {
    // The same, with 2 m of 1 m wall going on to the left: no high place, one low one.
    let low = ([-4.0, 0.0, -0.3], [-2.0, 1.0, 0.0], true);
    for mirror in [false, true] {
        let found = in_front(&[floor(-1.89), low, WALL], mirror);
        assert_eq!(found.len(), 1, "mirror {mirror}: {found:#?}");
        let place = &found[0];
        let end = if mirror { -place.a[0] } else { place.b[0] };
        assert!(
            place.level == 0 && (end + 1.89).abs() < 0.02,
            "mirror {mirror}: {place:#?}"
        );
    }
}

#[test]
fn the_height_is_the_lowest_of_all_the_extent() {
    let wall = ([-2.0, 0.0, -0.3], [1.9, 1.5, 0.0], true);
    // The wall goes on 0.75 m high past the end of the floor, inside what the side protects.
    let lower = ([1.9, 0.0, -0.3], [2.5, 0.75, 0.0], false);
    for mirror in [false, true] {
        let found = in_front(&[floor(1.7), wall, lower], mirror);
        assert_eq!(found.len(), 1, "mirror {mirror}: {found:#?}");
        let place = &found[0];
        assert!(
            place.level == 0 && (place.height - 0.75).abs() < 0.01,
            "mirror {mirror}: {place:#?}"
        );
    }
}

#[test]
fn a_low_box_at_the_end_of_a_side_does_not_lower_its_height() {
    let wall = ([-2.0, 0.0, -0.3], [2.0, 1.5, 0.0], true);
    // Flush against the wall, and 0.15 m off it.
    for (face, mirror) in [(2.0, false), (2.0, true), (2.15, false), (2.15, true)] {
        let found = in_front(&[floor(10.0), wall, beside(face, 0.75)], mirror);
        assert_eq!(found.len(), 1, "face {face} mirror {mirror}: {found:#?}");
        let place = &found[0];
        assert!(
            (place.height - 1.5).abs() < 0.01,
            "face {face} mirror {mirror}: {place:#?}"
        );
    }
}

/// Two runs made by hand, one group each: a side 3 m long that is 1 m high but for its last `hi`
/// metres, 2 m high, and the 0.15 m of floor left in front of a 2 m side that goes on past a
/// ledge. `mirror` puts the long one on the right.
fn beside_a_neighbour(hi: f32, mirror: bool) -> Vec<Place> {
    let sign = if mirror { -1.0 } else { 1.0 };
    // `at` runs toward the short side; `a` is the smaller `x`.
    let run = |id, at: [f32; 2], profile: &[(f32, f32)], offset, end: End, tail: &[(f32, f32)]| {
        let [from, to] = at.map(|x| x * sign);
        let (a, b) = (from.min(to), from.max(to));
        let mut samples: Vec<Sample> = profile
            .iter()
            .map(|&(x, height)| Sample {
                s: x * sign - a,
                floor: 0.0,
                rise: 0.0,
                offset,
                height,
                opening: None,
            })
            .collect();
        samples.sort_by(|p, q| p.s.total_cmp(&q.s));
        let mut ends = [End::Exposed, end];
        let mut tails = [Vec::new(), Vec::new()];
        tails[1] = tail
            .iter()
            .map(|&(distance, height)| Tail { distance, height })
            .collect();
        if mirror {
            ends.reverse();
            tails.reverse();
        }
        Run {
            entity: EntityId::new(id, 0),
            origin: [0.0; 3],
            a: [a, 0.0],
            b: [b, 0.0],
            outward: [0.0, 1.0],
            samples,
            ends,
            tails,
        }
    };
    let edge = -hi;
    let long = [
        (-3.0, 1.0),
        (-1.5, 1.0),
        (edge - 0.001, 1.0),
        (edge, 2.0),
        (0.0, 2.0),
    ];
    let runs = [
        run(0, [-3.0, 0.0], &long, 0.45, End::Exposed, &[]),
        // Farther out than the long one, so that no line holds both.
        run(
            1,
            [0.0, 0.15],
            &[(0.0, 2.0), (0.075, 2.0), (0.15, 2.0)],
            0.52,
            End::Ledge,
            &[(0.2, 2.0), (0.402, 2.0)],
        ),
    ];
    join_runs(&runs, &CoverConfig::default())
        .into_iter()
        .filter(|p| p.level == 1)
        .collect()
}

#[test]
fn a_neighbour_counts_as_far_as_it_protects() {
    for mirror in [false, true] {
        // 0.15 m of its own and 0.05 m of the neighbour's are short of the 0.25 m a point needs.
        let found = beside_a_neighbour(0.05, mirror);
        assert!(found.is_empty(), "mirror {mirror}: {found:#?}");
        let found = beside_a_neighbour(0.15, mirror);
        assert_eq!(found.len(), 1, "mirror {mirror}: {found:#?}");
    }
}
