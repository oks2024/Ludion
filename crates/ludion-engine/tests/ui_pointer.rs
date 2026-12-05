//! UI pointer routing (`Plan/ui-panels.md` P1–P6): `ui_pick` against a brute force over `ui_hit`,
//! hover and click over a 24-card grid and an order menu, the consumed flag through a drag, the
//! cursor-kind rule, and identical hash traces on rerun, across thread counts and through a snapshot
//! restore.
//!
//! The `ui_pick` benchmark is ignored; run it with
//! `cargo test -p ludion-engine --release --test it ui_pointer -- --ignored --nocapture`.

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::Engine;
use ludion_engine::components::{
    Camera, Transform, UiClipShape, UiFocus, UiFocusGroup, UiFocusState, UiFocusable, UiGroup,
    UiLayout, UiLayoutDirection, UiList, UiListItem, UiPointerState, UiRadial, UiRect, UiShape,
    UiText, UiWorldAnchor,
};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::ui::{
    UiActivation, UiFocusNav, UiPointer, UiPointerResult, ui_focus_step, ui_hit, ui_layout,
    ui_pick, ui_pointer_step,
};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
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
    let s = ui_layout(&layout, GRID_SIZE, &[CARD; 24]).slots[k];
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
    engine.world().resource::<Probe>().unwrap().result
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
