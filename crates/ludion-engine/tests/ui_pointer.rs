//! UI pointer routing (`Plan/ui-panels.md` P1–P6): `ui_pick` against a brute force over `ui_hit`,
//! hover and click over a 24-card grid and an order menu, the consumed flag through a drag, the
//! cursor-kind rule, and identical hash traces on rerun, across thread counts and through a snapshot
//! restore. Drag and drop (D1–D4): the threshold, a same-tick release, drop targets, the ghost and
//! the ghosts refused, focus held on the source, cancellation, despawns mid-drag, and the same hash
//! identities mid-drag.
//!
//! The `ui_pick` benchmark is ignored; run it with
//! `cargo test -p ludion-engine --release --test it ui_pointer -- --ignored --nocapture`.

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::Engine;
use ludion_engine::components::{
    Camera, Transform, UiClipShape, UiDraggable, UiDropTarget, UiFocus, UiFocusGroup, UiFocusState,
    UiFocusable, UiGroup, UiLayout, UiLayoutDirection, UiList, UiListItem, UiPointerState,
    UiRadial, UiRect, UiShape, UiSpan, UiText, UiWorldAnchor,
};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::ui::{
    UiActivation, UiDrop, UiFocusNav, UiPointer, UiPointerResult, ui_focus_step, ui_hit, ui_layout,
    ui_pick, ui_pointer_step,
};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::{InputEvent, InputState, MouseButton};
use serde_json::Value;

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

/// Panel A: a 6-column grid of 140 × 180 cards, 10 gap and padding, two rows shown.
const GRID_SIZE: [f32; 2] = [910.0, 390.0];
const CARD: [f32; 2] = [140.0, 180.0];
const VIEWPORT: (u32, u32) = (1920, 1080);
/// Nothing is drawn here.
const EMPTY: [f32; 2] = [1700.0, 900.0];

struct Ui {
    grid: EntityId,
    cards: Vec<EntityId>,
    /// Each card's drawn face: a `fill_group` rect in the card.
    faces: Vec<EntityId>,
    /// Five text rows, then the list.
    rows: Vec<EntityId>,
    list: EntityId,
    cursor: EntityId,
}

fn build(world: &mut World) -> Ui {
    build_with(world, World::spawn)
}

/// The two panels and a cursor, every entity made by `spawn`.
fn build_with(world: &mut World, spawn: fn(&mut World) -> EntityId) -> Ui {
    let grid = spawn(world);
    world
        .insert(
            grid,
            UiGroup {
                size: GRID_SIZE,
                clip: UiClipShape::Rect,
                ..UiGroup::default()
            },
        )
        .unwrap();
    world
        .insert(
            grid,
            UiLayout {
                direction: UiLayoutDirection::Grid,
                columns: 6,
                gap: 10.0,
                padding: 10.0,
                ..UiLayout::default()
            },
        )
        .unwrap();
    world.insert(grid, UiFocusGroup::default()).unwrap();
    let mut cards = Vec::new();
    let mut faces = Vec::new();
    for _ in 0..24 {
        let card = spawn(world);
        world
            .insert(
                card,
                UiGroup {
                    size: CARD,
                    group: Some(grid),
                    ..UiGroup::default()
                },
            )
            .unwrap();
        world.insert(card, UiFocusable {}).unwrap();
        let face = spawn(world);
        world
            .insert(
                face,
                UiRect {
                    group: Some(card),
                    fill_group: true,
                    ..UiRect::default()
                },
            )
            .unwrap();
        cards.push(card);
        faces.push(face);
    }

    let menu = spawn(world);
    world
        .insert(
            menu,
            UiGroup {
                offset: [1000.0, 0.0],
                size: [300.0, 400.0],
                ..UiGroup::default()
            },
        )
        .unwrap();
    world
        .insert(
            menu,
            UiLayout {
                gap: 4.0,
                padding: 8.0,
                ..UiLayout::default()
            },
        )
        .unwrap();
    world
        .insert(
            menu,
            UiFocusGroup {
                order: 1,
                last: None,
            },
        )
        .unwrap();
    let mut rows: Vec<EntityId> = (0..5)
        .map(|i| {
            let row = spawn(world);
            world
                .insert(
                    row,
                    UiText {
                        text: format!("ORDER {i}"),
                        group: Some(menu),
                        ..UiText::default()
                    },
                )
                .unwrap();
            world.insert(row, UiFocusable {}).unwrap();
            row
        })
        .collect();
    let list = spawn(world);
    let item = |text: &str, enabled: bool| UiListItem {
        text: text.to_string(),
        enabled,
        ..UiListItem::default()
    };
    world
        .insert(
            list,
            UiList {
                items: vec![
                    item("HOLD", true),
                    item("MOVE", true),
                    item("RETREAT", false),
                    item("ATTACK", true),
                ],
                group: Some(menu),
                ..UiList::default()
            },
        )
        .unwrap();
    world.insert(list, UiFocusable {}).unwrap();
    rows.push(list);

    let cursor = spawn(world);
    world.insert(cursor, UiFocus::default()).unwrap();
    Ui {
        grid,
        cards,
        faces,
        rows,
        list,
        cursor,
    }
}

fn setup() -> (Engine, Ui) {
    let mut engine = Engine::builder().build().expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let ui = build(engine.world_mut());
    (engine, ui)
}

fn now() -> SimTime {
    SimTime::from_ticks(0, TickRate::DEFAULT)
}

fn at(position: [f32; 2]) -> UiPointer {
    UiPointer {
        position,
        viewport: VIEWPORT,
        ..UiPointer::default()
    }
}

fn down(position: [f32; 2]) -> UiPointer {
    UiPointer {
        pressed: true,
        held: true,
        ..at(position)
    }
}

fn held(position: [f32; 2]) -> UiPointer {
    UiPointer {
        held: true,
        ..at(position)
    }
}

fn up(position: [f32; 2]) -> UiPointer {
    UiPointer {
        released: true,
        ..at(position)
    }
}

fn step(engine: &mut Engine, ui: &Ui, pointer: UiPointer) -> UiPointerResult {
    ui_pointer_step(engine.world_mut(), ui.cursor, pointer, now())
}

fn pointer_state(engine: &Engine, cursor: EntityId) -> Option<UiPointerState> {
    engine
        .world()
        .get::<UiPointerState>(cursor)
        .unwrap()
        .copied()
}

fn focused(engine: &Engine, ui: &Ui) -> Option<EntityId> {
    engine
        .world()
        .get::<UiFocusState>(ui.cursor)
        .unwrap()
        .and_then(|s| s.focused)
}

fn scroll(engine: &Engine, ui: &Ui) -> f32 {
    engine
        .world()
        .get::<UiLayout>(ui.grid)
        .unwrap()
        .unwrap()
        .scroll
}

/// Card `k`'s centre in render-target pixels: the grid sits at the top-left corner and the canvas
/// is 1080 tall, so slot units are pixels at both test extents.
fn card_centre(engine: &Engine, ui: &Ui, k: usize) -> [f32; 2] {
    let layout = engine
        .world()
        .get::<UiLayout>(ui.grid)
        .unwrap()
        .unwrap()
        .clone();
    let s = ui_layout(&layout, GRID_SIZE, &[CARD; 24], &[]).slots[k];
    [s[0] + s[2] / 2.0, s[1] + s[3] / 2.0]
}

/// The greatest `order` among `id`'s UI components, whether or not they are hit.
fn order_of(world: &World, id: EntityId) -> Option<i32> {
    let mut orders = Vec::new();
    if let Some(c) = world.get::<UiRect>(id).unwrap() {
        orders.push(c.order);
    }
    if let Some(c) = world.get::<UiText>(id).unwrap() {
        orders.push(c.order);
    }
    if let Some(c) = world.get::<UiList>(id).unwrap() {
        orders.push(c.order);
    }
    if let Some(c) = world.get::<UiShape>(id).unwrap() {
        orders.push(c.order);
    }
    if let Some(c) = world.get::<UiRadial>(id).unwrap() {
        orders.push(c.order);
    }
    orders.into_iter().max()
}

/// The topmost element under `cursor` by a per-element `ui_hit` loop. Every element in these scenes
/// carries one UI component, so its order is that component's.
fn brute_pick(world: &World, viewport: (u32, u32), cursor: [f32; 2]) -> Option<EntityId> {
    let ids: Vec<EntityId> = world
        .entities()
        .chain(world.presentation_entities())
        .collect();
    ids.into_iter()
        .filter(|&id| ui_hit(world, id, viewport, cursor, now()))
        .filter_map(|id| order_of(world, id).map(|order| (order, id)))
        .max()
        .map(|(_, id)| id)
}

/// Asserts `ui_pick == brute_pick` on a 40 px lattice and returns every picked element.
fn assert_pick_matches(world: &World, viewport: (u32, u32)) -> Vec<(EntityId, [f32; 2])> {
    let mut picked = Vec::new();
    let mut y = 0.0;
    while y < viewport.1 as f32 {
        let mut x = 0.0;
        while x < viewport.0 as f32 {
            let p = [x + 5.0, y + 5.0];
            let pick = ui_pick(world, viewport, p, now());
            assert_eq!(
                pick,
                brute_pick(world, viewport, p),
                "at {p:?} in {viewport:?}"
            );
            if let Some(id) = pick {
                picked.push((id, p));
            }
            x += 40.0;
        }
        y += 40.0;
    }
    picked
}

