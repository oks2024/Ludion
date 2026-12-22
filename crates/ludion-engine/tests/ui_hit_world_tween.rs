//! The UI pick places a `UiWorldAnchor`ed element where extract draws it, world `Tween`s included.

use ludion_components::ui::{UiAnchorBehind, UiAnchorShow, UiWorldAnchor};
use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::Parent;
use ludion_engine::components::{Anchor, UiRect};
use ludion_engine::ui::{UiPointer, ui_hit, ui_pick, ui_pointer_step};
use ludion_engine::{Engine, PlaybackClock, Playhead, Transform, Tween};
use ludion_renderer::UiInstance;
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
  - name: target
    components:
      Transform:
        translation:
          - 2.0
          - 0.0
          - 0.0
";

const SIZE: [f32; 2] = [40.0, 20.0];

fn engine() -> (Engine, EntityId) {
    let mut engine = Engine::builder().build().expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let target = engine
        .world()
        .entities()
        .nth(1)
        .expect("the scene has a target");
    (engine, target)
}

fn now() -> SimTime {
    SimTime::from_ticks(0, TickRate::DEFAULT)
}

/// A `SIZE` rect on `id`, anchored to `target`.
fn anchor_rect(engine: &mut Engine, id: EntityId, target: EntityId) {
    let world = engine.world_mut();
    world
        .insert(
            id,
            UiRect {
                anchor: Anchor::Center,
                size: SIZE,
                ..UiRect::default()
            },
        )
        .unwrap();
    world
        .insert(
            id,
            UiWorldAnchor {
                show: UiAnchorShow::Always,
                behind: UiAnchorBehind::Clamp,
                margin: 0.0,
                fade: None,
                ..UiWorldAnchor::new(target)
            },
        )
        .unwrap();
}

/// The centre of the one rect extract draws.
fn drawn_centre(engine: &mut Engine) -> [f32; 2] {
    let scene = engine.extract_present_scene().expect("extracts").0;
    let rects: Vec<[f32; 4]> = scene
        .ui
        .iter()
        .filter_map(|instance| match instance {
            UiInstance::Rect { rect_px, .. } => Some(*rect_px),
            _ => None,
        })
        .collect();
    let [[x, y, w, h]] = rects[..] else {
        panic!("one rect, got {rects:?}");
    };
    [x + w * 0.5, y + h * 0.5]
}

/// Holds `id` at x = -3 on `clock`.
fn hold(engine: &mut Engine, id: EntityId, clock: PlaybackClock) {
    let mut tween: Tween = serde_json::from_value(json!({ "tracks": [
        { "field": "translation", "from": [-3.0, 0.0, 0.0], "to": [-3.0, 0.0, 0.0],
          "duration": 0.0 },
    ]}))
    .expect("a tween");
    tween.clock = clock;
    engine.world_mut().insert(id, tween).unwrap();
}

/// The rect's drawn centre before and after `target` is tweened.
fn stored_and_tweened(
    engine: &mut Engine,
    target: EntityId,
    clock: PlaybackClock,
) -> [[f32; 2]; 2] {
    let stored = drawn_centre(engine);
    hold(engine, target, clock);
    let tweened = drawn_centre(engine);
    assert!(
        (stored[0] - tweened[0]).abs() > SIZE[0] * engine.render_size().1 as f32 / 1080.0,
        "{stored:?} and {tweened:?} overlap"
    );
    [stored, tweened]
}

fn hovered(engine: &mut Engine, cursor: EntityId, position: [f32; 2]) -> Option<EntityId> {
    let pointer = UiPointer {
        position,
        viewport: engine.render_size(),
        ..UiPointer::default()
    };
    ui_pointer_step(engine.world_mut(), cursor, pointer, now()).hovered
}

#[test]
fn a_presentation_pick_follows_the_tween() {
    let (mut engine, target) = engine();
    let rect = engine.world_mut().spawn_presentation();
    anchor_rect(&mut engine, rect, target);
    let [stored, tweened] = stored_and_tweened(&mut engine, target, PlaybackClock::Real);
    let viewport = engine.render_size();

    assert!(ui_hit(engine.world(), rect, viewport, tweened, now()));
    assert!(!ui_hit(engine.world(), rect, viewport, stored, now()));
    assert_eq!(
        ui_pick(engine.world(), viewport, tweened, now()),
        Some(rect)
    );
}

#[test]
fn a_sim_cursor_follows_real_and_game_tweens() {
    for clock in [PlaybackClock::Real, PlaybackClock::Game] {
        let (mut engine, target) = engine();
        let rect = engine.world_mut().spawn();
        anchor_rect(&mut engine, rect, target);
        let cursor = engine.world_mut().spawn();
        let [stored, tweened] = stored_and_tweened(&mut engine, target, clock);

        assert_eq!(hovered(&mut engine, cursor, tweened), Some(rect));
        assert_eq!(hovered(&mut engine, cursor, stored), None);
    }
}

#[test]
fn a_sim_cursor_ignores_a_presentation_playhead() {
    let (mut engine, target) = engine();
    let rect = engine.world_mut().spawn();
    anchor_rect(&mut engine, rect, target);
    let cursor = engine.world_mut().spawn();
    let playhead = engine.world_mut().spawn_presentation();
    engine
        .world_mut()
        .insert(playhead, Playhead { at: 0.0 })
        .unwrap();
    let [stored, tweened] =
        stored_and_tweened(&mut engine, target, PlaybackClock::Playhead(playhead));
    let viewport = engine.render_size();

    assert_eq!(hovered(&mut engine, cursor, stored), Some(rect));
    assert_eq!(hovered(&mut engine, cursor, tweened), None);
    assert_eq!(
        ui_pick(engine.world(), viewport, tweened, now()),
        Some(rect)
    );
}

#[test]
fn a_child_of_a_tweened_entity_is_picked_where_it_is_drawn() {
    let (mut engine, target) = engine();
    let child = engine.world_mut().spawn();
    engine
        .world_mut()
        .insert(child, Transform::default())
        .unwrap();
    engine.world_mut().insert(child, Parent(target)).unwrap();
    let rect = engine.world_mut().spawn_presentation();
    anchor_rect(&mut engine, rect, child);
    let [stored, tweened] = stored_and_tweened(&mut engine, target, PlaybackClock::Real);
    let viewport = engine.render_size();

    assert!(ui_hit(engine.world(), rect, viewport, tweened, now()));
    assert!(!ui_hit(engine.world(), rect, viewport, stored, now()));
}
