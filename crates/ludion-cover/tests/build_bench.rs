//! What the cover build costs, phase by phase, over five scenes, what one change to a kept list
//! costs ([`LocalPlaces`]), and the check that leaving part of the vault march out changes no
//! answer.
//!
//! The benchmark is ignored by default; run it in release:
//!
//! ```text
//! cargo test --release -p ludion-cover --test build_bench -- --ignored --nocapture
//! ```
//!
//! `COVER_BENCH_SCENE` keeps the scenes and cases whose name starts with it.

#[allow(dead_code)]
mod common;

use std::time::{Duration, Instant};

use common::fixtures::{country, dense, every_scene, level, long_wall, props, walls_on_terrain};
use common::{Scene, Thing, blocks, box_mesh, crowd, ground};
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_cover::{
    CoverConfig, CoverWorld, LocalPlaces, Place, all_runs, join_runs, place_moves,
    place_moves_unskipped, places, unit_runs, units,
};
use ludion_physics::TriangleMesh;

const MEASURED: usize = 5;
const THREADS: [usize; 2] = [1, 8];

#[allow(clippy::disallowed_methods)]
fn now() -> Instant {
    Instant::now()
}

#[allow(clippy::disallowed_methods)]
fn lap(start: Instant) -> Duration {
    start.elapsed()
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000.0
}

fn median(mut samples: Vec<Duration>) -> f64 {
    samples.sort_unstable();
    ms(samples[samples.len() / 2])
}

type Build = fn() -> Scene;

/// Each scene with the floor under its number of places.
const SCENES: [(&str, Build, usize); 11] = [
    ("A props", || Scene::new(&props()), 1500),
    ("B level mesh", level_scene, 300),
    ("C terrain", || Scene::new(&country(true)), 1200),
    ("C terrain blocks", || Scene::new(&country(false)), 300),
    ("D 500 tiles", || Scene::new(&long_wall(500)), 2),
    ("D one box", || Scene::new(&long_wall(1)), 2),
    ("E dense mesh", dense_scene, 150),
    // The props on a ground that offers, ever larger: only its rim has sides.
    ("F ground 100 m", || ground_under_props(50.0), 1500),
    ("F ground 1 km", || ground_under_props(500.0), 1500),
    ("F ground 10 km", || ground_under_props(5_000.0), 1500),
    ("F ground mesh 10 km", ground_mesh_under_props, 1500),
];

fn ground_under_props(half: f32) -> Scene {
    let mut things = props();
    things[0] = Thing::cuboid([0.0, -0.5, 0.0], [half, 0.5, half]);
    Scene::new(&things)
}

/// A ground of two triangles, 10 km square.
fn ground_mesh_under_props() -> Scene {
    let mesh = TriangleMesh {
        hash: 3,
        vertices: [[-1.0, -1.0], [-1.0, 1.0], [1.0, -1.0], [1.0, 1.0]]
            .map(|[x, z]: [f32; 2]| [x * 5_000.0, 0.0, z * 5_000.0])
            .to_vec(),
        triangles: vec![[0, 1, 2], [2, 1, 3]],
        ..TriangleMesh::default()
    };
    let mut things = props();
    things[0] = Thing::mesh([0.0; 3], "ground");
    Scene::with_meshes(&things, vec![("ground", mesh)])
}

fn level_scene() -> Scene {
    let mesh = level();
    let triangles = mesh.triangles.len();
    assert!((180_000..=220_000).contains(&triangles), "{triangles}");
    Scene::with_meshes(&[Thing::mesh([0.0; 3], "level")], vec![("level", mesh)])
}

fn dense_scene() -> Scene {
    Scene::with_meshes(
        &[ground(60.0), Thing::mesh([0.0; 3], "dense")],
        vec![("dense", dense())],
    )
}

/// Every place's moves are bit for bit what the whole vault march gives. Returns how many of the
/// places vault.
#[track_caller]
fn same_without_the_skip(
    name: &str,
    scene: &Scene,
    found: &[Place],
    config: &CoverConfig,
) -> usize {
    let whole = par::par_map_chunks(found, 4, |_, chunk| {
        chunk
            .iter()
            .map(|place| place_moves_unskipped(scene, place, config))
            .collect::<Vec<_>>()
    });
    for (place, moves) in found.iter().zip(whole.into_iter().flatten()) {
        assert_eq!(
            format!("{:?}", place.moves),
            format!("{moves:?}"),
            "{name} {place:?}"
        );
    }
    found.iter().filter(|p| !p.moves.vaults.is_empty()).count()
}

