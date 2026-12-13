//! What a body can do from a place.

#[allow(dead_code)]
mod common;

use common::fixtures::{
    KINDS, Kind, THICK, front, in_order, tiling, wall_of, walls_on_terrain, window_with,
};
use common::{
    Scene, Thing, V, blocks, box_mesh, crowd, ground, mixed_scene, mixed_things, ramp_along_wall,
    range, stairs_along_wall,
};
use ludion_core::math::{sin_cos, sqrt, tan};
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_cover::{
    CoverConfig, CoverSolid, CoverWorld, Moves, Place, Vault, moves_reach, place_moves, places,
};
use ludion_physics::QueryFilter;
use ludion_spatial::Shape;

const SEED: u64 = 0xC0_7E;
/// As in `truth.rs`: curved shapes are hulls inscribed in the true ones.
const INSCRIBED: f32 = 0.005 + ludion_physics::FIT_SLACK;
const Z: [f32; 2] = [0.0, 1.0];
const NZ: [f32; 2] = [0.0, -1.0];

fn near(a: f32, b: f32, within: f32) -> bool {
    (a - b).abs() <= within
}

/// The places of a scene, which there are.
fn found(scene: &Scene, config: &CoverConfig) -> Vec<Place> {
    let found = places(scene, config);
    assert!(!found.is_empty());
    found
}

/// The one place whose side faces `outward`.
#[track_caller]
fn one(found: &[Place], outward: [f32; 2]) -> &Place {
    let row = front(found, outward);
    let [place] = row[..] else {
        panic!("{outward:?}: {row:#?}");
    };
    place
}

/// The things of a scene on a flat floor, and the place facing `+z` among them.
#[track_caller]
fn front_of(things: &[Thing], config: &CoverConfig) -> Place {
    let mut all = vec![ground(30.0)];
    all.extend_from_slice(things);
    one(&found(&Scene::new(&all), config), Z).clone()
}

/// A wall from `x = -2` to `2` with its front face at `z = 0`.
fn wall(top: f32, thick: f32) -> Thing {
    Thing::span([-2.0, 0.0, -thick], [2.0, top, 0.0])
}

/// The things each place names, the wall's four first: `window_with` puts `extra` after them.
fn named(scene: &Scene, found: &[&Place]) -> Vec<Vec<usize>> {
    found
        .iter()
        .map(|p| p.sources.iter().map(|&e| scene.thing(e)).collect())
        .collect()
}

#[test]
fn m0_a_place_names_only_what_lies_along_it() {
    let config = CoverConfig::default();
    // A sheet 3 cm thick flush behind the wall, under the sill: its run is absorbed.
    let sheet = |x0: f32, x1: f32| Thing::span([x0, 0.0, -0.28], [x1, 1.0, -0.25]);
    for (x0, x1, want) in [
        (-2.6, -1.4, [vec![1, 2], vec![1], vec![1]]),
        (-2.0, 1.5, [vec![1, 2], vec![1, 2], vec![1, 2]]),
    ] {
        // The row from x = -3 to 3: this face sees it right to left.
        let scene = window_with(
            Kind::Compound,
            3.0,
            0.0,
            [0.0; 3],
            [1.0, 2.0],
            &[sheet(x0, x1)],
        );
        let found = places(&scene, &config);
        let mut row = in_order(&found, NZ);
        row.reverse();
        let levels: Vec<usize> = row.iter().map(|p| p.level).collect();
        assert_eq!(levels, [1, 0, 1], "{row:#?}");
        assert_eq!(named(&scene, &row), want, "sheet {x0} to {x1}: {row:#?}");
    }
}

// --- M1 -----------------------------------------------------------------------------------------

#[test]
fn m1_a_low_crate() {
    let config = CoverConfig::default();
    let place = front_of(&[Thing::span([-1.0, 0.0, -0.3], [1.0, 1.0, 0.3])], &config);
    let moves = &place.moves;
    assert_eq!((moves.lean, moves.step_out), ([true; 2], [true; 2]));
    let [[from, to]] = moves.over[..] else {
        panic!("{moves:#?}");
    };
    assert!(from == 0.0 && near(to, 1.2, 1e-3), "{moves:#?}");
    let [vault] = &moves.vaults[..] else {
        panic!("{moves:#?}");
    };
    let [first, .., last] = vault.points[..] else {
        panic!("{moves:#?}");
    };
    assert!(
        first.along == 0.0 && near(last.along, 1.2, 1e-3),
        "{moves:#?}"
    );
    for point in &vault.points {
        // The body's back `join_offset` behind the far face, to the 1 cm the landing is found to.
        let [x, y, z] = point.landing;
        assert!(
            near(x, -0.6 + point.along, 1e-3) && near(y, 0.0, 1e-4),
            "{moves:#?}"
        );
        assert!(
            (-0.762..=-0.748).contains(&z) && near(point.top, 1.0, 1e-4),
            "{moves:#?}"
        );
    }
    let middle = vault.landing(0.6).expect("inside");
    assert!(near(middle[0], 0.0, 1e-3), "{middle:?}");
    assert_eq!(vault.landing(1.3), None);
}

