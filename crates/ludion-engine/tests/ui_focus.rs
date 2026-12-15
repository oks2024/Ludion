//! UI focus across panels (`Plan/ui-panels.md` F1–F4): a 24-card grid and an order menu reached by
//! a scripted pad, directions across panels, the repeat latch at 60 Hz, a focused `UiList`, repair,
//! and identical hash traces on rerun, across thread counts and through a snapshot restore.

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::time::TickRate;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::Engine;
use ludion_engine::components::{
    UiClipShape, UiFocus, UiFocusGroup, UiFocusState, UiFocusable, UiGroup, UiLayout,
    UiLayoutDirection, UiList, UiListItem, UiText,
};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::ui::{UiActivation, UiFocusNav, ui_focus_step, ui_layout};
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

struct Ui {
    grid: EntityId,
    cards: Vec<EntityId>,
    menu: EntityId,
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
    let cards = (0..24)
        .map(|_| {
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
            card
        })
        .collect();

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
        menu,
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

fn step(engine: &mut Engine, ui: &Ui, nav: UiFocusNav) -> Option<UiActivation> {
    ui_focus_step(engine.world_mut(), ui.cursor, nav, TickRate::DEFAULT).activation
}

fn idle() -> UiFocusNav {
    UiFocusNav::default()
}

fn right() -> UiFocusNav {
    UiFocusNav {
        right: true,
        ..idle()
    }
}

fn left() -> UiFocusNav {
    UiFocusNav {
        left: true,
        ..idle()
    }
}

fn up() -> UiFocusNav {
    UiFocusNav { up: true, ..idle() }
}

fn down() -> UiFocusNav {
    UiFocusNav {
        down: true,
        ..idle()
    }
}

fn activate() -> UiFocusNav {
    UiFocusNav {
        activate: true,
        ..idle()
    }
}

/// One tick with `nav`, then one released tick; the first tick's activation.
fn press(engine: &mut Engine, ui: &Ui, nav: UiFocusNav) -> Option<UiActivation> {
    let activation = step(engine, ui, nav);
    assert_eq!(step(engine, ui, idle()), None);
    activation
}

fn state(engine: &Engine, ui: &Ui) -> UiFocusState {
    engine
        .world()
        .get::<UiFocusState>(ui.cursor)
        .unwrap()
        .copied()
        .unwrap_or_default()
}

fn focused(engine: &Engine, ui: &Ui) -> Option<EntityId> {
    state(engine, ui).focused
}

fn focus_on(engine: &mut Engine, ui: &Ui, item: EntityId) {
    engine
        .world_mut()
        .insert(
            ui.cursor,
            UiFocusState {
                focused: Some(item),
                ..UiFocusState::default()
            },
        )
        .unwrap();
}

fn last(engine: &Engine, panel: EntityId) -> Option<EntityId> {
    engine
        .world()
        .get::<UiFocusGroup>(panel)
        .unwrap()
        .unwrap()
        .last
}

/// Card `k`'s slot under the grid's current `UiLayout`, as extract places it.
fn card_slot(engine: &Engine, ui: &Ui, k: usize) -> [f32; 4] {
    let layout = engine
        .world()
        .get::<UiLayout>(ui.grid)
        .unwrap()
        .unwrap()
        .clone();
    ui_layout(&layout, GRID_SIZE, &[CARD; 24], &[]).slots[k]
}

#[test]
fn every_item_reached() {
    let (mut engine, ui) = setup();
    let mut visited = Vec::new();
    let mut record = |engine: &Engine| {
        let now = focused(engine, &ui).expect("something is focused");
        if visited.last() != Some(&now) {
            visited.push(now);
            if let Some(k) = ui.cards.iter().position(|&c| c == now) {
                let slot = card_slot(engine, &ui, k);
                assert!(
                    slot[1] >= 10.0 && slot[1] + slot[3] <= GRID_SIZE[1] - 10.0,
                    "card {k} shows whole: {slot:?}"
                );
            }
        }
    };
    press(&mut engine, &ui, idle());
    record(&engine);
    let mut script = Vec::new();
    for row in 0..4 {
        script.extend(std::iter::repeat_n(
            if row % 2 == 0 { right() } else { left() },
            5,
        ));
        if row < 3 {
            script.push(down());
        }
    }
    script.push(UiFocusNav {
        next_group: true,
        ..idle()
    });
    script.extend(std::iter::repeat_n(down(), 5));
    for nav in script {
        press(&mut engine, &ui, nav);
        record(&engine);
    }
    let snake = [
        0, 1, 2, 3, 4, 5, 11, 10, 9, 8, 7, 6, 12, 13, 14, 15, 16, 17, 23, 22, 21, 20, 19, 18,
    ];
    let mut expected: Vec<EntityId> = snake.iter().map(|&k| ui.cards[k]).collect();
    expected.extend(&ui.rows);
    assert_eq!(visited, expected);
    assert_eq!(last(&engine, ui.grid), Some(ui.cards[18]));
}

#[test]
fn directions_cross_panels() {
    // Right at column 5 enters the menu; up at its top returns to the grid's `last`.
    let (mut engine, ui) = setup();
    focus_on(&mut engine, &ui, ui.cards[5]);
    press(&mut engine, &ui, right());
    assert_eq!(focused(&engine, &ui), Some(ui.rows[0]));
    assert_eq!(last(&engine, ui.grid), Some(ui.cards[5]));
    press(&mut engine, &ui, up());
    assert_eq!(focused(&engine, &ui), Some(ui.cards[5]));
    assert_eq!(last(&engine, ui.menu), Some(ui.rows[0]));

    // Down on the bottom row enters the menu.
    let (mut engine, ui) = setup();
    focus_on(&mut engine, &ui, ui.cards[20]);
    press(&mut engine, &ui, down());
    assert_eq!(focused(&engine, &ui), Some(ui.rows[0]));

    // Left at column 0 of the first panel stays.
    let (mut engine, ui) = setup();
    focus_on(&mut engine, &ui, ui.cards[6]);
    press(&mut engine, &ui, left());
    assert_eq!(focused(&engine, &ui), Some(ui.cards[6]));

    // `prev_group` from the first panel wraps to the last.
    let prev = UiFocusNav {
        prev_group: true,
        ..idle()
    };
    press(&mut engine, &ui, prev);
    assert_eq!(focused(&engine, &ui), Some(ui.rows[0]));
    press(&mut engine, &ui, prev);
    assert_eq!(
        focused(&engine, &ui),
        Some(ui.cards[6]),
        "back on the grid's last"
    );
}

/// Holds `nav` from card 0 for 40 ticks and returns the ticks on which the focus moved.
fn fired_ticks(nav: UiFocusNav) -> Vec<u32> {
    let (mut engine, ui) = setup();
    focus_on(&mut engine, &ui, ui.cards[0]);
    let mut before = focused(&engine, &ui);
    let mut ticks = Vec::new();
    for tick in 0..40 {
        step(&mut engine, &ui, nav);
        let now = focused(&engine, &ui);
        if now != before {
            ticks.push(tick);
            before = now;
        }
    }
    ticks
}

#[test]
fn repeat_timing_at_60_hz() {
    assert_eq!(fired_ticks(right()), [0, 24, 30, 36]);
    let stick = |stick: [f32; 2]| UiFocusNav { stick, ..idle() };
    assert_eq!(fired_ticks(stick([0.8, 0.1])), [0, 24, 30, 36]);
    assert_eq!(
        fired_ticks(stick([0.3, 0.0])),
        [] as [u32; 0],
        "inside the deadzone"
    );

    // Releasing and pressing again fires at once; switching direction resets the latch.
    let (mut engine, ui) = setup();
    focus_on(&mut engine, &ui, ui.cards[0]);
    for _ in 0..10 {
        step(&mut engine, &ui, right());
    }
    assert_eq!(focused(&engine, &ui), Some(ui.cards[1]));
    step(&mut engine, &ui, idle());
    assert_eq!(state(&engine, &ui).held, None);
    step(&mut engine, &ui, right());
    assert_eq!(
        focused(&engine, &ui),
        Some(ui.cards[2]),
        "re-press fires at once"
    );
    for _ in 0..10 {
        step(&mut engine, &ui, right());
    }
    step(&mut engine, &ui, down());
    assert_eq!(
        focused(&engine, &ui),
        Some(ui.cards[8]),
        "a new direction fires"
    );
    assert_eq!(state(&engine, &ui).held_ticks, 0, "and resets the latch");
}

fn selected(engine: &Engine, list: EntityId) -> u32 {
    engine
        .world()
        .get::<UiList>(list)
        .unwrap()
        .unwrap()
        .selected
}

#[test]
fn a_focused_list_keeps_its_cursor() {
    let (mut engine, ui) = setup();
    focus_on(&mut engine, &ui, ui.list);
    press(&mut engine, &ui, down());
    assert_eq!(selected(&engine, ui.list), 1);
    assert_eq!(
        focused(&engine, &ui),
        Some(ui.list),
        "down stays in the list"
    );
    press(&mut engine, &ui, up());
    assert_eq!(selected(&engine, ui.list), 0);

    // Held down repeats the list cursor, skipping the disabled item.
    for _ in 0..25 {
        step(&mut engine, &ui, down());
    }
    assert_eq!(selected(&engine, ui.list), 3);
    step(&mut engine, &ui, idle());
    assert_eq!(
        press(&mut engine, &ui, activate()),
        Some(UiActivation {
            item: ui.list,
            index: Some(3)
        })
    );

    // A disabled item under the cursor refuses activation.
    engine
        .world_mut()
        .get_mut::<UiList>(ui.list)
        .unwrap()
        .unwrap()
        .selected = 2;
    assert_eq!(press(&mut engine, &ui, activate()), None);

    // Left leaves the list for the previous panel.
    press(&mut engine, &ui, left());
    assert_eq!(focused(&engine, &ui), Some(ui.cards[0]));
}

#[test]
fn a_plain_item_activates_with_no_index() {
    let (mut engine, ui) = setup();
    focus_on(&mut engine, &ui, ui.rows[2]);
    assert_eq!(
        press(&mut engine, &ui, activate()),
        Some(UiActivation {
            item: ui.rows[2],
            index: None
        })
    );
}

#[test]
fn a_lost_focus_is_repaired() {
    let (mut engine, ui) = setup();
    focus_on(&mut engine, &ui, ui.cards[7]);
    engine.world_mut().despawn(ui.cards[7]).unwrap();
    step(&mut engine, &ui, idle());
    assert_eq!(focused(&engine, &ui), Some(ui.cards[0]));

    focus_on(&mut engine, &ui, ui.rows[3]);
    engine
        .world_mut()
        .get_mut::<UiGroup>(ui.menu)
        .unwrap()
        .unwrap()
        .visible = false;
    step(&mut engine, &ui, idle());
    assert_eq!(focused(&engine, &ui), Some(ui.cards[0]));
    press(&mut engine, &ui, right());
    press(&mut engine, &ui, right());
    press(&mut engine, &ui, right());
    press(&mut engine, &ui, right());
    press(&mut engine, &ui, right());
    press(&mut engine, &ui, right());
    assert_eq!(
        focused(&engine, &ui),
        Some(ui.cards[5]),
        "a hidden panel is never entered"
    );
}

#[test]
fn presentation_panels_are_navigable() {
    let mut engine = Engine::builder().build().expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let ui = build_with(engine.world_mut(), World::spawn_presentation);
    press(&mut engine, &ui, idle());
    assert_eq!(focused(&engine, &ui), Some(ui.cards[0]));
    press(&mut engine, &ui, down());
    press(&mut engine, &ui, down());
    assert_eq!(focused(&engine, &ui), Some(ui.cards[12]));
    let scroll = engine
        .world()
        .get::<UiLayout>(ui.grid)
        .unwrap()
        .unwrap()
        .scroll;
    assert_eq!(scroll, 190.0, "the third row scrolls into view");
    press(&mut engine, &ui, right());
    press(&mut engine, &ui, right());
    press(&mut engine, &ui, right());
    press(&mut engine, &ui, right());
    press(&mut engine, &ui, right());
    press(&mut engine, &ui, right());
    assert_eq!(focused(&engine, &ui), Some(ui.rows[0]), "and into the menu");
}

/// The cursor a phase test's system steps.
struct Cursor(EntityId);

fn step_right(world: &mut World, ctx: &SystemCtx) {
    let cursor = world.resource::<Cursor>().unwrap().0;
    ui_focus_step(world, cursor, right(), ctx.time.rate());
}

/// A presentation menu whose cursor `step_right` steps from a sim or a presentation system.
fn presentation_menu(presentation: bool) -> (Engine, Ui) {
    let builder = Engine::builder();
    let builder = if presentation {
        builder.presentation_system("step_right", step_right)
    } else {
        builder.system("step_right", step_right)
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
        .reported(code::UI_FOCUS_PHASE)
        .count()
}

#[test]
fn a_presentation_cursor_stepped_from_a_sim_system_warns_once() {
    let (mut engine, ui) = presentation_menu(false);
    engine.advance_live();
    engine.advance_live();
    assert_eq!(phase_warnings(&engine), 1, "L1626 once across two steps");
    assert_eq!(
        engine.world().get::<UiFocusState>(ui.cursor).unwrap(),
        None,
        "nothing is written"
    );
    assert_eq!(last(&engine, ui.grid), None);
    assert_eq!(last(&engine, ui.menu), None);
}

#[test]
fn a_presentation_cursor_stepped_from_a_presentation_system_navigates() {
    let (mut engine, ui) = presentation_menu(true);
    engine.advance_live();
    assert_eq!(focused(&engine, &ui), Some(ui.cards[1]));
    assert_eq!(phase_warnings(&engine), 0);
}

#[test]
fn a_sim_cursor_never_focuses_a_presentation_entity() {
    let (mut engine, ui) = setup();
    let world = engine.world_mut();
    let panel = world.spawn_presentation();
    world
        .insert(
            panel,
            UiGroup {
                size: [200.0, 200.0],
                ..UiGroup::default()
            },
        )
        .unwrap();
    world.insert(panel, UiLayout::default()).unwrap();
    world
        .insert(
            panel,
            UiFocusGroup {
                order: -1,
                last: None,
            },
        )
        .unwrap();
    let mut foreign = Vec::new();
    for group in [panel, ui.grid, ui.menu] {
        let item = world.spawn_presentation();
        world
            .insert(
                item,
                UiGroup {
                    size: CARD,
                    group: Some(group),
                    ..UiGroup::default()
                },
            )
            .unwrap();
        world.insert(item, UiFocusable {}).unwrap();
        foreign.push(item);
    }
    let next_group = UiFocusNav {
        next_group: true,
        ..idle()
    };
    let prev_group = UiFocusNav {
        prev_group: true,
        ..idle()
    };
    for nav in [idle(), prev_group, next_group, next_group, left(), up()]
        .into_iter()
        .chain([right(); 30])
        .chain([down(); 10])
    {
        press(&mut engine, &ui, nav);
        let at = focused(&engine, &ui).expect("a sim item is focused");
        assert!(!foreign.contains(&at), "{nav:?} focused {at:?}");
    }
    assert_eq!(focused(&engine, &ui), Some(ui.list));
}

#[test]
fn a_group_edge_from_no_focus_records_no_last() {
    let (mut engine, ui) = setup();
    press(
        &mut engine,
        &ui,
        UiFocusNav {
            next_group: true,
            ..idle()
        },
    );
    assert_eq!(focused(&engine, &ui), Some(ui.rows[0]));
    assert_eq!(last(&engine, ui.grid), None);
    assert_eq!(last(&engine, ui.menu), None);
}

#[test]
fn a_group_edge_with_one_live_panel_keeps_the_focus() {
    let (mut engine, ui) = setup();
    engine
        .world_mut()
        .get_mut::<UiGroup>(ui.menu)
        .unwrap()
        .unwrap()
        .visible = false;
    focus_on(&mut engine, &ui, ui.cards[3]);
    for nav in [
        UiFocusNav {
            next_group: true,
            ..idle()
        },
        UiFocusNav {
            prev_group: true,
            ..idle()
        },
    ] {
        press(&mut engine, &ui, nav);
        assert_eq!(focused(&engine, &ui), Some(ui.cards[3]), "{nav:?}");
    }
    assert_eq!(last(&engine, ui.grid), None);
}

#[test]
fn no_write_when_idle() {
    let (mut engine, ui) = setup();
    step(&mut engine, &ui, idle());
    let first = engine.world_hash().unwrap();
    for _ in 0..10 {
        step(&mut engine, &ui, idle());
        assert_eq!(engine.world_hash().unwrap(), first);
    }
}

/// Drives every cursor from the frame number: a long right hold (across the snapshot tick), a
/// down tap, a group move, an activation and a short left hold, every 40 frames.
fn focus_driver(world: &mut World, ctx: &SystemCtx) {
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    let f = ctx.frame.0 % 40;
    let nav = UiFocusNav {
        right: f < 26,
        down: (28..30).contains(&f),
        next_group: f == 32,
        activate: f == 35,
        left: (36..39).contains(&f),
        ..UiFocusNav::default()
    };
    for cursor in cursors {
        ui_focus_step(world, cursor, nav, ctx.time.rate());
    }
}

fn scripted_bare() -> Engine {
    let mut engine = Engine::builder()
        .system("focus_driver", focus_driver)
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
        "the script moves the focus"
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
fn restore_mid_hold_continues() {
    let whole = trace(&mut scripted(), 120);
    let mut first = scripted();
    let split = 60;
    assert_eq!(trace(&mut first, split as u64), whole[..split]);
    let held = first
        .world_mut()
        .query_ids::<(&UiFocusState,)>()
        .map(|(_, (s,))| *s)
        .next()
        .expect("a cursor state");
    assert!(
        held.held.is_some() && held.held_ticks > 0,
        "the snapshot lands mid-hold: {held:?}"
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