#[test]
fn leaving_out_part_of_a_vault_march_changes_no_move() {
    let mut rng = DeterministicRng::new(0x51C1);
    let mut scenes = every_scene();
    scenes.push(("terrain walls".into(), Scene::new(&walls_on_terrain())));
    scenes.extend((0..30).map(|case| {
        let things = crowd(&mut rng, case);
        let meshes = vec![("blocks", box_mesh(&blocks()))];
        (format!("crowd {case}"), Scene::with_meshes(&things, meshes))
    }));
    // The default, sides too high at a lower limit, and obstacles too deep to matter.
    let configs = [
        CoverConfig::default(),
        CoverConfig {
            vault_height: 0.9,
            ..CoverConfig::default()
        },
        CoverConfig {
            vault_height: 2.0,
            vault_depth: 2.0,
            join_offset: 0.0,
            ..CoverConfig::default()
        },
    ];
    let mut vaulting = 0;
    for config in &configs {
        for (name, scene) in &scenes {
            let found = places(scene, config);
            vaulting += same_without_the_skip(name, scene, &found, config);
        }
    }
    assert!(vaulting > 500, "{vaulting}");
}

/// The three phases of [`ludion_cover::places`], timed: runs, join, moves.
fn build(scene: &Scene, config: &CoverConfig) -> ([Duration; 3], usize, Vec<Place>) {
    let start = now();
    let runs = all_runs(scene, config);
    let run_time = lap(start);
    let joining = now();
    let mut found = join_runs(&runs, config);
    let join_time = lap(joining);
    let moving = now();
    let moves = par::par_map_chunks(&found, 4, |_, chunk| {
        chunk
            .iter()
            .map(|place| place_moves(scene, place, config))
            .collect::<Vec<_>>()
    });
    for (place, moves) in found.iter_mut().zip(moves.into_iter().flatten()) {
        place.moves = moves;
    }
    ([run_time, join_time, lap(moving)], runs.len(), found)
}