#[test]
fn m1_a_pillar_a_corner_a_platform_and_a_post() {
    let config = CoverConfig::default();

    let pillar = front_of(&[Thing::span([-0.5, 0.0, -0.5], [0.5, 3.0, 0.5])], &config);
    assert_eq!(pillar.moves.lean, [true; 2], "{pillar:#?}");
    assert_eq!(pillar.moves.step_out, [true; 2], "{pillar:#?}");
    assert!(pillar.moves.over.is_empty() && pillar.moves.vaults.is_empty());

    // Along the arm that runs from `x = 0` to 3, the other arm blocks the end at `a`.
    let l = [
        ground(30.0),
        Thing::span([0.0, 0.0, 0.0], [3.0, 1.0, 0.6]),
        Thing::span([0.0, 0.0, 0.6], [0.6, 1.0, 3.0]),
    ];
    let all = found(&Scene::new(&l), &config);
    let inner = front(&all, Z)
        .into_iter()
        .find(|p| p.a[2] < 2.0)
        .expect("the inner side");
    assert_eq!(inner.moves.lean, [false, true], "{inner:#?}");
    assert_eq!(inner.moves.step_out, [false, true], "{inner:#?}");

    let platform = [
        Thing::span([-10.0, -0.5, -10.0], [1.2, 0.0, 10.0]).scenery(),
        Thing::span([-1.0, 0.0, -0.3], [1.0, 1.0, 0.3]),
    ];
    let all = found(&Scene::new(&platform), &config);
    let place = one(&all, Z);
    assert_eq!(place.moves.lean, [true; 2], "{place:#?}");
    assert_eq!(place.moves.step_out, [true, false], "{place:#?}");

    // 2 cm under 0.3 m: a window the least wide would end in the post.
    let post = Thing::span([2.28, 0.0, -0.25], [2.58, 1.0, 0.0]);
    let place = front_of(&[wall(1.0, 0.25), post], &config);
    assert_eq!(place.moves.lean, [true, false], "{place:#?}");
    assert_eq!(place.moves.step_out, [true, false], "{place:#?}");
}

// --- M2 -----------------------------------------------------------------------------------------

/// A vault's numbers along and across a wall turned by `yaw` and moved by `shift`: for its ends
/// and its middle, `[along the wall, height, out of its front, top]`.
fn in_wall(vault: &Vault, yaw: f32, shift: V) -> Vec<[f32; 4]> {
    let (sin, cos) = sin_cos(yaw.to_radians());
    let (first, last) = (vault.points[0], vault.points[vault.points.len() - 1]);
    [first.along, (first.along + last.along) * 0.5, last.along]
        .into_iter()
        .map(|along| {
            let p = vault.landing(along).expect("inside");
            let [x, z] = [p[0] - shift[0], p[2] - shift[2]];
            [x * cos - z * sin, p[1], x * sin + z * cos, first.top]
        })
        .collect()
}

/// The flags of `moves`.
fn flags(moves: &Moves) -> ([bool; 2], [bool; 2]) {
    (moves.lean, moves.step_out)
}

#[test]
fn m2_a_window_three_ways() {
    let config = CoverConfig::default();
    type Numbers = (Vec<[f32; 2]>, Vec<Vec<[f32; 4]>>);
    type Got = (([bool; 2], [bool; 2]), Numbers);
    let mut first: Option<Vec<Got>> = None;
    for (yaw, shift) in [
        (0.0f32, [0.0f32; 3]),
        (17.0, [0.0; 3]),
        (0.0, [50_000.0, 0.0, -50_000.0]),
    ] {
        let (sin, cos) = sin_cos(yaw.to_radians());
        for kind in KINDS {
            let what = format!("{kind:?} yaw {yaw} shift {shift:?}");
            let scene = window_with(kind, 3.0, yaw, shift, [1.0, 2.0], &[]);
            let all = found(&scene, &config);
            let mut got = Vec::new();
            for face in [1.0f32, -1.0] {
                let row = in_order(&all, [sin * face, cos * face]);
                let [left, under, right] = row[..] else {
                    panic!("{what}: {row:#?}");
                };
                // Toward the window: past `b` of the left one, past `a` of the right one.
                assert_eq!(
                    flags(&left.moves),
                    ([true; 2], [true; 2]),
                    "{what}: {left:#?}"
                );
                assert_eq!(
                    flags(&right.moves),
                    ([true; 2], [true; 2]),
                    "{what}: {right:#?}"
                );
                let [[from, to]] = under.moves.over[..] else {
                    panic!("{what}: {under:#?}");
                };
                assert!(from == 0.0 && near(to, 1.5, 1e-2), "{what}: {under:#?}");
                let [vault] = &under.moves.vaults[..] else {
                    panic!("{what}: {under:#?}");
                };
                // Where the ball clears the window's posts.
                let last = vault.points[vault.points.len() - 1];
                assert!(
                    near(vault.points[0].along, 0.4, 2e-2) && near(last.along, 1.1, 2e-2),
                    "{what}: {vault:#?}"
                );
                for place in [left, under, right] {
                    let vaults = place.moves.vaults.iter();
                    got.push((
                        flags(&place.moves),
                        (
                            place.moves.over.clone(),
                            vaults.map(|v| in_wall(v, yaw, shift)).collect(),
                        ),
                    ));
                }
            }
            let Some(want) = &first else {
                first = Some(got);
                continue;
            };
            for (i, (got, want)) in got.iter().zip(want).enumerate() {
                let what = format!("{what} place {i}: {got:?} against {want:?}");
                assert_eq!(got.0, want.0, "{what}");
                let (got, want) = (&got.1, &want.1);
                assert_eq!(
                    (got.0.len(), got.1.len()),
                    (want.0.len(), want.1.len()),
                    "{what}"
                );
                let numbers = |n: &Numbers| -> Vec<f32> {
                    let over = n.0.iter().flatten().copied();
                    over.chain(n.1.iter().flatten().flatten().copied())
                        .collect()
                };
                for (g, w) in numbers(got).into_iter().zip(numbers(want)) {
                    assert!(near(g, w, 1.01e-2), "{what}: {g} against {w}");
                }
            }
        }
    }
}

