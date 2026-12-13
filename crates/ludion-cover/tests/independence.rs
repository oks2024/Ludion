//! A unit's runs come from its neighbourhood and nothing else.

#[allow(dead_code)]
mod common;

use common::{Scene, Thing, V, ground, mixed_scene, mixed_things};
use ludion_core::par;
use ludion_cover::{CoverConfig, Run, Unit, all_runs, reach, unit_runs, units};

/// The runs of each thing, their place given from `shift`, printed so that every bit shows.
/// `order[i]` is the thing the scene spawned `i`th.
fn per_thing(scene: &Scene, runs: &[Run], shift: V, order: &[usize]) -> Vec<Vec<String>> {
    let mut all = vec![Vec::new(); order.len()];
    for run in runs {
        let origin: V = std::array::from_fn(|i| run.origin[i] - shift[i]);
        all[order[scene.thing(run.entity)]].push(format!(
            "{:?}",
            (origin, run.a, run.b, run.outward, &run.samples, run.ends)
        ));
    }
    all
}

#[test]
fn r7_order_threads_and_the_distance_from_the_origin_change_nothing() {
    let config = CoverConfig::default();
    let order: Vec<usize> = (0..7).collect();
    let near = mixed_scene(&mixed_things([0.0; 3]));
    let runs = par::with_threads(1, || all_runs(&near, &config));
    let want = per_thing(&near, &runs, [0.0; 3], &order);
    assert!(want.iter().skip(1).all(|r| !r.is_empty()), "{want:?}");

    let eight = par::with_threads(8, || all_runs(&near, &config));
    assert_eq!(runs, eight);

    for order in [[6, 5, 4, 3, 2, 1, 0], [3, 0, 6, 1, 5, 2, 4]] {
        let things = mixed_things([0.0; 3]);
        let shuffled: Vec<Thing> = order.iter().map(|&i| things[i].clone()).collect();
        let other = mixed_scene(&shuffled);
        let got = per_thing(&other, &all_runs(&other, &config), [0.0; 3], &order);
        assert_eq!(want, got, "order {order:?}");
    }

    let shift = [50_000.0, 0.0, -50_000.0];
    let far = mixed_scene(&mixed_things(shift));
    let got = per_thing(&far, &all_runs(&far, &config), shift, &order);
    assert_eq!(want, got);
}

/// The runs of the first unit of thing 1, printed.
fn wall_runs(things: &[Thing], config: &CoverConfig) -> String {
    let scene = Scene::new(things);
    let unit = units(&scene, 1, config)[0];
    let runs = unit_runs(&scene, unit, config);
    assert!(!runs.is_empty());
    format!("{runs:?}")
}

fn changes(config: &CoverConfig, mut things: Vec<Thing>, extra: Thing, what: &str) {
    assert!(config.validate().is_ok());
    let before = wall_runs(&things, config);
    things.push(extra.scenery());
    assert_ne!(before, wall_runs(&things, config), "{what}");
}

#[test]
fn r7_a_solid_just_beyond_the_reach_changes_nothing() {
    let config = CoverConfig::default();
    let wall = Thing::span([-2.0, 0.0, -0.3], [2.0, 2.0, 0.0]);
    let things = vec![ground(30.0), wall];
    let before = wall_runs(&things, &config);
    let [x, y, z] = reach(&config).map(|r| r + 0.01);
    let outside = [
        Thing::span([2.0 + x, 0.0, -0.3], [3.0 + x, 2.0, 0.0]),
        Thing::span([-3.0 - x, 0.0, -0.3], [-2.0 - x, 2.0, 0.0]),
        Thing::span([-2.0, 0.0, z], [2.0, 2.0, 1.0 + z]),
        Thing::span([-2.0, 0.0, -1.3 - z], [2.0, 2.0, -0.3 - z]),
        Thing::span([-2.0, 2.0 + y, -1.0], [2.0, 3.0 + y, 1.0]),
    ];
    let mut all = things;
    all.extend(outside.map(Thing::scenery));
    assert_eq!(before, wall_runs(&all, &config));
}

#[test]
fn r7_a_solid_within_the_reach_changes_a_run_where_each_term_looks() {
    let wall = |top: f32| Thing::span([-2.0, 0.0, -0.3], [2.0, top, 0.0]);
    let stage = |top: f32| vec![ground(30.0), wall(top)];

    // Room for the body: a wide one, whose far side is well out from the wall.
    let wide = CoverConfig {
        radius: 1.5,
        height: 3.6,
        ..CoverConfig::default()
    };
    let near = Thing::span([-0.5, 0.0, 3.05], [0.5, 2.0, 3.5]);
    changes(&wide, stage(2.0), near, "room");

    // Protection from behind, as far as `depth`.
    let deep = CoverConfig {
        depth: 3.0,
        ..CoverConfig::default()
    };
    let behind = Thing::span([-0.5, 0.0, -3.4], [0.5, 3.0, -2.9]);
    changes(&deep, stage(1.0), behind, "depth");

    // Something overhead, as high as the scan goes.
    let beam = Thing::span([-0.5, 2.75, -1.0], [0.5, 2.9, -0.5]);
    changes(&CoverConfig::default(), stage(0.75), beam, "overhead");

    // The floor, as far below a solid as the lowest slice serves.
    let gap = CoverConfig {
        floor_gap: 0.6,
        ..CoverConfig::default()
    };
    let raised = Thing::span([-2.0, 0.45, -0.3], [2.0, 1.5, 0.0]);
    let below = vec![
        Thing::span([-30.0, -5.0, -30.0], [30.0, -4.0, 30.0]).scenery(),
        raised,
    ];
    let scene = Scene::new(&below);
    let unit = Unit {
        solid: 1,
        cell: None,
    };
    assert!(unit_runs(&scene, unit, &gap).is_empty());
    let mut with_floor = below;
    with_floor.push(ground(30.0));
    let scene = Scene::new(&with_floor);
    assert_eq!(unit_runs(&scene, unit, &gap).len(), 4);
}