#[test]
fn pick_equals_brute_force_at_16_9_and_21_9() {
    let (mut engine, ui) = setup();
    let world = engine.world_mut();
    // A higher-order rect over card 0's lower half: topmost wins.
    let overlay = world.spawn();
    world
        .insert(
            overlay,
            UiRect {
                offset: [20.0, 100.0],
                size: [120.0, 60.0],
                order: 5,
                ..UiRect::default()
            },
        )
        .unwrap();
    // A hidden panel over the menu: never picked.
    let hidden = world.spawn();
    world
        .insert(
            hidden,
            UiGroup {
                offset: [1000.0, 0.0],
                size: [300.0, 400.0],
                visible: false,
                ..UiGroup::default()
            },
        )
        .unwrap();
    let blind = world.spawn();
    world
        .insert(
            blind,
            UiRect {
                group: Some(hidden),
                fill_group: true,
                order: 9,
                ..UiRect::default()
            },
        )
        .unwrap();

    for viewport in [(1920, 1080), (2560, 1080)] {
        let picked = assert_pick_matches(engine.world(), viewport);
        assert!(picked.iter().any(|&(id, _)| id == overlay));
        assert!(picked.iter().any(|&(id, _)| id == ui.faces[0]));
        assert!(picked.iter().any(|&(id, _)| id == ui.list));
        assert!(picked.iter().all(|&(id, _)| id != blind));
        assert_eq!(
            ui_pick(engine.world(), viewport, [80.0, 130.0], now()),
            Some(overlay)
        );
    }

    // Half a row scrolled: row 0 is cut by the clip, row 3 is culled.
    engine
        .world_mut()
        .get_mut::<UiLayout>(ui.grid)
        .unwrap()
        .unwrap()
        .scroll = 95.0;
    for viewport in [(1920, 1080), (2560, 1080)] {
        let picked = assert_pick_matches(engine.world(), viewport);
        let row0 = &ui.faces[..6];
        let row3 = &ui.faces[18..];
        assert!(picked.iter().any(|(id, _)| row0.contains(id)));
        assert!(
            picked
                .iter()
                .filter(|(id, _)| row0.contains(id))
                .all(|&(_, p)| p[1] < 95.0),
            "a clipped row is picked only inside the clip"
        );
        assert!(picked.iter().all(|(id, _)| !row3.contains(id)));
        assert!(
            picked
                .iter()
                .filter(|(id, _)| ui.faces.contains(id))
                .all(|&(_, p)| p[1] < GRID_SIZE[1])
        );
    }
}

#[test]
fn a_card_centre_hovers_its_card_and_focuses_it() {
    let (mut engine, ui) = setup();
    for k in 0..12 {
        let c = card_centre(&engine, &ui, k);
        let result = step(&mut engine, &ui, at(c));
        assert_eq!(result.hovered, Some(ui.faces[k]));
        assert_eq!(result.item, Some(ui.cards[k]), "card {k}");
        assert!(result.consumed);
        assert_eq!(focused(&engine, &ui), Some(ui.cards[k]));
    }
    assert_eq!(scroll(&engine, &ui), 0.0, "the pointer never scrolls");

    // A resting mouse never re-steals focus from the pad.
    let c = card_centre(&engine, &ui, 7);
    step(&mut engine, &ui, at(c));
    assert_eq!(focused(&engine, &ui), Some(ui.cards[7]));
    let nav = UiFocusNav {
        right: true,
        ..UiFocusNav::default()
    };
    ui_focus_step(engine.world_mut(), ui.cursor, nav, TickRate::DEFAULT);
    assert_eq!(focused(&engine, &ui), Some(ui.cards[8]));
    for _ in 0..5 {
        step(&mut engine, &ui, at(c));
        assert_eq!(focused(&engine, &ui), Some(ui.cards[8]));
    }
    // Moving onto another card does.
    let other = card_centre(&engine, &ui, 2);
    step(&mut engine, &ui, at(other));
    assert_eq!(focused(&engine, &ui), Some(ui.cards[2]));
    // A press on the item under a resting mouse focuses it again.
    let idle = UiFocusNav::default();
    ui_focus_step(engine.world_mut(), ui.cursor, idle, TickRate::DEFAULT);
    ui_focus_step(engine.world_mut(), ui.cursor, nav, TickRate::DEFAULT);
    assert_eq!(focused(&engine, &ui), Some(ui.cards[3]));
    step(&mut engine, &ui, down(other));
    assert_eq!(focused(&engine, &ui), Some(ui.cards[2]));
    assert_eq!(scroll(&engine, &ui), 0.0, "the pointer never scrolls");
}

/// One point per list line, by sweeping the list's column on a scratch copy of the scene.
fn line_points() -> Vec<(u32, [f32; 2])> {
    let (mut engine, ui) = setup();
    let x = (1000..1300)
        .step_by(2)
        .map(|x| x as f32)
        .find(|&x| {
            (0..400)
                .any(|y| ui_pick(engine.world(), VIEWPORT, [x, y as f32], now()) == Some(ui.list))
        })
        .expect("the list is drawn")
        // Past the panel padding, onto the text.
        + 40.0;
    let mut points: Vec<(u32, [f32; 2])> = Vec::new();
    for y in 0..400 {
        let p = [x, y as f32 + 0.5];
        let state = step(&mut engine, &ui, at(p));
        if state.hovered != Some(ui.list) {
            continue;
        }
        let line = pointer_state(&engine, ui.cursor).and_then(|s| s.line);
        if let Some(line) = line
            && !points.iter().any(|&(l, _)| l == line)
        {
            points.push((line, [x, p[1] + 3.0]));
        }
    }
    points
}

fn line_point(points: &[(u32, [f32; 2])], line: u32) -> [f32; 2] {
    points
        .iter()
        .find(|&&(l, _)| l == line)
        .unwrap_or_else(|| panic!("line {line} found in {points:?}"))
        .1
}

#[test]
fn a_click_activates_the_pressed_item() {
    let (mut engine, ui) = setup();
    let a = card_centre(&engine, &ui, 4);
    let b = card_centre(&engine, &ui, 5);
    assert_eq!(step(&mut engine, &ui, down(a)).activation, None);
    assert_eq!(
        step(&mut engine, &ui, up(a)).activation,
        Some(UiActivation {
            item: ui.cards[4],
            index: None
        })
    );
    // Dragged off before the release: no activation.
    step(&mut engine, &ui, down(a));
    step(&mut engine, &ui, held(b));
    assert_eq!(step(&mut engine, &ui, up(b)).activation, None);
    // A text row is its own item.
    let row = ui.rows[0];
    let row_point = (1000..1300)
        .flat_map(|x| (0..60).map(move |y| [x as f32, y as f32]))
        .find(|&p| ui_pick(engine.world(), VIEWPORT, p, now()) == Some(row))
        .expect("the first row is drawn");
    step(&mut engine, &ui, down(row_point));
    assert_eq!(
        step(&mut engine, &ui, up(row_point)).activation,
        Some(UiActivation {
            item: row,
            index: None
        })
    );
}

#[test]
fn a_list_line_click_and_hover() {
    let points = line_points();
    assert_eq!(points.len(), 4, "every line is reachable: {points:?}");
    let (mut engine, ui) = setup();
    let selected = |engine: &Engine| {
        engine
            .world()
            .get::<UiList>(ui.list)
            .unwrap()
            .unwrap()
            .selected
    };

    step(&mut engine, &ui, at(line_point(&points, 3)));
    assert_eq!(focused(&engine, &ui), Some(ui.list));
    assert_eq!(selected(&engine), 3, "hover moves selected");
    step(&mut engine, &ui, at(line_point(&points, 1)));
    assert_eq!(selected(&engine), 1);
    step(&mut engine, &ui, at(line_point(&points, 2)));
    assert_eq!(selected(&engine), 1, "a disabled line is not selected");

    let p = line_point(&points, 3);
    step(&mut engine, &ui, down(p));
    assert_eq!(
        step(&mut engine, &ui, up(p)).activation,
        Some(UiActivation {
            item: ui.list,
            index: Some(3)
        })
    );
    let p = line_point(&points, 2);
    step(&mut engine, &ui, down(p));
    assert_eq!(
        step(&mut engine, &ui, up(p)).activation,
        None,
        "a disabled line activates nothing"
    );
    // Pressed on one line, released on another of the same list: the list item activates the
    // released-on line.
    step(&mut engine, &ui, down(line_point(&points, 0)));
    assert_eq!(
        step(&mut engine, &ui, up(line_point(&points, 1))).activation,
        Some(UiActivation {
            item: ui.list,
            index: Some(1)
        })
    );
}

