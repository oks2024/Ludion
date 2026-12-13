//! P2 to P5: walls of pieces against one piece, both sides of every limit, and the answer's
//! independence of order, entities, threads and where the world is.

#[allow(dead_code)]
mod common;

use common::fixtures::{
    Limit, Piece, TILING_SEED, at_limit, every_fixture, front, slit, tiling, wall_of,
};
use common::{Scene, Thing, V, ground, mixed_scene, mixed_things, range};
use ludion_core::ids::EntityId;
use ludion_core::math::{sin_cos, sqrt};
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_cover::{CoverConfig, End, Place, Run, Sample, join_runs, places};

const Z: [f32; 2] = [0.0, 1.0];
const NZ: [f32; 2] = [0.0, -1.0];

fn near(a: f32, b: f32, within: f32) -> bool {
    (a - b).abs() <= within
}

fn faces(found: &[Place], outward: [f32; 2], what: &str) -> Place {
    let row = front(found, outward);
    assert_eq!(row.len(), 1, "{what} {outward:?}: {row:#?}");
    row[0].clone()
}

#[test]
fn p2_a_tiled_wall_is_the_single_wall() {
    let config = CoverConfig::default();
    let whole = places(
        &wall_of(&[Piece {
            left: [-4.0, 0.0],
            width: 8.0,
            yaw: 0.0,
        }]),
        &config,
    );
    assert_eq!(whole.len(), 2, "{whole:#?}");
    let (mut pieces, mut gaps) = (0, 0);
    for case in 0..30 {
        let what = format!("seed {TILING_SEED:#x} case {case}");
        let tiles = tiling(case);
        pieces += tiles.len();
        gaps += tiles.len() - 1;
        let scene = wall_of(&tiles);
        let found = places(&scene, &config);
        for outward in [Z, NZ] {
            let (want, got) = (
                faces(&whole, outward, "whole"),
                faces(&found, outward, &what),
            );
            for i in [0, 2] {
                assert!(
                    near(got.a[i], want.a[i], 0.05) && near(got.b[i], want.b[i], 0.05),
                    "{what}: {got:?} against {want:?}"
                );
            }
            assert_eq!((got.level, got.ends), (want.level, want.ends), "{what}");
            assert!(near(got.height, want.height, 1e-4), "{what}: {got:?}");
            assert_eq!(got.sources.len(), tiles.len(), "{what}: {got:?}");
        }
        assert_eq!(found.len(), 2, "{what}: {found:#?}");
    }
    assert!(pieces > 120 && gaps > 90, "{pieces} {gaps}");
}

#[test]
fn p3_just_under_a_limit_is_one_place_and_just_over_two() {
    let config = CoverConfig::default();
    for (limit, under, over) in [
        (Limit::Gap, 0.19, 0.21),
        (Limit::Offset, 0.049, 0.051),
        (Limit::Angle, 9.9, 10.1),
    ] {
        for count in [2, 5] {
            for (by, want) in [(under, 1), (over, 2)] {
                let what = format!("{limit:?} of {by} in {count} pieces");
                let found = places(&wall_of(&at_limit(limit, count, by)), &config);
                // A turned piece is not in line with the front's `+z`.
                let along: Vec<&Place> = found.iter().filter(|p| p.facing[1] < -0.9).collect();
                assert_eq!(along.len(), want, "{what}: {found:#?}");
            }
        }
    }
}

/// A doorway between two walls of 2 m.
#[test]
fn p3_a_doorway_at_join_gap() {
    let config = CoverConfig::default();
    for (door, want) in [(config.join_gap - 0.01, 1), (config.join_gap + 0.01, 2)] {
        let piece = |x: f32| Piece {
            left: [x, 0.0],
            width: 2.0,
            yaw: 0.0,
        };
        let found = places(&wall_of(&[piece(-2.0), piece(door)]), &config);
        assert_eq!(front(&found, Z).len(), want, "door {door}: {found:#?}");
    }
}

/// The `(level, height)` of the places along the front, left to right.
fn row(found: &[Place]) -> Vec<(usize, f32)> {
    let mut row = front(found, Z);
    row.sort_by(|p, q| p.a[0].total_cmp(&q.a[0]));
    row.iter().map(|p| (p.level, p.height)).collect()
}