#[test]
fn m2_a_window_too_low_to_count_has_nothing_over_it() {
    let config = CoverConfig::default();
    let head = 1.0 + config.min_opening - 0.02;
    for kind in KINDS {
        let scene = window_with(kind, 3.0, 0.0, [0.0; 3], [1.0, head], &[]);
        for place in found(&scene, &config) {
            assert!(place.moves.over.is_empty(), "{kind:?}: {place:#?}");
            assert!(place.moves.vaults.is_empty(), "{kind:?}: {place:#?}");
        }
    }
}

// --- M2b ----------------------------------------------------------------------------------------

/// The places facing `+z` of two walls 2 m high with a doorway `wide` from `x = -0.5`.
fn doorway(wide: f32, config: &CoverConfig) -> Vec<Place> {
    let scene = Scene::new(&[
        ground(30.0),
        Thing::span([-4.0, 0.0, -0.3], [-0.5, 2.0, 0.0]),
        Thing::span([-0.5 + wide, 0.0, -0.3], [4.0, 2.0, 0.0]),
    ]);
    let all = found(&scene, config);
    let row: Vec<Place> = in_order(&all, Z).into_iter().cloned().collect();
    assert_eq!(row.len(), 2, "{row:#?}");
    row
}

#[test]
fn m2b_a_doorway() {
    let row = doorway(1.0, &CoverConfig::default());
    for place in row {
        assert_eq!(flags(&place.moves), ([true; 2], [true; 2]), "{place:#?}");
    }
}

#[test]
fn m2b_a_wall_beside_a_corner() {
    let config = CoverConfig::default();
    // A wall that runs forward, its face `gap` past the corner at `x = 2`.
    for (gap, lean, step_out) in [
        (0.0, false, false),
        (0.28, false, false),
        (0.32, true, false),
        (1.5, true, true),
    ] {
        let beside = Thing::span([2.0 + gap, 0.0, -2.0], [2.6 + gap, 2.0, 3.0]);
        let mut all = vec![ground(30.0), wall(2.0, 0.3), beside];
        all[2].offers = false;
        let all = found(&Scene::new(&all), &config);
        let place = one(&all, Z);
        assert_eq!(place.moves.lean, [true, lean], "{gap}: {place:#?}");
        assert_eq!(place.moves.step_out, [true, step_out], "{gap}: {place:#?}");
    }
}

#[test]
fn m2b_a_ledge() {
    let config = CoverConfig::default();
    for (end, lean) in [(2.0, true), (1.0, false)] {
        let scene = Scene::new(&[
            Thing::span([-10.0, -0.5, -10.0], [end, 0.0, 10.0]).scenery(),
            wall(1.0, 0.3),
        ]);
        let all = found(&scene, &config);
        let place = one(&all, Z);
        assert_eq!(place.moves.lean, [true, lean], "{end}: {place:#?}");
        assert_eq!(place.moves.step_out, [true, false], "{end}: {place:#?}");
    }
}

#[test]
fn m2b_the_head_has_to_get_to_the_window() {
    let config = CoverConfig::default();
    // A blade 3 cm thick beside the corner at `x = 2`, on the standing line only: a window past
    // it is clear, and the head cannot get there.
    let blade = Thing::span([2.03, 0.0, 0.3], [2.06, 2.0, 0.6]);
    let place = front_of(&[wall(1.0, 0.3), blade], &config);
    assert_eq!(place.moves.lean, [true, false], "{place:#?}");
}

// --- M2c ----------------------------------------------------------------------------------------

/// The place in front of a 1 m wall with `behind` it, the floor in front at `y = 0`.
fn before_the_wall(behind: &[Thing]) -> Place {
    let mut things = vec![
        Thing::span([-10.0, -0.5, 0.0], [10.0, 0.0, 10.0]).scenery(),
        Thing::span([-2.0, -3.0, -0.25], [2.0, 1.0, 0.0]),
    ];
    things.extend(behind.iter().cloned().map(Thing::scenery));
    one(&found(&Scene::new(&things), &CoverConfig::default()), Z).clone()
}

/// A floor behind the wall, its top at `y`, from `z = -from` back.
fn floor(y: f32, from: f32) -> Thing {
    Thing::span([-10.0, y - 0.5, -10.0], [10.0, y, -from])
}

#[test]
fn m2c_what_is_behind_decides_a_vault() {
    let lands = |behind: &[Thing], y: Option<f32>| {
        let place = before_the_wall(behind);
        let got: Vec<f32> = place
            .moves
            .vaults
            .iter()
            .flat_map(|v| v.points.iter().map(|p| p.landing[1]))
            .collect();
        match y {
            Some(y) => assert!(
                place.moves.vaults.len() == 1 && got.iter().all(|&g| near(g, y, 1e-3)),
                "{y}: {place:#?}"
            ),
            None => assert!(got.is_empty(), "{behind:?}: {place:#?}"),
        }
    };
    lands(&[floor(0.0, 0.25)], Some(0.0));
    lands(&[floor(-0.9, 0.25)], Some(-0.9));
    lands(&[floor(-1.1, 0.25)], None);
    lands(&[floor(0.4, 0.25)], Some(0.4));
    lands(&[floor(1.0, 0.25)], None);
    let second = Thing::span([-2.0, 0.0, -1.1], [2.0, 1.0, -0.85]);
    lands(&[floor(0.0, 0.25), second], None);
    lands(&[floor(0.0, 3.0)], None);
}

#[test]
fn m2c_through_a_window() {
    let config = CoverConfig::default();
    for (high, vaults) in [(1.2, 1), (0.7, 0)] {
        let scene = window_with(Kind::Boxes, 3.0, 0.0, [0.0; 3], [1.0, 1.0 + high], &[]);
        let all = found(&scene, &config);
        let under = in_order(&all, Z)[1];
        assert_eq!(under.level, 0, "{under:#?}");
        assert_eq!(under.moves.vaults.len(), vaults, "{high}: {under:#?}");
    }
}

// --- M3 -----------------------------------------------------------------------------------------