#[test]
fn a_press_on_a_resting_mouse_activates_the_highlighted_line() {
    let points = line_points();
    let (mut engine, ui) = setup();
    let selected = |engine: &Engine| {
        engine
            .world()
            .get::<UiList>(ui.list)
            .unwrap()
            .unwrap()
            .selected
    };
    let p = line_point(&points, 3);
    step(&mut engine, &ui, at(p));
    assert_eq!(focused(&engine, &ui), Some(ui.list));
    assert_eq!(selected(&engine), 3);
    // The pad moves the highlight off the line under the resting mouse.
    let up_nav = UiFocusNav {
        up: true,
        ..UiFocusNav::default()
    };
    ui_focus_step(engine.world_mut(), ui.cursor, up_nav, TickRate::DEFAULT);
    assert_eq!(selected(&engine), 1, "up skips the disabled line");
    step(&mut engine, &ui, at(p));
    assert_eq!(
        selected(&engine),
        1,
        "a resting mouse does not steal it back"
    );
    step(&mut engine, &ui, down(p));
    assert_eq!(
        selected(&engine),
        3,
        "the press highlights the line it lands on"
    );
    assert_eq!(
        step(&mut engine, &ui, up(p)).activation,
        Some(UiActivation {
            item: ui.list,
            index: Some(3)
        }),
        "the activated line is the highlighted one"
    );
}

#[test]
fn consumed_covers_hover_and_a_drag_through_its_release() {
    let (mut engine, ui) = setup();
    let card = card_centre(&engine, &ui, 0);
    assert!(step(&mut engine, &ui, at(card)).consumed);
    assert!(!step(&mut engine, &ui, at(EMPTY)).consumed);

    assert!(step(&mut engine, &ui, down(card)).consumed);
    assert!(step(&mut engine, &ui, held(EMPTY)).consumed, "dragged off");
    let release = step(&mut engine, &ui, up(EMPTY));
    assert!(release.consumed, "the release tick is UI's");
    assert_eq!(release.activation, None);
    assert!(
        !step(&mut engine, &ui, at(EMPTY)).consumed,
        "the tick after"
    );
    assert_eq!(
        pointer_state(&engine, ui.cursor),
        Some(UiPointerState::default())
    );

    // A press on empty screen dragged onto UI: consumed by the hover only.
    assert!(!step(&mut engine, &ui, down(EMPTY)).consumed);
    let over = step(&mut engine, &ui, held(card));
    assert!(over.consumed);
    assert_eq!(pointer_state(&engine, ui.cursor).unwrap().press, None);
    assert!(!step(&mut engine, &ui, held(EMPTY)).consumed);
    let release = step(&mut engine, &ui, up(EMPTY));
    assert!(!release.consumed);

    // A non-finite position hits nothing.
    assert!(!step(&mut engine, &ui, at([f32::NAN, 10.0])).consumed);
}

#[test]
fn a_presentation_overlay_does_not_block_a_sim_cursor() {
    let (mut engine, ui) = setup();
    let card = card_centre(&engine, &ui, 1);
    let world = engine.world_mut();
    let overlay = world.spawn_presentation();
    world
        .insert(
            overlay,
            UiRect {
                offset: [card[0] - 20.0, card[1] - 20.0],
                size: [40.0, 40.0],
                order: 50,
                ..UiRect::default()
            },
        )
        .unwrap();
    assert_eq!(
        ui_pick(engine.world(), VIEWPORT, card, now()),
        Some(overlay)
    );
    let result = step(&mut engine, &ui, at(card));
    assert_eq!(result.hovered, Some(ui.faces[1]));
    assert_eq!(result.item, Some(ui.cards[1]));
}

#[test]
fn a_sim_cursor_never_stores_a_presentation_id() {
    let (mut engine, ui) = setup();
    let world = engine.world_mut();
    let lone = world.spawn_presentation();
    world
        .insert(
            lone,
            UiRect {
                offset: [1500.0, 700.0],
                size: [100.0, 100.0],
                ..UiRect::default()
            },
        )
        .unwrap();
    let p = [1550.0, 750.0];
    assert_eq!(ui_pick(engine.world(), VIEWPORT, p, now()), Some(lone));
    for pointer in [at(p), down(p), held(p), up(p)] {
        let result = step(&mut engine, &ui, pointer);
        assert_eq!(result, UiPointerResult::default());
    }
    assert_eq!(pointer_state(&engine, ui.cursor), None, "nothing written");
}

/// The cursor a phase test's system steps.
struct Cursor(EntityId);

fn step_over_card(world: &mut World, ctx: &SystemCtx) {
    let cursor = world.resource::<Cursor>().unwrap().0;
    ui_pointer_step(world, cursor, down([85.0, 100.0]), ctx.time);
}

fn presentation_menu(presentation: bool) -> (Engine, Ui) {
    let builder = Engine::builder();
    let builder = if presentation {
        builder.presentation_system("step_over_card", step_over_card)
    } else {
        builder.system("step_over_card", step_over_card)
    };
    let mut engine = builder.build().expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let ui = build_with(engine.world_mut(), World::spawn_presentation);
    engine.world_mut().insert_resource(Cursor(ui.cursor));
    (engine, ui)
}

fn phase_warnings(engine: &Engine) -> usize {
    engine
        .world()
        .resource::<Diagnostics>()
        .unwrap()
        .reported(code::UI_POINTER_PHASE)
        .count()
}

#[test]
fn a_presentation_cursor_stepped_from_a_sim_system_warns_once() {
    let (mut engine, ui) = presentation_menu(false);
    engine.advance_live();
    engine.advance_live();
    assert_eq!(phase_warnings(&engine), 1, "L1627 once across two steps");
    assert_eq!(
        pointer_state(&engine, ui.cursor),
        None,
        "nothing is written"
    );
    assert_eq!(focused(&engine, &ui), None);
}

#[test]
fn a_presentation_cursor_stepped_from_a_presentation_system_routes() {
    let (mut engine, ui) = presentation_menu(true);
    engine.advance_live();
    assert_eq!(phase_warnings(&engine), 0);
    let state = pointer_state(&engine, ui.cursor).expect("written");
    assert_eq!(state.item, Some(ui.cards[0]));
    assert_eq!(state.press, Some(ui.faces[0]));
    assert!(state.consumed);
    assert_eq!(focused(&engine, &ui), Some(ui.cards[0]));
}

/// A sim cursor, the pointer a sim system steps it with, and what the step returned.
struct Probe {
    cursor: EntityId,
    pointer: UiPointer,
    result: UiPointerResult,
}

fn step_probe(world: &mut World, ctx: &SystemCtx) {
    let (cursor, pointer) = {
        let probe = world.resource::<Probe>().unwrap();
        (probe.cursor, probe.pointer)
    };
    let result = ui_pointer_step(world, cursor, pointer, ctx.time);
    world.resource_mut::<Probe>().unwrap().result = result;
}

/// A world-anchored rect on a sim target, a screen-anchored card and a sim cursor stepped from a
/// sim system; the only `Camera` is on a presentation entity when `presentation_camera`.
/// Returns the anchored rect, the card, and a point over each as `ui_pick` sees it from the host.
fn anchored_scene(
    presentation_camera: bool,
    anchored_ui: bool,
) -> (Engine, EntityId, EntityId, [f32; 2], [f32; 2]) {
    let mut engine = Engine::builder()
        .system("step_probe", step_probe)
        .build()
        .expect("boots");
    engine
        .load_inline_scene("format: 1\nseed: 3\nentities: []\n")
        .expect("the scene loads");
    let world = engine.world_mut();
    let camera = if presentation_camera {
        world.spawn_presentation()
    } else {
        world.spawn()
    };
    world
        .insert(
            camera,
            Transform {
                translation: [0.0, 0.0, 10.0],
                ..Transform::default()
            },
        )
        .unwrap();
    world.insert(camera, Camera::default()).unwrap();
    let target = world.spawn();
    world
        .insert(
            target,
            Transform {
                translation: [1.0, 0.5, 0.0],
                ..Transform::default()
            },
        )
        .unwrap();
    let anchored = world.spawn();
    world
        .insert(
            anchored,
            UiRect {
                size: [200.0, 200.0],
                order: 3,
                ..UiRect::default()
            },
        )
        .unwrap();
    if anchored_ui {
        world.insert(anchored, UiWorldAnchor::new(target)).unwrap();
    }
    let card = world.spawn();
    world
        .insert(
            card,
            UiRect {
                offset: [1600.0, 900.0],
                size: [100.0, 100.0],
                ..UiRect::default()
            },
        )
        .unwrap();
    let cursor = world.spawn();
    world.insert_resource(Probe {
        cursor,
        pointer: at(EMPTY),
        result: UiPointerResult::default(),
    });
    let over = |id: EntityId| {
        (0..VIEWPORT.0)
            .step_by(10)
            .flat_map(|x| {
                (0..VIEWPORT.1)
                    .step_by(10)
                    .map(move |y| [x as f32, y as f32])
            })
            .find(|&p| ui_pick(engine.world(), VIEWPORT, p, now()) == Some(id))
            .expect("drawn")
    };
    let (a, c) = (over(anchored), over(card));
    (engine, anchored, card, a, c)
}

fn probe_at(engine: &mut Engine, p: [f32; 2]) -> UiPointerResult {
    engine.world_mut().resource_mut::<Probe>().unwrap().pointer = at(p);
    engine.advance_live();
    engine.world().resource::<Probe>().unwrap().result.clone()
}

#[test]
fn a_sim_cursor_without_a_sim_camera_skips_world_anchored_ui_and_warns_once() {
    let (mut engine, _, card, a, c) = anchored_scene(true, true);
    for _ in 0..3 {
        assert_eq!(
            probe_at(&mut engine, a).hovered,
            None,
            "the anchored rect is skipped"
        );
        assert_eq!(probe_at(&mut engine, c).hovered, Some(card));
    }
    assert_eq!(phase_warnings(&engine), 1, "L1627 once over several ticks");
}