#[test]
fn p3_a_slit_is_closed_or_its_own_low_stretch() {
    let config = CoverConfig::default();
    let found = |width: f32| places(&slit(width), &config);
    let closed = found(config.join_gap - 0.01);
    assert_eq!(row(&closed), [(1, 2.0)], "{closed:#?}");
    assert!(front(&closed, Z)[0].openings.is_empty(), "{closed:#?}");
    // Wider than a gap, narrower than a place: it splits and gives none of its own.
    let split = found(config.join_gap + 0.01);
    assert_eq!(row(&split), [(1, 2.0), (1, 2.0)], "{split:#?}");
    let own = found(config.min_width + 0.05);
    assert_eq!(row(&own), [(1, 2.0), (0, 1.2), (1, 2.0)], "{own:#?}");
}

/// `runs` in a random order.
fn shuffle<T: Clone>(rng: &mut DeterministicRng, items: &[T]) -> Vec<T> {
    let mut items = items.to_vec();
    for i in (1..items.len()).rev() {
        items.swap(i, rng.next_u64() as usize % (i + 1));
    }
    items
}

/// Runs made by hand, each a step from the one before with its gap, offset and angle within 10 %
/// of a limit on either side.
fn hand_built(rng: &mut DeterministicRng, config: &CoverConfig) -> Vec<Run> {
    let count = 3 + (rng.next_u64() % 6) as u32;
    let near_limit = |rng: &mut DeterministicRng, limit: f32| {
        let by = limit * range(rng, 0.9, 1.1);
        // Some joints are clean, so that chains grow long.
        match rng.next_u64() % 4 {
            0 => 0.0,
            1 => -by,
            _ => by,
        }
    };
    let (mut at, mut heading) = ([0.0f32, 0.0f32], 0.0f32);
    (0..count)
        .map(|i| {
            if i > 0 {
                let (sin, cos) = sin_cos(heading.to_radians());
                let gap = near_limit(rng, config.join_gap).abs();
                let off = near_limit(rng, config.join_offset);
                at = [at[0] + cos * gap + sin * off, at[1] - sin * gap + cos * off];
                heading += near_limit(rng, config.join_angle_deg);
            }
            let (sin, cos) = sin_cos(heading.to_radians());
            let width = range(rng, 0.2, 1.0);
            let a = at;
            at = [at[0] + cos * width, at[1] - sin * width];
            let sample = |s: f32| Sample {
                s,
                floor: 0.0,
                rise: 0.0,
                offset: 0.4,
                height: if i % 3 == 2 { 1.0 } else { 2.0 },
                opening: None,
            };
            Run {
                entity: EntityId::new(i, 0),
                origin: [0.0; 3],
                a,
                b: at,
                outward: [sin, cos],
                samples: vec![sample(0.0), sample(width * 0.5), sample(width)],
                ends: [End::Exposed; 2],
                tails: Default::default(),
            }
        })
        .collect()
}

#[test]
fn p4_the_order_of_the_runs_changes_nothing() {
    const SEED: u64 = 0x0D_E4;
    let config = CoverConfig::default();
    let mut rng = DeterministicRng::new(SEED);
    let mut sets = every_fixture(&config);
    assert!(sets.len() > 50);
    for case in 0..200 {
        sets.push((format!("hand built {case}"), hand_built(&mut rng, &config)));
    }
    let mut joined = 0;
    for (name, runs) in &sets {
        let want = join_runs(runs, &config);
        joined += want.iter().filter(|p| p.sources.len() > 1).count();
        for round in 0..20 {
            let got = join_runs(&shuffle(&mut rng, runs), &config);
            assert_eq!(got, want, "seed {SEED:#x} {name} round {round}");
        }
    }
    assert!(joined > 150, "{joined}");
}

/// Entities replaced by the things they are, `order[i]` the thing spawned `i`th.
fn by_thing(scene: &Scene, order: &[usize], found: &[Place]) -> Vec<(Place, Vec<usize>)> {
    found
        .iter()
        .map(|p| {
            let mut things: Vec<usize> = p.sources.iter().map(|&e| order[scene.thing(e)]).collect();
            things.sort_unstable();
            let mut p = p.clone();
            p.sources.clear();
            (p, things)
        })
        .collect()
}