/// The one-piece wall from `x = -4` to `4`.
fn whole(top: f32) -> Scene {
    Scene::new(&[
        ground(30.0),
        Thing::span([-4.0, 0.0, -THICK], [4.0, top, 0.0]),
    ])
}

/// The spans and the vaults of a place by world `x`, its landings with them.
fn by_x(place: &Place) -> Vec<f32> {
    let sign = -place.facing[1].signum();
    let x = |along: f32| place.a[0] + sign * along;
    let mut numbers: Vec<f32> = place
        .moves
        .over
        .iter()
        .flatten()
        .map(|&along| x(along))
        .collect();
    for vault in &place.moves.vaults {
        let (first, last) = (vault.points[0], vault.points[vault.points.len() - 1]);
        for along in [first.along, (first.along + last.along) * 0.5, last.along] {
            let landing = vault.landing(along).expect("inside");
            numbers.extend([x(along), first.top]);
            numbers.extend(landing);
        }
    }
    numbers
}

fn equal(tiled: &Place, whole: &Place, what: &str) {
    let what = format!("{what}: {:#?} against {:#?}", tiled.moves, whole.moves);
    assert_eq!(flags(&tiled.moves), flags(&whole.moves), "{what}");
    let (got, want) = (&tiled.moves, &whole.moves);
    assert_eq!(
        (got.over.len(), got.vaults.len()),
        (want.over.len(), want.vaults.len()),
        "{what}"
    );
    for (g, w) in by_x(tiled).into_iter().zip(by_x(whole)) {
        assert!(near(g, w, 0.05), "{g} against {w}, {what}");
    }
}

#[test]
fn m3_a_tiled_wall_is_the_whole_wall() {
    let config = CoverConfig::default();
    for top in [2.0, 1.0] {
        let want = found(&whole(top), &config);
        for case in 0..30 {
            let pieces = tiling(case);
            let mut things = vec![ground(30.0)];
            things.extend(pieces.iter().map(|p| p.slab(0.0, top)));
            let got = found(&Scene::new(&things), &config);
            for outward in [Z, NZ] {
                let what = format!("case {case} top {top} facing {outward:?}");
                equal(one(&got, outward), one(&want, outward), &what);
            }
        }
    }
    assert_eq!(wall_of(&tiling(0)).entities.len(), tiling(0).len() + 1);
}

#[test]
fn m3_a_wide_join_gap_under_a_small_body() {
    let config = CoverConfig {
        radius: 0.25,
        join_gap: 0.3,
        ..CoverConfig::default()
    };
    assert!(config.validate().is_ok());
    let gap = [
        Thing::span([-2.0, 0.0, -0.3], [-0.14, 1.0, 0.0]),
        Thing::span([0.14, 0.0, -0.3], [2.0, 1.0, 0.0]),
    ];
    let tiled = front_of(&gap, &config);
    let want = front_of(&[wall(1.0, 0.3)], &config);
    assert_eq!(tiled.moves.vaults.len(), 1, "{:#?}", tiled.moves);
    equal(&tiled, &want, "a 28 cm gap");
}

#[test]
fn m3_a_station_on_a_seam_does_not_see_through_it() {
    let config = CoverConfig::default();
    // A column too narrow for more than a point, in two halves that meet where it stands.
    let halves = [
        Thing::span([-0.3, 0.0, -0.3], [0.0, 3.0, 0.3]),
        Thing::span([0.0, 0.0, -0.3], [0.3, 3.0, 0.3]),
    ];
    let mut all = vec![ground(30.0)];
    all.extend_from_slice(&halves);
    let scene = Scene::new(&all);
    let mut place = one(&found(&scene, &config), Z).clone();
    assert_eq!((place.a, place.level), (place.b, 1), "{place:#?}");
    // Its station put on the seam exactly, not a rounding error off it.
    assert!(place.a[0].abs() < 1e-4, "{place:#?}");
    (place.a[0], place.b[0]) = (0.0, 0.0);
    let moves = place_moves(&scene, &place, &config);
    assert!(moves.over.is_empty(), "{moves:#?}");
}

// --- M4 -----------------------------------------------------------------------------------------

fn with(change: impl Fn(&mut CoverConfig)) -> CoverConfig {
    let mut config = CoverConfig::default();
    change(&mut config);
    assert!(config.validate().is_ok());
    config
}

#[test]
fn m4_lean_reach() {
    // The window starts at the corner, 0.4 past the place's end, and is 0.3 wide.
    for (reach, lean) in [(0.72, true), (0.68, false)] {
        let place = front_of(&[wall(1.0, 0.3)], &with(|c| c.lean_reach = reach));
        assert_eq!(place.moves.lean, [lean; 2], "{reach}: {place:#?}");
    }
}

#[test]
fn m4_the_heights_and_depths() {
    let moves = |things: &[Thing], config: &CoverConfig| front_of(things, config).moves;
    for (over, spans) in [(1.02, 1), (0.98, 0)] {
        let got = moves(&[wall(1.0, 0.3)], &with(|c| c.over_height = over));
        assert_eq!(got.over.len(), spans, "over_height {over}: {got:#?}");
    }
    for (height, vaults) in [(1.02, 1), (0.98, 0)] {
        let got = moves(&[wall(1.0, 0.3)], &with(|c| c.vault_height = height));
        assert_eq!(got.vaults.len(), vaults, "vault_height {height}: {got:#?}");
    }
    for thick in [0.6, 0.62, 0.65, 1.0] {
        for (depth, vaults) in [(thick + 0.02, 1), (thick - 0.02, 0)] {
            let got = moves(&[wall(1.0, thick)], &with(|c| c.vault_depth = depth));
            assert_eq!(
                got.vaults.len(),
                vaults,
                "{thick} against {depth}: {got:#?}"
            );
        }
    }
    let low = [
        Thing::span([-10.0, -1.0, -10.0], [10.0, -0.5, -0.3]).scenery(),
        Thing::span([-10.0, -0.5, 0.0], [10.0, 0.0, 10.0]).scenery(),
        Thing::span([-2.0, -2.0, -0.3], [2.0, 1.0, 0.0]),
    ];
    for (drop, vaults) in [(0.52, 1), (0.48, 0)] {
        let config = with(|c| c.vault_drop = drop);
        let all = found(&Scene::new(&low), &config);
        let got = &one(&all, Z).moves;
        assert_eq!(got.vaults.len(), vaults, "vault_drop {drop}: {got:#?}");
    }
}