#[test]
fn a_sim_cursor_without_a_sim_camera_and_no_anchored_ui_does_not_warn() {
    let (mut engine, plain, card, a, c) = anchored_scene(true, false);
    for _ in 0..3 {
        assert_eq!(probe_at(&mut engine, a).hovered, Some(plain));
        assert_eq!(probe_at(&mut engine, c).hovered, Some(card));
    }
    assert_eq!(phase_warnings(&engine), 0);
}

#[test]
fn a_sim_cursor_with_a_sim_camera_hovers_world_anchored_ui_where_it_draws() {
    let (mut engine, anchored, card, a, c) = anchored_scene(false, true);
    assert_eq!(probe_at(&mut engine, a).hovered, Some(anchored));
    assert_eq!(probe_at(&mut engine, c).hovered, Some(card));
    assert_eq!(phase_warnings(&engine), 0);
}

#[test]
fn an_entity_ranks_by_the_orders_of_its_components_under_the_cursor() {
    let mut world = World::new();
    let low = world.spawn();
    world.insert(low, UiRect::default()).unwrap();
    world
        .insert(
            low,
            UiText {
                text: "FAR".to_string(),
                offset: [1500.0, 900.0],
                order: 9,
                ..UiText::default()
            },
        )
        .unwrap();
    let mid = world.spawn();
    world
        .insert(
            mid,
            UiRect {
                order: 5,
                ..UiRect::default()
            },
        )
        .unwrap();
    assert_eq!(ui_pick(&world, VIEWPORT, [50.0, 50.0], now()), Some(mid));
}

#[test]
fn no_write_when_idle() {
    let (mut engine, ui) = setup();
    let card = card_centre(&engine, &ui, 3);
    step(&mut engine, &ui, at(card));
    let first = engine.world_hash().unwrap();
    for _ in 0..10 {
        step(&mut engine, &ui, at(card));
        assert_eq!(engine.world_hash().unwrap(), first);
    }
    let (mut engine, ui) = setup();
    let first = engine.world_hash().unwrap();
    for _ in 0..10 {
        step(&mut engine, &ui, at(EMPTY));
        assert_eq!(engine.world_hash().unwrap(), first);
    }
    assert_eq!(pointer_state(&engine, ui.cursor), None);
}

/// Drives every cursor from the frame number: a sweep across the cards and the menu, a press on a
/// card dragged off and released (the snapshot lands mid-drag), and a click on a card, every 40
/// frames.
fn pointer_driver(world: &mut World, ctx: &SystemCtx) {
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    let f = ctx.frame.0 % 40;
    let x = 30.0 + f as f32 * 32.0;
    let pointer = UiPointer {
        position: [x, 100.0 + (f % 4) as f32 * 60.0],
        viewport: VIEWPORT,
        pressed: f == 5 || f == 30,
        held: (5..25).contains(&f) || f == 30,
        released: f == 25 || f == 31,
        ..UiPointer::default()
    };
    for cursor in cursors {
        ui_pointer_step(world, cursor, pointer, ctx.time);
    }
}

fn scripted_bare() -> Engine {
    let mut engine = Engine::builder()
        .system("pointer_driver", pointer_driver)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn scripted() -> Engine {
    let mut engine = scripted_bare();
    build(engine.world_mut());
    engine
}

fn trace(engine: &mut Engine, n: u64) -> Vec<u64> {
    (0..n)
        .map(|_| {
            engine.advance_live();
            engine.world_hash().unwrap().as_u64()
        })
        .collect()
}

#[test]
fn rerun_same_hash_trace() {
    let a = trace(&mut scripted(), 120);
    let b = trace(&mut scripted(), 120);
    assert_eq!(a, b);
    assert!(
        a.windows(2).any(|w| w[0] != w[1]),
        "the script moves the pointer state"
    );
}

#[test]
fn thread_count_invariant() {
    let one = ludion_core::par::with_threads(1, || trace(&mut scripted(), 120));
    let eight = ludion_core::par::with_threads(8, || trace(&mut scripted(), 120));
    assert_eq!(one, eight);
}

fn snapshot_of(engine: &mut Engine) -> Value {
    match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("expected a snapshot, got {other:?}"),
    }
}

#[test]
fn restore_mid_drag_continues() {
    let whole = trace(&mut scripted(), 120);
    let mut first = scripted();
    let split = 50;
    assert_eq!(trace(&mut first, split as u64), whole[..split]);
    let state = first
        .world_mut()
        .query_ids::<(&UiPointerState,)>()
        .map(|(_, (s,))| *s)
        .next()
        .expect("a cursor state");
    assert!(
        state.press.is_some(),
        "the snapshot lands mid-drag: {state:?}"
    );
    let snapshot = snapshot_of(&mut first);
    let mut restored = scripted_bare();
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    assert_eq!(
        trace(&mut restored, (whole.len() - split) as u64),
        whole[split..],
        "the restored run matches"
    );
}

#[test]
#[ignore = "release-mode benchmark; run explicitly (see the module docs)"]
#[allow(clippy::disallowed_methods)] // A benchmark reads the wall clock; the results it compares do not.
fn ui_pick_vs_per_element_ui_hit() {
    let (mut engine, _ui) = setup();
    let world = engine.world_mut();
    for _ in 0..5_000 {
        world.spawn();
    }
    let world = engine.world();
    let points: Vec<[f32; 2]> = (0..100)
        .map(|i| [(i * 37 % 1900) as f32 + 3.0, (i * 53 % 1000) as f32 + 3.0])
        .collect();
    let start = std::time::Instant::now();
    let picked: Vec<_> = points
        .iter()
        .map(|&p| ui_pick(world, VIEWPORT, p, now()))
        .collect();
    let pick_time = start.elapsed();
    let start = std::time::Instant::now();
    let brute: Vec<_> = points
        .iter()
        .map(|&p| brute_pick(world, VIEWPORT, p))
        .collect();
    let brute_time = start.elapsed();
    println!("100 ui_pick: {pick_time:?}; 100 per-element ui_hit loops: {brute_time:?}");
    assert_eq!(picked, brute);
}

#[test]
fn drag_components_load_from_a_scene() {
    let mut engine = Engine::builder().build().expect("boots");
    engine
        .load_inline_scene(
            "format: 1
entities:
  - name: palette
    components:
      UiGroup: {}
      UiLayout: {}
      UiFocusGroup: {}
  - name: card
    components:
      UiText:
        text: SHOOT
        group:
          index: 0
          generation: 0
      UiFocusable: {}
      UiDraggable:
        payload: shoot
        threshold: 12.0
        ghost:
          index: 3
          generation: 0
  - name: cell
    components:
      UiRect: {}
      UiDropTarget:
        accepts:
          - shoot
          - wait
  - name: ghost
    components:
      UiGroup:
        visible: false
",
        )
        .expect("the scene loads");
    let world = engine.world_mut();
    let cards: Vec<EntityId> = world
        .query_ids::<(&UiDraggable,)>()
        .map(|(id, _)| id)
        .collect();
    let cells: Vec<EntityId> = world
        .query_ids::<(&UiDropTarget,)>()
        .map(|(id, _)| id)
        .collect();
    let (&[card], &[cell]) = (&cards[..], &cells[..]) else {
        panic!("one card and one cell: {cards:?} {cells:?}");
    };
    let draggable = world.get::<UiDraggable>(card).unwrap().expect("loaded");
    assert_eq!(draggable.payload, "shoot");
    assert_eq!(draggable.threshold, 12.0);
    let ghost = draggable.ghost.expect("the ghost reference resolves");
    assert!(world.get::<UiGroup>(ghost).unwrap().is_some());
    assert_eq!(
        world.get::<UiDropTarget>(cell).unwrap().expect("loaded"),
        &UiDropTarget {
            accepts: vec!["shoot".to_string(), "wait".to_string()],
        }
    );
}

const CELL: [f32; 2] = [100.0, 80.0];
const STRIP_AT: [f32; 2] = [0.0, 600.0];
const STRIP_SIZE: [f32; 2] = [340.0, 100.0];

/// The two panels plus drag and drop: cards 0 and 1 draggable as `shoot` (card 0 with a ghost), and
/// a strip of three cells below, the last accepting only `wait`.
struct Palette {
    ui: Ui,
    cells: Vec<EntityId>,
    cell_faces: Vec<EntityId>,
    ghost: EntityId,
}

fn strip_layout() -> UiLayout {
    UiLayout {
        direction: UiLayoutDirection::Grid,
        columns: 3,
        gap: 10.0,
        padding: 10.0,
        ..UiLayout::default()
    }
}

/// Cell `k`'s centre in pixels at [`VIEWPORT`].
fn cell_centre(k: usize) -> [f32; 2] {
    let s = ui_layout(&strip_layout(), STRIP_SIZE, &[CELL; 3], &[]).slots[k];
    [
        STRIP_AT[0] + s[0] + s[2] / 2.0,
        STRIP_AT[1] + s[1] + s[3] / 2.0,
    ]
}