/// [`mixed_things`] and two walls made of pieces, so that places join solids.
fn joined_things(shift: V) -> Vec<Thing> {
    let mut things = mixed_things(shift);
    for i in 0..5 {
        let x = -14.0 + 1.0 * i as f32;
        let mut piece = Thing::span([x, 0.0, 8.0], [x + 0.875, 2.0, 8.25]);
        piece.at = std::array::from_fn(|k| piece.at[k] + shift[k]);
        things.push(piece);
    }
    things
}

#[test]
fn p5_entities_threads_and_the_distance_from_the_origin_change_nothing() {
    let config = CoverConfig::default();
    let count = joined_things([0.0; 3]).len();
    let order: Vec<usize> = (0..count).collect();
    let near_scene = mixed_scene(&joined_things([0.0; 3]));
    let found = par::with_threads(1, || places(&near_scene, &config));
    let want = by_thing(&near_scene, &order, &found);
    assert!(want.iter().any(|(_, things)| things.len() == 5), "{want:?}");
    assert_eq!(found, par::with_threads(8, || places(&near_scene, &config)));

    let mut rng = DeterministicRng::new(0x5E_ED);
    for _ in 0..4 {
        let order = shuffle(&mut rng, &order);
        let things = joined_things([0.0; 3]);
        let shuffled: Vec<Thing> = order.iter().map(|&i| things[i].clone()).collect();
        let other = mixed_scene(&shuffled);
        let got = by_thing(&other, &order, &places(&other, &config));
        assert_eq!(want, got, "order {order:?}");
    }

    let shift = [50_000.0, 0.0, -50_000.0];
    let far = mixed_scene(&joined_things(shift));
    let out = places(&far, &config);
    assert_eq!(out.len(), found.len(), "{out:#?}");
    for (p, things) in by_thing(&far, &order, &out) {
        let twin = want.iter().any(|(q, theirs)| {
            let apart = |a: V, b: V| {
                let d: V = std::array::from_fn(|i| a[i] - shift[i] - b[i]);
                sqrt(d[0] * d[0] + d[1] * d[1] + d[2] * d[2])
            };
            apart(p.a, q.a) <= 5e-3
                && apart(p.b, q.b) <= 5e-3
                && (p.level, p.ends) == (q.level, q.ends)
                && things == *theirs
        });
        assert!(twin, "{p:#?}");
    }

    // Gaps, offsets and angles a hair from their limits, moved by the runs' origin alone: every
    // decision must go the same way.
    let mut rng = DeterministicRng::new(0x0F_A4);
    for case in 0..200 {
        let runs = hand_built(&mut rng, &config);
        let mut moved = runs.clone();
        for run in &mut moved {
            run.origin = shift;
        }
        let (near, far) = (join_runs(&runs, &config), join_runs(&moved, &config));
        assert_eq!(near.len(), far.len(), "case {case}: {near:#?} {far:#?}");
        for p in &far {
            let twin = near.iter().any(|q| {
                (0..3).all(|i| (p.a[i] - shift[i] - q.a[i]).abs() <= 5e-3)
                    && (0..3).all(|i| (p.b[i] - shift[i] - q.b[i]).abs() <= 5e-3)
                    && (p.level, p.ends) == (q.level, q.ends)
            });
            assert!(twin, "case {case}: {p:#?} {near:#?}");
        }
    }

    let mut more = joined_things([0.0; 3]);
    more.push(Thing::cuboid([28.0, 0.5, 28.0], [1.0, 0.5, 1.0]).scenery());
    more[0] = ground(32.0);
    let more = mixed_scene(&more);
    let got = places(&more, &config);
    let order: Vec<usize> = (0..=count).collect();
    assert_eq!(by_thing(&more, &order, &got), want);
}

/// The fixtures the order test relies on do what they are named for.
#[test]
fn p4_the_ring_and_the_bend_are_cut_into_straight_places() {
    let config = CoverConfig::default();
    let fixtures = every_fixture(&config);
    for (name, least) in [("ring", 10), ("bending", 3)] {
        let (_, runs) = fixtures.iter().find(|(n, _)| n == name).expect(name);
        let found = join_runs(runs, &config);
        let outer = found
            .iter()
            .filter(|p| p.ends.contains(&ludion_cover::PlaceEnd::Turn));
        assert!(outer.count() >= least, "{name}: {found:#?}");
    }
}