#[test]
fn m4_the_room_over_the_obstacle() {
    let config = CoverConfig::default();
    // A ball 0.8 wide passing 2 cm over a sill of 1 m needs 0.82.
    for (room, vaults) in [(0.84, 1), (0.80, 0)] {
        let scene = window_with(Kind::Boxes, 3.0, 0.0, [0.0; 3], [1.0, 1.0 + room], &[]);
        let all = found(&scene, &config);
        let under = in_order(&all, Z)[1];
        assert_eq!(under.moves.vaults.len(), vaults, "{room}: {under:#?}");
    }
}

#[test]
fn m4_a_doorway_at_min_opening() {
    for (wide, lean) in [(0.32, true), (0.28, false)] {
        let row = doorway(wide, &CoverConfig::default());
        let got = [row[0].moves.lean[1], row[1].moves.lean[0]];
        assert_eq!(got, [lean; 2], "{wide}: {row:#?}");
    }
}

#[test]
fn m4_a_step_past_the_corner() {
    let config = CoverConfig::default();
    // The floor changes at `edge`, the walk going from the place's end at `x = 1.6` to 2.4. A rise
    // is kept clear of the body at that end; past a drop, the step at 2.2 is far enough out that
    // the ledge behind it is clear of the body, and only its depth refuses.
    for (step, out, edge) in [
        (0.33, true, 2.15),
        (0.37, false, 2.15),
        (-0.33, true, 2.05),
        (-0.37, false, 2.05),
    ] {
        let scene = Scene::new(&[
            Thing::span([-10.0, -1.0, -10.0], [edge, 0.0, 10.0]).scenery(),
            Thing::span([edge, step - 1.0, -10.0], [10.0, step, 10.0]).scenery(),
            wall(1.0, 0.3),
        ]);
        let all = found(&scene, &config);
        let place = one(&all, Z);
        assert_eq!(place.moves.step_out, [true, out], "{step}: {place:#?}");
    }
}

#[test]
fn m4_over_only_where_a_standing_body_sees_through() {
    // A wall 2.6 m high with a slot along it, and the config's defaults but for `over_height`,
    // raised so that a slot above the sight point is not refused for its height.
    let slotted = |bottom: f32, top: f32| {
        [
            wall(bottom, 0.3),
            Thing::span([-2.0, top, -0.3], [2.0, 2.6, 0.0]),
        ]
    };
    let high = with(|c| c.over_height = 2.0);
    for (bottom, top, over) in [
        // For a crouch only: an opening, and no `over`.
        (0.9, 1.25, false),
        (1.2, 1.55, false),
        (1.43, 1.78, true),
        (1.65, 2.0, false),
    ] {
        let place = front_of(&slotted(bottom, top), &high);
        assert_eq!(
            place.moves.over.len(),
            usize::from(over),
            "slot {bottom}..{top}: {place:#?}"
        );
        assert_eq!(place.openings.len(), 1, "slot {bottom}..{top}: {place:#?}");
    }
    // A window, and a low wall with nothing above it.
    let window = front_of(&slotted(1.0, 2.0), &CoverConfig::default());
    assert_eq!(window.moves.over.len(), 1, "{window:#?}");
    let low = front_of(&[wall(1.0, 0.3)], &CoverConfig::default());
    assert_eq!(low.moves.over.len(), 1, "{low:#?}");
    // Higher than the sight point, with nothing above: seen over by no one.
    let tall = front_of(&[wall(1.75, 0.3)], &high);
    assert!(tall.moves.over.is_empty(), "{tall:#?}");
    // The sight point is the config's.
    let crouched = with(|c| c.sight_height = 1.1);
    let place = front_of(&slotted(0.9, 1.25), &crouched);
    assert_eq!(place.moves.over.len(), 1, "{place:#?}");
}

#[test]
fn m4_zero_turns_a_move_off() {
    let full = front_of(&[wall(1.0, 0.3)], &CoverConfig::default()).moves;
    assert_eq!(full.lean, [true; 2]);
    assert_eq!((full.over.len(), full.vaults.len()), (1, 1));
    type Set = fn(&mut CoverConfig);
    type Gone = fn(&mut Moves);
    let cases: [(Set, Gone); 5] = [
        (|c| c.lean_reach = 0.0, |m| m.lean = [false; 2]),
        (|c| c.over_height = 0.0, |m| m.over.clear()),
        (|c| c.vault_height = 0.0, |m| m.vaults.clear()),
        (|c| c.vault_depth = 0.0, |m| m.vaults.clear()),
        (|c| c.vault_drop = 0.0, |m| m.vaults.clear()),
    ];
    for (i, (set, gone)) in cases.into_iter().enumerate() {
        let mut want = full.clone();
        gone(&mut want);
        assert_eq!(
            front_of(&[wall(1.0, 0.3)], &with(set)).moves,
            want,
            "case {i}"
        );
    }
}

// --- M7 -----------------------------------------------------------------------------------------