fn build_palette(world: &mut World) -> Palette {
    let ui = build(world);

    let ghost = world.spawn();
    world
        .insert(
            ghost,
            UiGroup {
                size: CARD,
                visible: false,
                ..UiGroup::default()
            },
        )
        .unwrap();
    let ghost_face = world.spawn();
    world
        .insert(
            ghost_face,
            UiRect {
                group: Some(ghost),
                fill_group: true,
                order: 100,
                ..UiRect::default()
            },
        )
        .unwrap();
    for (k, ghost) in [(0, Some(ghost)), (1, None)] {
        world
            .insert(
                ui.cards[k],
                UiDraggable {
                    payload: "shoot".to_string(),
                    threshold: 8.0,
                    ghost,
                },
            )
            .unwrap();
    }

    let strip = world.spawn();
    world
        .insert(
            strip,
            UiGroup {
                offset: STRIP_AT,
                size: STRIP_SIZE,
                ..UiGroup::default()
            },
        )
        .unwrap();
    world.insert(strip, strip_layout()).unwrap();
    world
        .insert(
            strip,
            UiFocusGroup {
                order: 2,
                last: None,
            },
        )
        .unwrap();
    let mut cells = Vec::new();
    let mut cell_faces = Vec::new();
    for accepts in ["shoot", "shoot", "wait"] {
        let cell = world.spawn();
        world
            .insert(
                cell,
                UiGroup {
                    size: CELL,
                    group: Some(strip),
                    ..UiGroup::default()
                },
            )
            .unwrap();
        world.insert(cell, UiFocusable {}).unwrap();
        world
            .insert(
                cell,
                UiDropTarget {
                    accepts: vec![accepts.to_string()],
                },
            )
            .unwrap();
        let face = world.spawn();
        world
            .insert(
                face,
                UiRect {
                    group: Some(cell),
                    fill_group: true,
                    ..UiRect::default()
                },
            )
            .unwrap();
        cells.push(cell);
        cell_faces.push(face);
    }
    Palette {
        ui,
        cells,
        cell_faces,
        ghost,
    }
}

fn palette() -> (Engine, Palette) {
    let mut engine = Engine::builder().build().expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let palette = build_palette(engine.world_mut());
    (engine, palette)
}

fn ghost_group(engine: &Engine, palette: &Palette) -> UiGroup {
    engine
        .world()
        .get::<UiGroup>(palette.ghost)
        .unwrap()
        .unwrap()
        .clone()
}

fn plus(p: [f32; 2], x: f32) -> [f32; 2] {
    [p[0] + x, p[1]]
}

/// Presses card `k` and moves to `to`, returning the held result.
fn drag_to(engine: &mut Engine, palette: &Palette, k: usize, to: [f32; 2]) -> UiPointerResult {
    let from = card_centre(engine, &palette.ui, k);
    step(engine, &palette.ui, down(from));
    step(engine, &palette.ui, held(to))
}

fn assert_no_drag_state(engine: &Engine, palette: &Palette) {
    let state = pointer_state(engine, palette.ui.cursor).expect("a state");
    assert_eq!(
        (
            state.drag_source,
            state.drag_from,
            state.dragging,
            state.drop_hover,
            state.drag_ghost
        ),
        (None, None, false, None, None),
        "{state:?}"
    );
}

#[test]
fn a_draggable_clicked_below_the_threshold_activates() {
    let (mut engine, palette) = palette();
    let from = card_centre(&engine, &palette.ui, 0);
    step(&mut engine, &palette.ui, down(from));
    let moved = step(&mut engine, &palette.ui, held(plus(from, 7.0)));
    assert_eq!((moved.drag, moved.drop), (None, None));
    assert!(!ghost_group(&engine, &palette).visible);
    let released = step(&mut engine, &palette.ui, up(plus(from, 7.0)));
    assert_eq!(
        released.activation,
        Some(UiActivation {
            item: palette.ui.cards[0],
            index: None
        })
    );
    assert_eq!((released.drag, released.drop), (None, None));
    assert_no_drag_state(&engine, &palette);
}

#[test]
fn past_the_threshold_every_held_tick_drags_and_the_release_never_activates() {
    let (mut engine, palette) = palette();
    let from = card_centre(&engine, &palette.ui, 0);
    step(&mut engine, &palette.ui, down(from));
    for (travel, offset) in [(8.0, 8.0), (20.0, 20.0), (0.0, 0.0)] {
        let result = step(&mut engine, &palette.ui, held(plus(from, travel)));
        let drag = result.drag.expect("latched past the threshold");
        assert_eq!(drag.source, palette.ui.cards[0]);
        assert_eq!(drag.payload, "shoot");
        assert_eq!(drag.ghost_offset, [offset, 0.0]);
        assert!(result.consumed);
        assert_eq!(result.drop, None);
    }
    let released = step(&mut engine, &palette.ui, up(from));
    assert_eq!(released.activation, None);
    assert_eq!(released.drag, None);
    let drop = released.drop.expect("a drop");
    assert_eq!((drop.target, drop.over_ui), (None, true));
    assert_no_drag_state(&engine, &palette);
}

#[test]
fn the_threshold_is_in_canvas_units() {
    let (mut engine, palette) = palette();
    let from = card_centre(&engine, &palette.ui, 0).map(|c| c * 2.0);
    let big = |pointer: UiPointer| UiPointer {
        viewport: (3840, 2160),
        ..pointer
    };
    step(&mut engine, &palette.ui, big(down(from)));
    let short = step(&mut engine, &palette.ui, big(held(plus(from, 14.0))));
    assert_eq!(short.drag, None);
    let far = step(&mut engine, &palette.ui, big(held(plus(from, 16.0))));
    assert!(far.drag.is_some());
    let ghost = ghost_group(&engine, &palette);
    assert_eq!(
        ghost.offset,
        [
            (from[0] + 16.0) / 2.0 - CARD[0] / 2.0,
            from[1] / 2.0 - CARD[1] / 2.0
        ]
    );
}

#[test]
fn a_drop_finds_the_accepting_target_or_reports_what_it_landed_on() {
    let (mut engine, palette) = palette();
    for (to, target, over_ui) in [
        (cell_centre(0), Some(palette.cells[0]), true),
        (cell_centre(2), None, true),
        (EMPTY, None, false),
    ] {
        drag_to(&mut engine, &palette, 1, to);
        let released = step(&mut engine, &palette.ui, up(to));
        assert!(released.consumed);
        assert_eq!(released.activation, None);
        assert_eq!(
            released.drop,
            Some(UiDrop {
                source: palette.ui.cards[1],
                payload: "shoot".to_string(),
                target,
                over_ui,
                position: to,
            }),
            "released at {to:?}"
        );
    }
}

#[test]
fn drop_hover_follows_the_accepting_target() {
    let (mut engine, palette) = palette();
    let hover = |engine: &Engine| {
        pointer_state(engine, palette.ui.cursor)
            .expect("a state")
            .drop_hover
    };
    drag_to(&mut engine, &palette, 1, cell_centre(0));
    assert_eq!(hover(&engine), Some(palette.cells[0]));
    for (to, target) in [
        (cell_centre(1), Some(palette.cells[1])),
        (cell_centre(2), None),
        (EMPTY, None),
        (cell_centre(0), Some(palette.cells[0])),
    ] {
        step(&mut engine, &palette.ui, held(to));
        assert_eq!(hover(&engine), target, "at {to:?}");
    }
    step(&mut engine, &palette.ui, up(cell_centre(0)));
    assert_eq!(hover(&engine), None);
}

#[test]
fn the_ghost_follows_the_pointer_and_is_never_hovered() {
    let (mut engine, palette) = palette();
    let to = cell_centre(0);
    drag_to(&mut engine, &palette, 0, to);
    let ghost = ghost_group(&engine, &palette);
    assert!(ghost.visible);
    assert_eq!(ghost.offset, [to[0] - CARD[0] / 2.0, to[1] - CARD[1] / 2.0]);
    assert_ne!(
        ui_pick(engine.world(), VIEWPORT, to, now()),
        Some(palette.cell_faces[0]),
        "the ghost covers the cell"
    );
    let over = step(&mut engine, &palette.ui, held(to));
    assert_eq!(over.hovered, Some(palette.cell_faces[0]));
    let released = step(&mut engine, &palette.ui, up(to));
    assert_eq!(released.hovered, Some(palette.cell_faces[0]));
    assert_eq!(released.drop.and_then(|d| d.target), Some(palette.cells[0]));
    assert!(!ghost_group(&engine, &palette).visible);
    assert_no_drag_state(&engine, &palette);
}

#[test]
fn despawning_the_source_cancels_the_drag() {
    let (mut engine, palette) = palette();
    let to = cell_centre(0);
    drag_to(&mut engine, &palette, 0, to);
    assert!(ghost_group(&engine, &palette).visible);
    engine.world_mut().despawn(palette.ui.cards[0]).unwrap();
    let after = step(&mut engine, &palette.ui, held(to));
    assert_eq!((after.drag, after.drop), (None, None));
    assert!(!ghost_group(&engine, &palette).visible);
    assert_no_drag_state(&engine, &palette);
    let released = step(&mut engine, &palette.ui, up(to));
    assert_eq!((released.drop, released.activation), (None, None));
}

