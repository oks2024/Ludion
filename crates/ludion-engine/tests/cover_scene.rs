//! The staged cover scene: each case it shows gives the places it claims to.

use std::path::{Path, PathBuf};

use ludion_core::ids::EntityId;
use ludion_cover::Place;
use ludion_engine::{
    Cover, Engine, Name, cover_update, engine_at_frame, scene_cover_config,
    scene_engine_diagnostics,
};

use crate::cover::log_lines;

fn scene_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/staged/cover-places.yaml")
}

fn loaded() -> Engine {
    let path = scene_path();
    let scene = ludion_scene::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(scene_engine_diagnostics(path.parent().unwrap(), &scene), []);
    let config = scene_cover_config(&scene)
        .expect("a valid block")
        .expect("the scene authors one");
    let builder = Engine::builder()
        .cover(config)
        .system("cover_update", cover_update);
    engine_at_frame(builder, &path, 2).expect("the scene loads")
}

fn cover(engine: &Engine) -> &Cover {
    engine.world().resource::<Cover>().expect("cover is on")
}

fn has_source(engine: &Engine, place: &Place, name: &str) -> bool {
    let named =
        |id: &EntityId| matches!(engine.world().get::<Name>(*id), Ok(Some(n)) if n.0 == name);
    place.sources.iter().any(named)
}

/// The place within 15 cm of `point`.
fn place_at(engine: &Engine, point: [f32; 3]) -> (&Place, f32) {
    let spot = cover(engine)
        .spot_at(point, 0.15)
        .unwrap_or_else(|| panic!("no place at {point:?}: {:#?}", cover(engine).places()));
    (cover(engine).place(spot.place).unwrap(), spot.along)
}

fn level<'a>(engine: &'a Engine, place: &Place) -> &'a str {
    &cover(engine).config().levels[place.level].name
}

#[test]
fn the_turned_crate_has_places_on_its_four_sides() {
    let engine = loaded();
    let around: Vec<&Place> = cover(&engine)
        .places()
        .iter()
        .filter(|p| has_source(&engine, p, "crate-turned"))
        .collect();
    assert_eq!(around.len(), 4, "{around:#?}");
    // Turned by 30 degrees: each side is a quarter turn from the next, none along an axis.
    for (i, place) in around.iter().enumerate() {
        assert!(
            place.facing.iter().all(|v| v.abs() > 0.4),
            "{:?}",
            place.facing
        );
        for other in &around[..i] {
            let dot = place.facing[0] * other.facing[0] + place.facing[1] * other.facing[1];
            assert!(dot < 0.1, "two places on one side: {around:#?}");
        }
    }
}

#[test]
fn the_window_wall_is_low_under_the_window_and_high_beside_it() {
    let engine = loaded();
    let (under, _) = place_at(&engine, [-6.25, 0.0, -3.6]);
    assert_eq!(level(&engine, under), "low");
    let [opening] = under.openings[..] else {
        panic!("one opening: {:?}", under.openings)
    };
    let width = opening.to - opening.from;
    assert!((width - 1.5).abs() < 0.05, "{opening:?}");
    assert!((opening.bottom - 1.0).abs() < 0.05, "{opening:?}");
    assert!((opening.top - 2.0).abs() < 0.05, "{opening:?}");
    assert!(!under.moves.over.is_empty(), "{:?}", under.moves);
    for x in [-8.0, -4.0] {
        let (beside, _) = place_at(&engine, [x, 0.0, -3.6]);
        assert_eq!(level(&engine, beside), "high", "x {x}");
        assert!(beside.openings.is_empty(), "x {x}: {:?}", beside.openings);
        assert_ne!(beside.id, under.id);
    }
}

#[test]
fn the_doorway_splits_the_wall() {
    let engine = loaded();
    for z in [-3.6, -4.65] {
        place_at(&engine, [3.2, 0.0, z]);
        place_at(&engine, [6.8, 0.0, z]);
        assert_eq!(cover(&engine).spot_at([5.0, 0.0, z], 0.15), None, "z {z}");
    }
    for place in cover(&engine).places() {
        let [low, high] = [place.a[0].min(place.b[0]), place.a[0].max(place.b[0])];
        let by_the_door = (-5.0..=-3.0).contains(&place.a[2]);
        assert!(
            !(by_the_door && low < 4.8 && high > 5.2),
            "a place spans the doorway: {place:#?}"
        );
    }
}

#[test]
fn places_follow_the_ramp_and_the_stairs() {
    let engine = loaded();
    let rise = ludion_core::math::tan(20f32.to_radians());
    let ramp = [1.5, 3.0, 4.5].map(|x| ("ramp-wall", x, 1.0 + (x - 3.0) * rise));
    let stairs = [(8.5, 0.2), (9.7, 0.6), (10.9, 1.0)].map(|(x, y)| ("stairs-wall", x, y));
    for (wall, x, floor) in ramp.into_iter().chain(stairs) {
        let (place, along) = place_at(&engine, [x, floor, 1.4]);
        assert!(
            has_source(&engine, place, wall),
            "{wall} at {x}: {place:#?}"
        );
        let y = place.at(along)[1];
        assert!((y - floor).abs() < 0.1, "{wall} at {x}: floor {floor}, {y}");
    }
}

#[test]
fn the_barrel_has_a_place_and_nothing_is_reported() {
    let engine = loaded();
    assert!(
        cover(&engine)
            .places()
            .iter()
            .any(|p| has_source(&engine, p, "barrel"))
    );
    let reported: Vec<String> = log_lines(engine, 3)
        .into_iter()
        .filter_map(|line| line.diagnostic)
        .map(|d| format!("{} {}", d.code.as_str(), d.message))
        .collect();
    assert_eq!(reported, Vec::<String>::new());
}