#[test]
fn m7_one_over_span_ends_where_the_floor_brings_the_wall_low_enough() {
    let config = CoverConfig::default();
    // The ramp passes through (0, 1.5) rising 20 degrees: a top of 3.2 is 1.3 over it here. The
    // fifth step, from x = 0.6, leaves 1.25 m of a wall of 2.25.
    let ramp = (ramp_along_wall(3.2), 0.4 / tan(20f32.to_radians()));
    let stairs = (stairs_along_wall(2.25), 0.6);
    for (things, at) in [ramp, stairs] {
        let all = found(&Scene::new(&things), &config);
        let spans: Vec<[f32; 2]> = in_order(&all, Z)
            .into_iter()
            .flat_map(|p| p.moves.over.iter().map(|s| [p.a[0] + s[0], p.a[0] + s[1]]))
            .collect();
        let [[from, to]] = spans[..] else {
            panic!("{at}: {spans:?}");
        };
        assert!(
            near(from, at, 2e-2) && near(to, 1.6, 1e-2),
            "{at}: {spans:?}"
        );
    }
}

#[test]
fn m7_a_vault_along_a_ramp_climbs_with_it() {
    let (sin, cos) = sin_cos(20f32.to_radians());
    let ramp = Thing::cuboid([0.25 * sin, 1.5 - 0.25 * cos, 0.0], [3.0, 0.25, 4.0])
        .turned([0.0, 0.0, 20.0])
        .scenery();
    let wall = Thing::span([-2.0, -1.0, -0.3], [2.0, 2.7, 0.0]);
    let all = found(
        &Scene::new(&[ground(20.0), ramp, wall]),
        &CoverConfig::default(),
    );
    let mut points = Vec::new();
    for place in front(&all, Z) {
        for vault in &place.moves.vaults {
            points.extend(vault.points.iter().copied());
        }
    }
    assert!(points.len() >= 2, "{points:?}");
    let floor = |x: f32| 1.5 + x * tan(20f32.to_radians());
    for point in &points {
        let [x, y, _] = point.landing;
        assert!(
            near(y, floor(x), 2e-2) && near(point.top, 2.7, 2e-2),
            "{points:?}"
        );
    }
    let (first, last) = (points[0], points[points.len() - 1]);
    assert!(last.landing[1] - first.landing[1] > 0.3, "{points:?}");
}

// --- short bodies -------------------------------------------------------------------------------

#[test]
fn m4_a_body_too_short_for_its_landing_room_still_vaults() {
    // 0.85 m of body over the step, and a landing 0.9 m across.
    let config = with(|c| {
        c.height = 1.2;
        c.sight_height = 1.1;
    });
    assert!(config.height - config.step_height < 2.0 * (config.radius + config.join_offset));
    let place = front_of(&[Thing::span([-1.0, 0.0, -0.3], [1.0, 1.0, 0.3])], &config);
    assert_eq!(place.moves.vaults.len(), 1, "{place:#?}");
}

// --- M5 -----------------------------------------------------------------------------------------

/// 02's random scenes and the walls on a terrain.
fn scenes() -> Vec<(String, Scene)> {
    let mut rng = DeterministicRng::new(SEED);
    let mut all: Vec<(String, Scene)> = (0..30)
        .map(|case| {
            let things = crowd(&mut rng, case);
            let meshes = vec![("blocks", box_mesh(&blocks()))];
            let name = format!("seed {SEED:#x} case {case}");
            (name, Scene::with_meshes(&things, meshes))
        })
        .collect();
    all.push(("terrain".into(), Scene::new(&walls_on_terrain())));
    all
}

/// A place read through the physics world alone.
struct Truth<'a> {
    scene: &'a Scene,
    config: &'a CoverConfig,
    place: &'a Place,
    along: [f32; 2],
    length: f32,
}

impl<'a> Truth<'a> {
    fn new(scene: &'a Scene, config: &'a CoverConfig, place: &'a Place) -> Self {
        let d = [place.b[0] - place.a[0], place.b[2] - place.a[2]];
        let length = sqrt(d[0] * d[0] + d[1] * d[1]);
        let along = if length > 0.0 {
            [d[0] / length, d[1] / length]
        } else {
            [-place.facing[1], place.facing[0]]
        };
        Truth {
            scene,
            config,
            place,
            along,
            length,
        }
    }

    /// `t` along the place on its standing line, at height `y`.
    fn point(&self, t: f32, y: f32) -> V {
        let a = self.place.a;
        [a[0] + self.along[0] * t, y, a[2] + self.along[1] * t]
    }

    /// The end, the way out there, and how far the side goes on past it.
    fn end(&self, end: usize) -> (f32, f32, f32) {
        let past = [-self.place.extent[0], self.place.extent[1] - self.length][end];
        ([0.0, self.length][end], [-1.0, 1.0][end], past.max(0.0))
    }

    fn ray(&self, from: V, direction: V, far: f32) -> Option<f32> {
        self.scene
            .physics()
            .ray_cast(from, direction, far, &QueryFilter::new())
            .unwrap()
            .iter()
            .map(|h| h.distance)
            .reduce(f32::min)
    }

    /// Whether the ray forward from the standing line at `t`, height `y`, meets nothing. It goes
    /// a hair off `t`, for a ray in the plane where two parts meet grazes both.
    fn open(&self, t: f32, y: f32) -> bool {
        let towards = [self.place.facing[0], 0.0, self.place.facing[1]];
        let far = self.config.radius + self.config.join_offset + self.config.depth;
        self.ray(self.point(t + 1e-4, y), towards, far).is_none()
    }

    fn fits(&self, at: V, context: &str) {
        let config = self.config;
        let tall = config.height - config.step_height;
        let body = Shape::Capsule {
            half_height: tall * 0.5 - config.radius,
            radius: config.radius - INSCRIBED,
        };
        let centre = [at[0], at[1] + config.step_height + tall * 0.5, at[2]];
        let hit = self
            .scene
            .physics()
            .overlap(&body, centre, [0.0, 0.0, 0.0, 1.0], &QueryFilter::new())
            .unwrap();
        assert!(hit.is_empty(), "{context}: no room at {at:?} {hit:?}");
    }