#[test]
fn losing_ui_draggable_cancels_the_press() {
    let (mut engine, palette) = palette();
    let from = card_centre(&engine, &palette.ui, 0);
    drag_to(&mut engine, &palette, 0, cell_centre(0));
    engine
        .world_mut()
        .remove::<UiDraggable>(palette.ui.cards[0])
        .unwrap();
    let after = step(&mut engine, &palette.ui, held(cell_centre(0)));
    assert_eq!((after.drag, after.drop), (None, None));
    assert!(!ghost_group(&engine, &palette).visible);
    let state = pointer_state(&engine, palette.ui.cursor).expect("a state");
    assert_eq!(
        (state.dragging, state.drag_from, state.drop_hover),
        (false, None, None)
    );
    step(&mut engine, &palette.ui, held(from));
    let released = step(&mut engine, &palette.ui, up(from));
    assert_eq!((released.drop, released.activation), (None, None));
    assert_no_drag_state(&engine, &palette);
}

#[test]
fn a_session_without_draggables_serializes_only_the_original_keys() {
    let mut engine = scripted();
    let mut keys = std::collections::BTreeSet::new();
    for _ in 0..120 {
        engine.advance_live();
        for (_, (state,)) in engine.world_mut().query_ids::<(&UiPointerState,)>() {
            let value = serde_json::to_value(state).unwrap();
            keys.extend(value.as_object().expect("a map").keys().cloned());
        }
    }
    let original = ["consumed", "hovered", "item", "line", "press"];
    assert!(
        keys.iter().all(|k| original.contains(&k.as_str())),
        "{keys:?}"
    );
    assert!(keys.contains("press"), "the script presses: {keys:?}");
}

/// The button went down and up within one tick.
fn tap(position: [f32; 2]) -> UiPointer {
    UiPointer {
        pressed: true,
        released: true,
        ..at(position)
    }
}

#[test]
fn a_release_carrying_the_travel_is_a_drop() {
    let (mut engine, palette) = palette();
    let from = card_centre(&engine, &palette.ui, 0);
    step(&mut engine, &palette.ui, down(from));
    let to = cell_centre(0);
    let released = step(&mut engine, &palette.ui, up(to));
    assert_eq!((released.drag, released.activation), (None, None));
    assert!(released.consumed);
    assert_eq!(
        released.drop,
        Some(UiDrop {
            source: palette.ui.cards[0],
            payload: "shoot".to_string(),
            target: Some(palette.cells[0]),
            over_ui: true,
            position: to,
        })
    );
    assert_eq!(focused(&engine, &palette.ui), Some(palette.ui.cards[0]));
    assert!(!ghost_group(&engine, &palette).visible);
    assert_no_drag_state(&engine, &palette);
}

#[test]
fn a_press_and_release_in_one_tick_is_a_click() {
    let (mut engine, palette) = palette();
    let from = card_centre(&engine, &palette.ui, 0);
    let tapped = step(&mut engine, &palette.ui, tap(from));
    assert_eq!((tapped.drag, tapped.drop), (None, None));
    assert_eq!(
        tapped.activation,
        Some(UiActivation {
            item: palette.ui.cards[0],
            index: None
        })
    );
    assert_no_drag_state(&engine, &palette);
}

/// Makes `ghost` the ghost of card 0, drags it onto the first cell and releases.
fn assert_ghost_skipped(engine: &mut Engine, palette: &Palette, ghost: EntityId) {
    let card = palette.ui.cards[0];
    engine
        .world_mut()
        .get_mut::<UiDraggable>(card)
        .unwrap()
        .unwrap()
        .ghost = Some(ghost);
    let before = engine
        .world()
        .get::<UiGroup>(ghost)
        .unwrap()
        .unwrap()
        .clone();
    let to = cell_centre(0);
    assert!(drag_to(engine, palette, 0, to).drag.is_some());
    let state = pointer_state(engine, palette.ui.cursor).expect("a state");
    assert_eq!(state.drag_ghost, None);
    let released = step(engine, &palette.ui, up(to));
    assert_eq!(released.drop.and_then(|d| d.target), Some(palette.cells[0]));
    let after = engine.world().get::<UiGroup>(ghost).unwrap().unwrap();
    assert_eq!(*after, before, "the refused ghost is never written");
}

#[test]
fn a_ghost_holding_the_source_or_focus_is_not_shown() {
    // The source itself.
    let (mut engine, palette) = palette();
    assert_ghost_skipped(&mut engine, &palette, palette.ui.cards[0]);
    // The source's panel.
    let (mut engine, palette) = self::palette();
    assert_ghost_skipped(&mut engine, &palette, palette.ui.grid);
    // A plain group around the source's panel.
    let (mut engine, palette) = self::palette();
    let world = engine.world_mut();
    let root = world.spawn();
    world
        .insert(
            root,
            UiGroup {
                size: [1920.0, 1080.0],
                ..UiGroup::default()
            },
        )
        .unwrap();
    world
        .get_mut::<UiGroup>(palette.ui.grid)
        .unwrap()
        .unwrap()
        .group = Some(root);
    assert_ghost_skipped(&mut engine, &palette, root);
    // Another card, and another panel.
    let (mut engine, palette) = self::palette();
    assert_ghost_skipped(&mut engine, &palette, palette.ui.cards[2]);
    for marker in ["focusable", "panel"] {
        let (mut engine, palette) = self::palette();
        let world = engine.world_mut();
        if marker == "focusable" {
            world.insert(palette.ghost, UiFocusable {}).unwrap();
        } else {
            world
                .insert(palette.ghost, UiFocusGroup::default())
                .unwrap();
        }
        assert_ghost_skipped(&mut engine, &palette, palette.ghost);
    }
}

#[test]
fn a_spanned_ghost_is_not_shown() {
    let (mut engine, palette) = palette();
    engine
        .world_mut()
        .insert(palette.ghost, UiSpan::default())
        .unwrap();
    assert_ghost_skipped(&mut engine, &palette, palette.ghost);
}

#[test]
fn a_drag_across_a_list_leaves_focus_and_selected_alone() {
    let points = line_points();
    let (mut engine, palette) = palette();
    let selected = |engine: &Engine| {
        engine
            .world()
            .get::<UiList>(palette.ui.list)
            .unwrap()
            .unwrap()
            .selected
    };
    let card = palette.ui.cards[0];
    for line in [3, 1] {
        let to = line_point(&points, line);
        let over = if line == 3 {
            drag_to(&mut engine, &palette, 0, to)
        } else {
            step(&mut engine, &palette.ui, held(to))
        };
        assert_eq!(over.hovered, Some(palette.ui.list));
        assert_eq!(focused(&engine, &palette.ui), Some(card));
        assert_eq!(selected(&engine), 0);
    }
    let released = step(&mut engine, &palette.ui, up(line_point(&points, 1)));
    let drop = released.drop.expect("a drop");
    assert_eq!((drop.target, drop.over_ui), (None, true));
    assert_eq!(focused(&engine, &palette.ui), Some(card));
    assert_eq!(selected(&engine), 0);

    // The list is the source: its own lines are not followed either.
    engine
        .world_mut()
        .insert(
            palette.ui.list,
            UiDraggable {
                payload: "shoot".to_string(),
                threshold: 8.0,
                ghost: None,
            },
        )
        .unwrap();
    step(&mut engine, &palette.ui, down(line_point(&points, 0)));
    let over = step(&mut engine, &palette.ui, held(line_point(&points, 3)));
    assert!(over.drag.is_some());
    assert_eq!(selected(&engine), 0);
    step(&mut engine, &palette.ui, up(line_point(&points, 3)));
    assert_eq!(selected(&engine), 0);
}

/// Despawns `id` and the rects filling it.
fn despawn_with_faces(world: &mut World, id: EntityId) {
    let faces: Vec<EntityId> = world
        .query_ids::<(&UiRect,)>()
        .filter(|(_, (rect,))| rect.group == Some(id))
        .map(|(face, _)| face)
        .collect();
    for entity in faces.into_iter().chain([id]) {
        world.despawn(entity).unwrap();
    }
}

#[test]
fn a_drop_target_despawned_mid_drag_drops_on_what_is_left() {
    // The next cell reflows under the pointer and refuses the payload.
    let (mut engine, palette) = palette();
    let to = cell_centre(1);
    drag_to(&mut engine, &palette, 1, to);
    despawn_with_faces(engine.world_mut(), palette.cells[1]);
    let drop = step(&mut engine, &palette.ui, up(to)).drop.expect("a drop");
    assert_eq!((drop.target, drop.over_ui), (None, true));
    assert_no_drag_state(&engine, &palette);
    // Nothing is left under the pointer.
    let (mut engine, palette) = self::palette();
    let to = cell_centre(0);
    drag_to(&mut engine, &palette, 1, to);
    for &cell in &palette.cells {
        despawn_with_faces(engine.world_mut(), cell);
    }
    let drop = step(&mut engine, &palette.ui, up(to)).drop.expect("a drop");
    assert_eq!((drop.target, drop.over_ui), (None, false));
    assert_no_drag_state(&engine, &palette);
}

#[test]
fn a_ghost_despawned_mid_drag_leaves_the_drag_running() {
    let (mut engine, palette) = palette();
    let to = cell_centre(0);
    drag_to(&mut engine, &palette, 0, to);
    despawn_with_faces(engine.world_mut(), palette.ghost);
    assert!(step(&mut engine, &palette.ui, held(to)).drag.is_some());
    let state = pointer_state(&engine, palette.ui.cursor).expect("a state");
    assert_eq!(state.drag_ghost, None);
    let released = step(&mut engine, &palette.ui, up(to));
    assert_eq!(released.drop.and_then(|d| d.target), Some(palette.cells[0]));
    assert_no_drag_state(&engine, &palette);
}

