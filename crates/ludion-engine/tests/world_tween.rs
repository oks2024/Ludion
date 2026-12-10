//! World `Tween` resolved in extract: a presentation sprite follows a `Playhead` the game drives
//! either way, nothing reaches the sim hash, and the cases it cannot apply are reported. Every case
//! extracts through `Engine::extract_present_scene`; none needs a GPU.

use ludion_core::codes::code;
use ludion_core::diagnostics::DiagnosticCode;
use ludion_core::ids::EntityId;
use ludion_ecs::{Parent, SystemCtx, World};
use ludion_engine::{Diagnostics, Engine, Name, Playhead, Sprite, Transform, Tween, TweenClock};
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_renderer::SpriteInstance;
use serde_json::json;

const SCENE: &str = "\
format: 1
seed: 3
entities:
  - name: cam
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 10.0
      Camera: {}
";

/// An engine whose presentation system advances every `Playhead` by `rate` per tick.
fn engine(rate: f64) -> Engine {
    let advance = move |world: &mut World, _: &SystemCtx| {
        let ids: Vec<EntityId> = world.presentation_entities().collect();
        for id in ids {
            if let Ok(Some(playhead)) = world.get_mut::<Playhead>(id) {
                playhead.advance(rate, 1.0);
            }
        }
    };
    let mut engine = Engine::builder()
        .presentation_system("advance_playheads", advance)
        .build()
        .expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn step(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
        .expect("the sim steps");
}

fn sprites(engine: &mut Engine) -> Vec<SpriteInstance> {
    engine.extract_present_scene().expect("extracts").0.sprites
}

fn tween(clock: TweenClock) -> Tween {
    let mut tween: Tween = serde_json::from_value(json!({ "tracks": [
        { "field": "translation", "from": [-3.0, 0.0, 0.0], "to": [3.0, 1.0, 0.0],
          "duration": 5.0, "ease": "in_out_cubic" },
        { "field": "rotation", "from": [0.0, 0.0, 0.0], "to": [0.0, 0.0, 170.0], "duration": 4.0 },
        { "field": "color", "from": [1.0, 0.0, 0.0, 1.0], "to": [0.0, 0.0, 1.0, 0.5],
          "duration": 3.0, "ease": "smooth" },
        { "field": "flash", "from": [1.0], "to": [0.0], "duration": 0.7, "repeat": "ping_pong" },
    ]}))
    .expect("a tween");
    tween.clock = clock;
    tween
}

fn flat_sprite() -> Sprite {
    Sprite {
        billboard: false,
        ..Sprite::default()
    }
}

/// A presentation sprite tweened on its own presentation playhead, starting at `at`.
fn spawn_tweened(engine: &mut Engine, at: f64) -> EntityId {
    let world = engine.world_mut();
    let playhead = world.spawn_presentation();
    world.insert(playhead, Playhead { at }).unwrap();
    let sprite = world.spawn_presentation();
    world.insert(sprite, Transform::default()).unwrap();
    world.insert(sprite, flat_sprite()).unwrap();
    world
        .insert(sprite, tween(TweenClock::Playhead(playhead)))
        .unwrap();
    playhead
}

/// Every drawn number a tween can move, as bits.
fn bits(sprite: &SpriteInstance) -> Vec<u32> {
    [sprite.center, sprite.right, sprite.up]
        .iter()
        .flat_map(|v| v.to_array())
        .chain(sprite.color)
        .chain([sprite.flash])
        .map(f32::to_bits)
        .collect()
}

#[test]
fn forward_a_jump_and_a_rewind_draw_the_same_sprite() {
    let drawn = |rate: f64, start: f64, ticks: u64| {
        let mut engine = engine(rate);
        let playhead = spawn_tweened(&mut engine, start);
        step(&mut engine, ticks);
        let world = engine.world();
        if start != 90.0 {
            assert_eq!(world.get::<Playhead>(playhead).unwrap().unwrap().at, 150.25);
        }
        let sprites = sprites(&mut engine);
        assert_eq!(sprites.len(), 1);
        bits(&sprites[0])
    };
    let forward = drawn(0.25, 0.0, 601);
    let jumped = drawn(0.0, 150.25, 1);
    let rewound = drawn(-1.0, 300.25, 150);
    assert_eq!(forward, jumped);
    assert_eq!(forward, rewound);
    assert_ne!(forward, drawn(0.0, 90.0, 1));
}

#[test]
fn a_tween_and_its_playhead_do_not_move_the_sim_hash() {
    let mut with = engine(0.5);
    let mut without = engine(0.5);
    spawn_tweened(&mut with, 0.0);
    step(&mut with, 8);
    step(&mut without, 8);
    assert_eq!(sprites(&mut with).len(), 1);
    assert_eq!(with.world_hash().unwrap(), without.world_hash().unwrap());
}

fn reported(engine: &Engine, code: DiagnosticCode) -> usize {
    engine
        .world()
        .resource::<Diagnostics>()
        .map_or(0, |diagnostics| diagnostics.reported(code).count())
}

#[test]
fn an_unusable_playhead_or_field_draws_the_stored_values_and_reports() {
    let mut engine = engine(0.0);
    let world = engine.world_mut();
    let dead = world.spawn_presentation();
    world.insert(dead, Playhead { at: 150.0 }).unwrap();
    world.despawn(dead).unwrap();
    let bare = world.spawn_presentation();
    let stored = Transform {
        translation: [1.0, 2.0, 0.0],
        ..Transform::default()
    };
    for clock in [dead, bare] {
        let sprite = world.spawn_presentation();
        world.insert(sprite, stored).unwrap();
        world.insert(sprite, flat_sprite()).unwrap();
        world
            .insert(sprite, tween(TweenClock::Playhead(clock)))
            .unwrap();
    }
    let spriteless = world.spawn_presentation();
    world.insert(spriteless, Transform::default()).unwrap();
    world.insert(spriteless, tween(TweenClock::Real)).unwrap();

    let drawn = sprites(&mut engine);
    assert_eq!(drawn.len(), 2);
    for sprite in &drawn {
        assert_eq!(sprite.center.to_array(), stored.translation);
        assert_eq!(sprite.color, Sprite::default().color);
        assert_eq!(sprite.flash, 0.0);
    }
    sprites(&mut engine);
    assert_eq!(reported(&engine, code::TWEEN_PLAYHEAD_UNRESOLVED), 2);
    assert_eq!(reported(&engine, code::TWEEN_FIELD_UNSUPPORTED), 1);
}

#[test]
fn a_bad_track_fails_the_load_with_l1640() {
    let scene = format!(
        "{SCENE}  - name: bad
    components:
      Tween:
        tracks:
          - field: translation
            from:
              - 0.0
            to:
              - 1.0
              - 1.0
              - 1.0
"
    );
    let errors = Engine::builder()
        .build()
        .unwrap()
        .load_inline_scene(&scene)
        .expect_err("the load is refused");
    assert!(
        errors.iter().any(|d| d.code == code::TWEEN_INVALID
            && d.path.as_deref() == Some("/entities/1/components/Tween/tracks/0/from")),
        "{errors:?}"
    );
}

#[test]
fn a_child_follows_its_tweened_parent() {
    let scene = format!(
        "{SCENE}  - name: carrier
    components:
      Transform: {{}}
      Tween:
        tracks:
          - field: translation
            from:
              - 0.0
              - 0.0
              - 0.0
            to:
              - 4.0
              - 0.0
              - 0.0
  - name: rider
    components:
      Transform:
        translation:
          - 0.0
          - 1.0
          - 0.0
      Sprite: {{}}
"
    );
    let mut engine = Engine::builder().build().unwrap();
    engine.load_inline_scene(&scene).expect("the scene loads");
    let named = |engine: &Engine, wanted: &str| {
        let world = engine.world();
        world
            .entities()
            .find(|&id| {
                world
                    .get::<Name>(id)
                    .ok()
                    .flatten()
                    .is_some_and(|name| name.0 == wanted)
            })
            .expect("named")
    };
    let carrier = named(&engine, "carrier");
    let rider = named(&engine, "rider");
    engine.world_mut().insert(rider, Parent(carrier)).unwrap();
    step(&mut engine, 30);
    assert_eq!(sprites(&mut engine)[0].center.to_array(), [2.0, 1.0, 0.0]);
}

#[test]
fn the_gallery_scene_draws_the_same_sprites_reached_by_scrubbing_back() {
    let mut engine = Engine::builder().build().unwrap();
    engine
        .load_inline_scene(include_str!("../../../examples/gallery/world-tweens.yaml"))
        .expect("the scene loads");
    let drawn =
        |engine: &mut Engine| -> Vec<Vec<u32>> { sprites(engine).iter().map(bits).collect() };
    let direct = drawn(&mut engine);
    assert_eq!(direct.len(), 4);

    let playhead = engine
        .world()
        .presentation_entities()
        .find(|&id| matches!(engine.world().get::<Playhead>(id), Ok(Some(_))))
        .expect("the scene has a playhead");
    let at = |engine: &mut Engine, write: &dyn Fn(&mut Playhead)| {
        write(
            engine
                .world_mut()
                .get_mut::<Playhead>(playhead)
                .unwrap()
                .unwrap(),
        );
    };
    at(&mut engine, &|p| p.at = 400.0);
    assert_ne!(drawn(&mut engine), direct);
    at(&mut engine, &|p| {
        for _ in 0..249 {
            p.advance(-1.0, 1.0);
        }
        p.advance(-1.0, 0.75);
        assert_eq!(p.at, 150.25);
    });

    assert_eq!(drawn(&mut engine), direct);
    assert_eq!(reported(&engine, code::TWEEN_PLAYHEAD_UNRESOLVED), 0);
    assert_eq!(reported(&engine, code::TWEEN_FIELD_UNSUPPORTED), 0);
}