/// The slowest unit and the slowest place, at one thread, in milliseconds.
fn slowest(scene: &Scene, found: &[Place], config: &CoverConfig) -> (usize, f64, f64) {
    par::with_threads(1, || {
        let solids = scene.solids();
        let work: Vec<_> = (0..solids.len())
            .filter(|&i| solids[i].offers)
            .flat_map(|i| units(scene, i, config))
            .collect();
        let unit = work
            .iter()
            .map(|&unit| {
                let start = now();
                std::hint::black_box(unit_runs(scene, unit, config));
                lap(start)
            })
            .max()
            .unwrap_or_default();
        let place = found
            .iter()
            .map(|place| {
                let start = now();
                std::hint::black_box(place_moves(scene, place, config));
                lap(start)
            })
            .max()
            .unwrap_or_default();
        (work.len(), ms(unit), ms(place))
    })
}

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn cover_build() {
    let config = CoverConfig::default();
    let only = std::env::var("COVER_BENCH_SCENE").unwrap_or_default();
    println!(
        "| scene | threads | runs ms | join ms | moves ms | total ms | solids | units | runs | places \
         | slowest unit ms | slowest place ms |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
    for (name, scene, least) in SCENES {
        if !name.starts_with(&only) {
            continue;
        }
        let scene = scene();
        same_without_the_skip(name, &scene, &places(&scene, &config), &config);
        let mut bounds = None;
        for threads in THREADS {
            let (samples, runs, found) = par::with_threads(threads, || {
                let (_, runs, found) = build(&scene, &config);
                let samples: Vec<_> = (0..MEASURED)
                    .map(|_| {
                        let (times, _, again) = build(&scene, &config);
                        assert_eq!(again.len(), found.len());
                        times
                    })
                    .collect();
                (samples, runs, found)
            });
            assert!(found.len() >= least, "{name}: {} places", found.len());
            let (units, unit, place) =
                *bounds.get_or_insert_with(|| slowest(&scene, &found, &config));
            let phase = |k: usize| median(samples.iter().map(|s| s[k]).collect());
            println!(
                "| {name} | {threads} | {:.1} | {:.1} | {:.1} | {:.1} | {} | {units} | {runs} | {} \
                 | {unit:.2} | {place:.2} |",
                phase(0),
                phase(1),
                phase(2),
                median(samples.iter().map(|s| s.iter().sum()).collect()),
                scene.solids().len(),
                found.len(),
            );
        }
    }
}

/// Updates measured for each case and thread count.
const UPDATES: usize = 50;

/// The edits before update `step` of a case.
type Edit = fn(&mut Scene, usize);

/// A wall 50 m long and `high` with its front at `z = 0`, as `tiles` boxes, and a crate touching
/// it, which is the last thing.
fn crate_at_wall(high: f32, tiles: usize) -> Scene {
    let width = 50.0 / tiles as f32;
    let mut things = vec![ground(40.0)];
    things.extend((0..tiles).map(|i| {
        let x = -25.0 + width * i as f32;
        Thing::span([x, 0.0, -0.3], [x + width, high, 0.0])
    }));
    things.push(Thing::cuboid([0.0, 0.5, 0.5], [0.5; 3]));
    Scene::new(&things)
}

fn crate_on_the_level() -> Scene {
    let mesh = level();
    let things = [
        Thing::mesh([0.0; 3], "level"),
        Thing::cuboid([0.0, 0.5, 0.0], [0.5; 3]),
    ];
    Scene::with_meshes(&things, vec![("level", mesh)])
}

fn crate_beside_wide_ground() -> Scene {
    Scene::new(&[
        Thing::cuboid([0.0, -0.5, 0.0], [5_000.0, 0.5, 5_000.0]),
        Thing::cuboid([0.0, 0.5, 0.0], [0.5; 3]),
    ])
}

/// Moves the last thing 0.5 m along `x`, five times one way and five back.
fn slide_the_crate(scene: &mut Scene, step: usize) {
    let by = if (step / 5).is_multiple_of(2) {
        0.5
    } else {
        -0.5
    };
    scene.edit(*scene.entities.last().unwrap(), |t| t.at[0] += by);
}

/// A different prop each time.
fn prop(step: usize) -> usize {
    1 + step * 9 % 500
}

fn move_a_prop(scene: &mut Scene, step: usize) {
    scene.edit(scene.entities[prop(step)], |t| t.at[0] += 1.0);
}

fn tip_a_prop(scene: &mut Scene, step: usize) {
    scene.edit(scene.entities[prop(step)], |t| t.degrees[0] += 15.0);
}

fn move_twenty_props(scene: &mut Scene, step: usize) {
    let by = if step.is_multiple_of(2) { 1.0 } else { -1.0 };
    for i in 0..20 {
        scene.edit(scene.entities[1 + i * 23], |t| t.at[0] += by);
    }
}

const CASES: [(&str, Build, Edit); 8] = [
    (
        "one prop of 500 moved 1 m",
        || Scene::new(&props()),
        move_a_prop,
    ),
    ("one prop tipped", || Scene::new(&props()), tip_a_prop),
    (
        "20 props moved at once",
        || Scene::new(&props()),
        move_twenty_props,
    ),
    (
        "crate along a 50 m wall",
        || crate_at_wall(2.0, 1),
        slide_the_crate,
    ),
    (
        "crate along 100 tiles of 0.5 m",
        || crate_at_wall(2.0, 100),
        slide_the_crate,
    ),
    (
        "crate along a 50 m wall 1 m high",
        || crate_at_wall(1.0, 1),
        slide_the_crate,
    ),
    (
        "crate in the level mesh",
        crate_on_the_level,
        slide_the_crate,
    ),
    (
        "crate beside a 10 km ground",
        crate_beside_wide_ground,
        slide_the_crate,
    ),
];

#[test]
#[ignore = "benchmark: run explicitly in release with --ignored --nocapture"]
fn cover_local_update() {
    let config = CoverConfig::default();
    let only = std::env::var("COVER_BENCH_SCENE").unwrap_or_default();
    println!(
        "| case | threads | runs ms | join ms | moves ms | merge ms | total ms | places \
         | largest cluster | median cluster |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|");
    for (name, scene, edit) in CASES {
        if !name.starts_with(&only) {
            continue;
        }
        for threads in THREADS {
            let mut scene = scene();
            let mut kept = LocalPlaces::new(config.clone());
            let samples: Vec<[Duration; 4]> = par::with_threads(threads, || {
                kept.update(&scene, &[]);
                (0..UPDATES)
                    .map(|step| {
                        edit(&mut scene, step);
                        let changed = scene.settle();
                        let mut marks = Vec::with_capacity(3);
                        let start = now();
                        std::hint::black_box(kept.update_marked(&scene, &changed, &mut || {
                            marks.push(lap(start));
                        }));
                        let total = lap(start);
                        [
                            marks[0],
                            marks[1] - marks[0],
                            marks[2] - marks[1],
                            total - marks[2],
                        ]
                    })
                    .collect()
            });
            assert_eq!(
                format!("{:?}", kept.places()),
                format!("{:?}", places(&scene, &config)),
                "{name}"
            );
            let mut clusters = kept.cluster_sizes();
            clusters.sort_unstable();
            let phase = |k: usize| median(samples.iter().map(|s| s[k]).collect());
            println!(
                "| {name} | {threads} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {} | {} | {} |",
                phase(0),
                phase(1),
                phase(2),
                phase(3),
                median(samples.iter().map(|s| s.iter().sum()).collect()),
                kept.places().len(),
                clusters.last().copied().unwrap_or(0),
                clusters.get(clusters.len() / 2).copied().unwrap_or(0),
            );
        }
    }
    for (name, scene, _) in SCENES {
        if !name.starts_with(&only) {
            continue;
        }
        let mut kept = LocalPlaces::new(config.clone());
        kept.update(&scene(), &[]);
        let mut clusters = kept.cluster_sizes();
        clusters.sort_unstable();
        println!(
            "clusters of {name}: {} of them, largest {}, median {}",
            clusters.len(),
            clusters.last().copied().unwrap_or(0),
            clusters.get(clusters.len() / 2).copied().unwrap_or(0),
        );
    }
}