#[test]
fn two_draggables_share_one_ghost() {
    let (mut engine, palette) = palette();
    engine
        .world_mut()
        .get_mut::<UiDraggable>(palette.ui.cards[1])
        .unwrap()
        .unwrap()
        .ghost = Some(palette.ghost);
    for (k, to) in [(0, cell_centre(0)), (1, cell_centre(1))] {
        drag_to(&mut engine, &palette, k, to);
        let ghost = ghost_group(&engine, &palette);
        assert!(ghost.visible, "card {k}");
        assert_eq!(ghost.offset, [to[0] - CARD[0] / 2.0, to[1] - CARD[1] / 2.0]);
        let drop = step(&mut engine, &palette.ui, up(to)).drop.expect("a drop");
        assert_eq!(drop.source, palette.ui.cards[k]);
        assert!(!ghost_group(&engine, &palette).visible, "card {k}");
        assert_no_drag_state(&engine, &palette);
    }
}

/// Every 40 frames, drags card 0 onto the first cell: pressed at frame 5, released at frame 25.
fn drag_driver(world: &mut World, ctx: &SystemCtx) {
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    let f = ctx.frame.0 % 40;
    let (from, to) = ([80.0, 100.0], cell_centre(0));
    let t = (f.saturating_sub(5) as f32 / 15.0).min(1.0);
    let pointer = UiPointer {
        position: [
            from[0] + (to[0] - from[0]) * t,
            from[1] + (to[1] - from[1]) * t,
        ],
        viewport: VIEWPORT,
        pressed: f == 5,
        held: (5..25).contains(&f),
        released: f == 25,
        ..UiPointer::default()
    };
    for cursor in cursors {
        ui_pointer_step(world, cursor, pointer, ctx.time);
    }
}