    fn floor_under(&self, at: V, context: &str) -> f32 {
        let from = at[1] + self.config.step_height;
        let down = self.ray([at[0], from, at[2]], [0.0, -1.0, 0.0], 2.0);
        from - down.unwrap_or_else(|| panic!("{context}: no floor under {at:?}"))
    }

    /// The body walked past the end stands at every step.
    fn check_step_out(&self, end: usize, context: &str) {
        let (at, out, past) = self.end(end);
        let target = past + self.config.radius;
        let mut floor = self.place.at(at)[1];
        for k in 1..=8 {
            let t = at + out * target * k as f32 / 8.0;
            floor = self.floor_under(self.point(t, floor), context);
        }
        self.fits(self.point(at + out * target, floor), context);
    }

    /// The first `w` past the end, a window `wide` from which is open at every height of `ys`,
    /// among those from `first` to `last`, the head getting there.
    fn window(&self, end: usize, [first, last]: [f32; 2], wide: f32, ys: &[f32]) -> Option<f32> {
        let (at, out, _) = self.end(end);
        let count = ((last - first) / 0.01).floor() as i32;
        let across = (wide / 0.02).ceil() as i32;
        (0..=count).map(|k| first + 0.01 * k as f32).find(|&w| {
            let open = (0..=across).all(|i| {
                let t = at + out * (w + wide * i as f32 / across as f32);
                ys.iter().all(|&y| self.open(t, y))
            });
            let side = [self.along[0] * out, 0.0, self.along[1] * out];
            open && ys
                .iter()
                .all(|&y| self.ray(self.point(at, y), side, w + wide).is_none())
        })
    }

    fn check_lean(&self, end: usize, context: &str) {
        let config = self.config;
        let (at, _, past) = self.end(end);
        let eye = config.levels[self.place.level].height - config.level_tolerance;
        let floor = self.place.at(at)[1];
        let middle = floor + eye;
        let half = config.min_opening * 0.5;
        if self.place.moves.lean[end] {
            let (out, last) = (self.end(end).1, config.lean_reach);
            let count = ((last - past) / 0.01).floor() as i32;
            let free = (0..=count).any(|k| self.open(at + out * (past + 0.01 * k as f32), middle));
            assert!(free, "{context}: lean {end}: nothing is open");
        } else {
            // Only windows clear of both limits.
            let ys: Vec<f32> = (0..5)
                .map(|i| middle - half + 0.01 + (2.0 * half - 0.02) * i as f32 / 4.0)
                .collect();
            let limits = [past + 0.02, config.lean_reach - config.min_opening - 0.02];
            let window = self.window(end, limits, config.min_opening + 0.02, &ys);
            assert_eq!(window, None, "{context}: lean {end} is false");
        }
    }

    /// Just over the protection at `t`, an opening as wide as counts.
    fn check_over(&self, t: f32, context: &str) {
        let config = self.config;
        let floor = self.place.at(t)[1];
        let wide = ((config.min_opening - 0.02) / 0.02) as i32;
        let steps = ((config.over_height + 0.02) / 0.01) as i32;
        let found = (1..=steps)
            .any(|k| (0..=wide).all(|i| self.open(t, floor + 0.01 * k as f32 + 0.02 * i as f32)));
        assert!(found, "{context}: not over at {t}");
        assert!(
            self.open(t, floor + config.sight_height),
            "{context}: no sight over at {t}"
        );
    }
}

#[test]
fn m5_every_move_is_true_of_the_physics_world() {
    let config = CoverConfig::default();
    let mut rng = DeterministicRng::new(SEED);
    // Steps out, leans, refused leans, spots over, spots vaulting; and the terrain's moves.
    let mut count = [0usize; 5];
    let mut on_terrain = 0;
    for (name, scene) in scenes() {
        for place in found(&scene, &config) {
            let context = format!("{name} {place:?}");
            let truth = Truth::new(&scene, &config, &place);
            for end in 0..2 {
                if place.moves.step_out[end] {
                    truth.check_step_out(end, &context);
                    count[0] += 1;
                }
                truth.check_lean(end, &context);
                count[if place.moves.lean[end] { 1 } else { 2 }] += 1;
            }
            for &[from, to] in &place.moves.over {
                for _ in 0..3 {
                    truth.check_over(range(&mut rng, from, to), &context);
                    count[3] += 1;
                }
            }
            for vault in &place.moves.vaults {
                let ends = [0, vault.points.len() - 1].map(|i| vault.points[i].along);
                for _ in 0..4 {
                    let along = range(&mut rng, ends[0], ends[1]);
                    let landing = vault.landing(along).expect("inside");
                    truth.fits(landing, &context);
                    let floor = truth.floor_under(landing, &context);
                    assert!(
                        near(floor, landing[1], 0.04),
                        "{context}: {floor} under {landing:?}"
                    );
                    count[4] += 1;
                }
            }
            if name == "terrain" {
                on_terrain += place.moves.over.len() + place.moves.vaults.len();
            }
        }
    }
    println!("seed {SEED:#x}: {count:?}, {on_terrain} on the terrain");
    assert!(
        count.iter().all(|&n| n > 100) && on_terrain > 4,
        "{count:?} {on_terrain}"
    );
}

// --- M6 -----------------------------------------------------------------------------------------

/// Where a place is and what it allows, printed so that every bit shows.
fn printed(places: &[Place]) -> Vec<String> {
    places
        .iter()
        .map(|p| format!("{:?}", (p.a, p.b, p.facing, &p.moves)))
        .collect()
}