fn scripted_drag_bare() -> Engine {
    let mut engine = Engine::builder()
        .system("drag_driver", drag_driver)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn scripted_drag() -> Engine {
    let mut engine = scripted_drag_bare();
    build_palette(engine.world_mut());
    engine
}

#[test]
fn drag_rerun_and_thread_count_give_one_hash_trace() {
    let a = trace(&mut scripted_drag(), 120);
    assert_eq!(a, trace(&mut scripted_drag(), 120));
    let one = ludion_core::par::with_threads(1, || trace(&mut scripted_drag(), 120));
    let eight = ludion_core::par::with_threads(8, || trace(&mut scripted_drag(), 120));
    assert_eq!(one, eight);
    assert_eq!(one, a);
}

#[test]
fn restore_while_dragging_a_ghost_continues() {
    let whole = trace(&mut scripted_drag(), 120);
    let mut first = scripted_drag();
    let split = 60;
    assert_eq!(trace(&mut first, split as u64), whole[..split]);
    let state = first
        .world_mut()
        .query_ids::<(&UiPointerState,)>()
        .map(|(_, (s,))| *s)
        .next()
        .expect("a cursor state");
    assert!(
        state.dragging && state.drag_ghost.is_some() && state.drop_hover.is_some(),
        "the snapshot lands mid-drag over a target: {state:?}"
    );
    let snapshot = snapshot_of(&mut first);
    let mut restored = scripted_drag_bare();
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    assert_eq!(
        trace(&mut restored, (whole.len() - split) as u64),
        whole[split..],
        "the restored run matches"
    );
}

/// A clipped column: `rows` focusable rows of 200 × 50 in a 200 × 100 view at (100, 100), so the
/// content scrolls by 50 per row past the second. The mouse rests at `REST`, over the first row.
const REST: [f32; 2] = [150.0, 125.0];

struct Column {
    panel: EntityId,
    rows: Vec<EntityId>,
    cursor: EntityId,
}

fn build_column(world: &mut World, rows: usize) -> Column {
    let panel = world.spawn();
    world
        .insert(
            panel,
            UiGroup {
                offset: [100.0, 100.0],
                size: [200.0, 100.0],
                clip: UiClipShape::Rect,
                ..UiGroup::default()
            },
        )
        .unwrap();
    world
        .insert(
            panel,
            UiLayout {
                wheel_step: 40.0,
                ..UiLayout::default()
            },
        )
        .unwrap();
    world.insert(panel, UiFocusGroup::default()).unwrap();
    let rows = (0..rows)
        .map(|_| {
            let row = world.spawn();
            world
                .insert(
                    row,
                    UiRect {
                        size: [200.0, 50.0],
                        group: Some(panel),
                        ..UiRect::default()
                    },
                )
                .unwrap();
            world.insert(row, UiFocusable {}).unwrap();
            row
        })
        .collect();
    let cursor = world.spawn();
    world.insert(cursor, UiFocus::default()).unwrap();
    Column {
        panel,
        rows,
        cursor,
    }
}

fn column(rows: usize) -> (Engine, Column) {
    let mut engine = Engine::builder().build().expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let column = build_column(engine.world_mut(), rows);
    (engine, column)
}

fn pad_down(on: bool) -> UiFocusNav {
    UiFocusNav {
        down: on,
        ..UiFocusNav::default()
    }
}

/// One tick of a cursor driven by both the pad and the mouse, in either call order.
fn tick(
    engine: &mut Engine,
    cursor: EntityId,
    nav: UiFocusNav,
    pointer: UiPointer,
    focus_first: bool,
) {
    let world = engine.world_mut();
    if focus_first {
        ui_focus_step(world, cursor, nav, TickRate::DEFAULT);
        ui_pointer_step(world, cursor, pointer, now());
    } else {
        ui_pointer_step(world, cursor, pointer, now());
        ui_focus_step(world, cursor, nav, TickRate::DEFAULT);
    }
}

fn focus_of(engine: &Engine, cursor: EntityId) -> Option<EntityId> {
    engine
        .world()
        .get::<UiFocusState>(cursor)
        .unwrap()
        .and_then(|s| s.focused)
}

fn scroll_of(engine: &Engine, id: EntityId) -> f32 {
    engine.world().get::<UiLayout>(id).unwrap().unwrap().scroll
}

/// Focus on row 0 under the resting mouse, then two pad presses: row 2, scrolled to 50.
fn pad_to_row_two(engine: &mut Engine, c: &Column, focus_first: bool) {
    tick(engine, c.cursor, pad_down(false), at(REST), focus_first);
    assert_eq!(focus_of(engine, c.cursor), Some(c.rows[0]));
    for _ in 0..2 {
        tick(engine, c.cursor, pad_down(true), at(REST), focus_first);
        tick(engine, c.cursor, pad_down(false), at(REST), focus_first);
    }
}

#[test]
fn a_pad_scroll_under_a_resting_mouse_keeps_the_pads_focus() {
    for focus_first in [true, false] {
        let (mut engine, c) = column(5);
        pad_to_row_two(&mut engine, &c, focus_first);
        assert_eq!(scroll_of(&engine, c.panel), 50.0);
        for _ in 0..5 {
            tick(
                &mut engine,
                c.cursor,
                pad_down(false),
                at(REST),
                focus_first,
            );
            assert_eq!(
                focus_of(&engine, c.cursor),
                Some(c.rows[2]),
                "focus_first {focus_first}"
            );
        }
    }
}

#[test]
fn a_second_pointer_step_in_the_tick_of_a_pad_scroll_keeps_the_pads_focus() {
    let (mut engine, c) = column(5);
    tick(&mut engine, c.cursor, pad_down(false), at(REST), true);
    tick(&mut engine, c.cursor, pad_down(true), at(REST), true);
    tick(&mut engine, c.cursor, pad_down(false), at(REST), true);
    ui_focus_step(
        engine.world_mut(),
        c.cursor,
        pad_down(true),
        TickRate::DEFAULT,
    );
    assert_eq!(scroll_of(&engine, c.panel), 50.0);
    for _ in 0..2 {
        ui_pointer_step(engine.world_mut(), c.cursor, at(REST), now());
        assert_eq!(focus_of(&engine, c.cursor), Some(c.rows[2]));
    }
}

#[test]
fn a_mouse_that_then_moves_takes_focus_to_its_row() {
    for focus_first in [true, false] {
        let (mut engine, c) = column(5);
        pad_to_row_two(&mut engine, &c, focus_first);
        for _ in 0..3 {
            tick(
                &mut engine,
                c.cursor,
                pad_down(false),
                at(REST),
                focus_first,
            );
        }
        // Scrolled to 50: y 175 shows row 2, which the pad already focused; y 125 shows row 1.
        for (y, row) in [(175.0, 2), (125.0, 1)] {
            tick(
                &mut engine,
                c.cursor,
                pad_down(false),
                at([150.0, y]),
                focus_first,
            );
            assert_eq!(focus_of(&engine, c.cursor), Some(c.rows[row]));
        }
    }
}

#[test]
fn a_press_on_the_tick_of_a_pad_scroll_focuses_the_pressed_row() {
    // Pointer first would press the row the old scroll shows and then let the pad move off it.
    let (mut engine, c) = column(5);
    tick(&mut engine, c.cursor, pad_down(false), at(REST), true);
    tick(&mut engine, c.cursor, pad_down(true), at(REST), true);
    tick(&mut engine, c.cursor, pad_down(false), at(REST), true);
    // The next press scrolls to row 2 and clicks in one tick: the row now under the mouse is row 1.
    tick(&mut engine, c.cursor, pad_down(true), down(REST), true);
    assert_eq!(scroll_of(&engine, c.panel), 50.0);
    assert_eq!(focus_of(&engine, c.cursor), Some(c.rows[1]));
}

#[test]
fn a_held_pad_direction_reaches_the_last_row_under_a_resting_mouse() {
    for focus_first in [true, false] {
        let (mut engine, c) = column(12);
        tick(
            &mut engine,
            c.cursor,
            pad_down(false),
            at(REST),
            focus_first,
        );
        for _ in 0..1200 {
            tick(&mut engine, c.cursor, pad_down(true), at(REST), focus_first);
        }
        assert_eq!(
            focus_of(&engine, c.cursor),
            Some(c.rows[11]),
            "focus_first {focus_first}"
        );
    }
}

#[test]
fn a_wheel_scroll_still_moves_focus_to_the_new_row() {
    let (mut engine, c) = column(5);
    tick(&mut engine, c.cursor, pad_down(false), at(REST), true);
    assert_eq!(focus_of(&engine, c.cursor), Some(c.rows[0]));
    let wheel = UiPointer {
        wheel: [0.0, -1.0],
        ..at(REST)
    };
    tick(&mut engine, c.cursor, pad_down(false), wheel, true);
    assert_eq!(scroll_of(&engine, c.panel), 40.0);
    tick(&mut engine, c.cursor, pad_down(false), at(REST), true);
    assert_eq!(focus_of(&engine, c.cursor), Some(c.rows[1]));
}

#[test]
fn a_list_window_moved_by_the_pad_keeps_selected_under_a_resting_mouse() {
    for focus_first in [true, false] {
        let mut engine = Engine::builder().build().expect("boots");
        engine.load_inline_scene(SCENE).expect("the scene loads");
        let world = engine.world_mut();
        let panel = world.spawn();
        world
            .insert(
                panel,
                UiGroup {
                    offset: [100.0, 100.0],
                    size: [300.0, 300.0],
                    ..UiGroup::default()
                },
            )
            .unwrap();
        world.insert(panel, UiLayout::default()).unwrap();
        world.insert(panel, UiFocusGroup::default()).unwrap();
        let list = world.spawn();
        world
            .insert(
                list,
                UiList {
                    items: (0..10)
                        .map(|i| UiListItem {
                            text: format!("ITEM {i}"),
                            ..UiListItem::default()
                        })
                        .collect(),
                    max_visible: 3,
                    group: Some(panel),
                    ..UiList::default()
                },
            )
            .unwrap();
        world.insert(list, UiFocusable {}).unwrap();
        let cursor = world.spawn();
        world.insert(cursor, UiFocus::default()).unwrap();

        let rest = [105.0, 104.0];
        tick(&mut engine, cursor, pad_down(false), at(rest), focus_first);
        assert_eq!(focus_of(&engine, cursor), Some(list));
        assert_eq!(pointer_state(&engine, cursor).unwrap().line, Some(0));
        for _ in 0..4 {
            tick(&mut engine, cursor, pad_down(true), at(rest), focus_first);
            tick(&mut engine, cursor, pad_down(false), at(rest), focus_first);
        }
        for _ in 0..3 {
            tick(&mut engine, cursor, pad_down(false), at(rest), focus_first);
        }
        let selected = engine
            .world()
            .get::<UiList>(list)
            .unwrap()
            .unwrap()
            .selected;
        assert_eq!(selected, 4, "focus_first {focus_first}");
    }
}

/// The pad scrolls the column under a mouse that rests, then leaves, then rests again.
fn pad_pointer_driver(world: &mut World, ctx: &SystemCtx) {
    drive_pad_and_pointer(world, ctx, false);
}

fn pointer_then_pad_driver(world: &mut World, ctx: &SystemCtx) {
    drive_pad_and_pointer(world, ctx, true);
}

fn drive_pad_and_pointer(world: &mut World, ctx: &SystemCtx, pointer_first: bool) {
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    let f = ctx.frame.0 % 60;
    let nav = pad_down(f % 6 == 3 && f < 40);
    let position = if (45..52).contains(&f) {
        [150.0, 105.0]
    } else {
        REST
    };
    for cursor in cursors {
        if pointer_first {
            ui_pointer_step(world, cursor, at(position), ctx.time);
        }
        ui_focus_step(world, cursor, nav, ctx.time.rate());
        if !pointer_first {
            ui_pointer_step(world, cursor, at(position), ctx.time);
        }
    }
}

fn scripted_pad_bare(pointer_first: bool) -> Engine {
    let driver = if pointer_first {
        pointer_then_pad_driver
    } else {
        pad_pointer_driver
    };
    let mut engine = Engine::builder()
        .system("pad_pointer_driver", driver)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn scripted_pad(pointer_first: bool) -> Engine {
    let mut engine = scripted_pad_bare(pointer_first);
    build_column(engine.world_mut(), 8);
    engine
}

#[test]
fn a_pad_scroll_run_repeats_and_restores_its_hash_trace() {
    // The pointer step reads and clears the flag, so only with it first does a tick end with it set.
    for pointer_first in [false, true] {
        let whole = trace(&mut scripted_pad(pointer_first), 120);
        assert_eq!(whole, trace(&mut scripted_pad(pointer_first), 120));

        // Split on the first tick that ends with the flag set, or with the column scrolled.
        let mut first = scripted_pad(pointer_first);
        let mut split = 0;
        loop {
            first.advance_live();
            split += 1;
            let reached = if pointer_first {
                first
                    .world_mut()
                    .query_ids::<(&UiFocusState,)>()
                    .any(|(_, (s,))| s.scrolled)
            } else {
                first
                    .world_mut()
                    .query_ids::<(&UiLayout,)>()
                    .any(|(_, (l,))| l.scroll > 0.0)
            };
            assert!(split < 120, "the pad never scrolled");
            if reached {
                break;
            }
        }
        let snapshot = snapshot_of(&mut first);
        let mut restored = scripted_pad_bare(pointer_first);
        restored
            .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
            .expect("restores");
        assert_eq!(
            trace(&mut restored, (whole.len() - split) as u64),
            whole[split..],
            "the restored run matches, pointer_first {pointer_first}"
        );
    }
}

/// One tick of a window's events, read as `from_input` reads it.
fn window_tick(input: &mut InputState, events: &[InputEvent]) -> UiPointer {
    input.begin_tick();
    for event in events {
        input.apply(*event);
    }
    UiPointer::from_input(input, VIEWPORT)
}

const LEAVE: InputEvent = InputEvent::CursorInside { inside: false };
const ENTER: InputEvent = InputEvent::CursorInside { inside: true };

#[test]
fn leaving_the_window_unhovers_and_returning_hovers_again() {
    let (mut engine, ui) = setup();
    let position = card_centre(&engine, &ui, 3);
    let mut input = InputState::default();
    let pointer = window_tick(&mut input, &[InputEvent::MouseMove { position }]);
    let over = step(&mut engine, &ui, pointer);
    assert_eq!(over.item, Some(ui.cards[3]));
    assert!(over.consumed);
    assert_eq!(focused(&engine, &ui), Some(ui.cards[3]));

    let pointer = window_tick(&mut input, &[LEAVE]);
    let out = step(&mut engine, &ui, pointer);
    assert_eq!((out.hovered, out.item, out.consumed), (None, None, false));
    assert_eq!(focused(&engine, &ui), Some(ui.cards[3]));
    let state = pointer_state(&engine, ui.cursor);
    assert_eq!(state.and_then(|s| s.hovered), None);
    // serde_json writes a NaN as `null`, and unset fields are skipped.
    let json = serde_json::to_string(&state.expect("a state")).unwrap();
    assert!(!json.contains("null"), "no NaN is stored: {json}");
    snapshot_of(&mut engine);

    let pointer = window_tick(&mut input, &[ENTER]);
    let back = step(&mut engine, &ui, pointer);
    assert_eq!(back.item, Some(ui.cards[3]));
}

#[test]
fn a_drag_held_outside_the_window_keeps_tracking_and_drops() {
    let (mut engine, palette) = palette();
    let from = card_centre(&engine, &palette.ui, 0);
    let button = MouseButton::Left;
    let mut input = InputState::default();
    let pointer = window_tick(
        &mut input,
        &[
            InputEvent::MouseMove { position: from },
            InputEvent::MouseDown { button },
        ],
    );
    step(&mut engine, &palette.ui, pointer);
    let to = plus(from, 20.0);
    let pointer = window_tick(&mut input, &[InputEvent::MouseMove { position: to }]);
    step(&mut engine, &palette.ui, pointer);

    let pointer = window_tick(&mut input, &[LEAVE]);
    let out = step(&mut engine, &palette.ui, pointer);
    assert_eq!(out.drag.expect("still dragging").ghost_offset, [20.0, 0.0]);

    let pointer = window_tick(&mut input, &[InputEvent::MouseUp { button }]);
    let released = step(&mut engine, &palette.ui, pointer);
    assert_eq!(released.drop.expect("a drop").position, to);

    let pointer = window_tick(&mut input, &[]);
    let gone = step(&mut engine, &palette.ui, pointer);
    assert_eq!((gone.hovered, gone.consumed), (None, false));
    assert_no_drag_state(&engine, &palette);
}