#[test]
fn m6_order_and_threads_change_nothing() {
    let config = CoverConfig::default();
    let near = mixed_scene(&mixed_things([0.0; 3]));
    let want = printed(&par::with_threads(1, || found(&near, &config)));
    assert!(want.iter().any(|p| p.contains("VaultPoint")), "{want:#?}");
    assert_eq!(
        want,
        printed(&par::with_threads(8, || found(&near, &config)))
    );
    for order in [[6, 5, 4, 3, 2, 1, 0], [3, 0, 6, 1, 5, 2, 4]] {
        let things = mixed_things([0.0; 3]);
        let shuffled: Vec<Thing> = order.iter().map(|&i| things[i].clone()).collect();
        let other = mixed_scene(&shuffled);
        assert_eq!(want, printed(&found(&other, &config)), "{order:?}");
    }
}

/// A world that shows every solid to whoever asks for a few.
struct Whole<'a>(&'a Scene);

impl CoverWorld for Whole<'_> {
    type Local<'s>
        = <Scene as CoverWorld>::Local<'s>
    where
        Self: 's;
    fn solids(&self) -> &[CoverSolid] {
        self.0.solids()
    }
    fn local(&self, origin: V, _picks: &[usize]) -> Self::Local<'_> {
        let all: Vec<usize> = (0..self.0.solids().len()).collect();
        self.0.local(origin, &all)
    }
    fn side_cells(&self, solid: usize, max_tilt_deg: f32) -> Option<Vec<[i32; 2]>> {
        self.0.side_cells(solid, max_tilt_deg)
    }
}

#[test]
fn m6_no_move_reads_a_solid_beyond_the_reach() {
    let config = CoverConfig::default();
    let mut total = 0;
    for (name, scene) in scenes() {
        for place in found(&scene, &config) {
            let everything = place_moves(&Whole(&scene), &place, &config);
            assert_eq!(
                format!("{:?}", place.moves),
                format!("{everything:?}"),
                "{name} {place:?}"
            );
            total += 1;
        }
    }
    assert!(total > 500, "{total}");
}

/// The moves of the place in front of `things`' wall, found without `extra` and asked with it.
fn asked_with(things: &[Thing], extra: &[Thing], outward: [f32; 2]) -> (Moves, Moves) {
    let config = CoverConfig::default();
    let scene = Scene::new(things);
    let place = one(&found(&scene, &config), outward).clone();
    let mut all = things.to_vec();
    all.extend(extra.iter().cloned().map(Thing::scenery));
    let after = place_moves(&Scene::new(&all), &place, &config);
    (place.moves, after)
}

#[test]
fn m6_a_solid_just_within_the_reach_is_seen_and_just_beyond_is_not() {
    let config = CoverConfig::default();
    let [x, y, z] = moves_reach(&config);
    // The same stage with the wall facing `+z`, and turned to face `+x`.
    for turned in [false, true] {
        let side = |min: V, max: V| {
            if turned {
                Thing::span([min[2], min[1], -max[0]], [max[2], max[1], -min[0]])
            } else {
                Thing::span(min, max)
            }
        };
        let outward = if turned { [1.0, 0.0] } else { Z };
        let things = [ground(30.0), side([-2.0, 0.0, -0.98], [2.0, 1.0, 0.0])];
        // A vault lands 1.88 m ahead of the standing line, `z = 0.45`, and the room there reaches
        // 2.33: a wall 2.31 away leaves none.
        let near_wall = side([-2.0, 0.0, -2.3], [2.0, 1.0, 0.45 - 2.31]);
        let (before, after) = asked_with(&things, &[near_wall], outward);
        assert_eq!(before.vaults.len(), 1, "{turned}: {before:#?}");
        assert!(after.vaults.is_empty(), "{turned}: {after:#?}");

        // The place's extent runs from `x = -2` to 2 on the line `z = 0.45`.
        let (x, z) = if turned { (z, x) } else { (x, z) };
        let (x, z) = (x + 0.01, z + 0.01);
        let beyond = [
            side([2.0 + x, 0.0, -1.0], [3.0 + x, 3.0, 1.0]),
            side([-3.0 - x, 0.0, -1.0], [-2.0 - x, 3.0, 1.0]),
            side([-2.0, 0.0, 0.45 + z], [2.0, 3.0, 1.45 + z]),
            side([-2.0, 0.0, -0.55 - z], [2.0, 3.0, 0.45 - z]),
            side([-2.0, y + 0.01, -1.0], [2.0, y + 1.0, 2.0]),
        ];
        // Only the far one would be in the wall: it is behind the line by more than the reach.
        let (before, after) = asked_with(&things, &beyond, outward);
        assert_eq!(before, after, "{turned}");
    }
}

/// A barrel's far side bows between two stations of a vault, so only the landing's room keeps the
/// body clear of it there.
#[test]
fn m5_a_barrel_clears_between_its_points() {
    let config = CoverConfig::default();
    let barrel = Shape::Cylinder {
        half_height: 0.6,
        radius: 0.5,
    };
    let scene = Scene::new(&[ground(30.0), Thing::new([0.0, 0.5, 0.0], barrel)]);
    let mut spots = 0;
    for place in found(&scene, &config) {
        let truth = Truth::new(&scene, &config, &place);
        for vault in &place.moves.vaults {
            let (first, last) = (vault.points[0], vault.points[vault.points.len() - 1]);
            println!("{:?} {:?}", place.a, vault.points);
            for i in 0..=40 {
                let along = first.along + (last.along - first.along) * i as f32 / 40.0;
                let landing = vault.landing(along).expect("inside");
                truth.fits(landing, "barrel");
                spots += usize::from(vault.points.len() > 1);
            }
        }
    }
    assert!(spots > 0);
}
