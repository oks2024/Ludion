//! `UiSpan` and `UiSlot.grow` at 16:9, 21:9 and 4:3: a bar stretched between two insets shared by
//! its buttons, drawn and hit in place, with sim state that hashes the same at every extent.

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{Component, World};
use ludion_engine::components::{
    Anchor, Transform, UiFocus, UiFocusGroup, UiFocusState, UiFocusable, UiGroup, UiLayout,
    UiLayoutDirection, UiLayoutFit, UiPointer, UiRect, UiSlot, UiSpan, UiText, UiWorldAnchor,
};
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::ui::{UiFocusNav, ui_focus_step, ui_hit, ui_pointer_step, ui_scroll_by};
use ludion_engine::{Engine, extract_at};
use ludion_renderer::{QualityParams, UiInstance};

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

const EXTENTS: [(u32, u32); 3] = [(1920, 1080), (2520, 1080), (1440, 1080)];

fn engine() -> Engine {
    let mut engine = Engine::builder().build().expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn add<C: Component>(world: &mut World, id: EntityId, component: C) {
    world.insert(id, component).unwrap();
}

fn now() -> SimTime {
    SimTime::from_ticks(0, TickRate::DEFAULT)
}

/// Every drawn rect's box, in draw order: `(order, EntityId)`, so spawn order here.
fn boxes(engine: &Engine, viewport: (u32, u32)) -> Vec<[f32; 4]> {
    extract_at(
        engine.world(),
        viewport,
        ludion_assets::AssetRoot::content(engine.project_root()),
        now(),
        QualityParams::FULL.particle_density,
    )
    .expect("extracts")
    .ui
    .iter()
    .filter_map(|instance| match instance {
        UiInstance::Rect { rect_px, .. } => Some(*rect_px),
        _ => None,
    })
    .collect()
}

fn near(actual: [f32; 4], expected: [f32; 4], what: &str) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, e)| (a - e).abs() < 1e-2),
        "{what}: {actual:?} is not {expected:?}"
    );
}

fn hit(engine: &Engine, id: EntityId, viewport: (u32, u32), at: [f32; 2]) -> bool {
    ui_hit(engine.world(), id, viewport, at, now())
}

fn row(gap: f32) -> UiLayout {
    UiLayout {
        direction: UiLayoutDirection::Row,
        gap,
        ..UiLayout::default()
    }
}

fn sized(size: [f32; 2], parent: Option<EntityId>) -> UiGroup {
    UiGroup {
        size,
        group: parent,
        ..UiGroup::default()
    }
}

fn fill(parent: EntityId) -> UiRect {
    UiRect {
        fill_group: true,
        group: Some(parent),
        ..UiRect::default()
    }
}

fn grow(weight: f32) -> UiSlot {
    UiSlot {
        order: 0,
        grow: weight,
    }
}

struct Bar {
    bar: EntityId,
    buttons: Vec<EntityId>,
    rects: Vec<EntityId>,
    corner: EntityId,
}

/// Nine grown buttons in a bar `[24, W - 320]` wide on the bottom edge, and a 280-wide corner group.
fn bar(world: &mut World, spawn: fn(&mut World) -> EntityId) -> Bar {
    let bar = spawn(world);
    add(
        world,
        bar,
        UiGroup {
            anchor: Anchor::BottomLeft,
            offset: [0.0, -24.0],
            ..sized([100.0, 64.0], None)
        },
    );
    add(
        world,
        bar,
        UiSpan {
            x: Some([24.0, 320.0]),
            y: None,
        },
    );
    add(world, bar, row(8.0));
    let buttons: Vec<EntityId> = (0..9)
        .map(|_| {
            let button = spawn(world);
            add(world, button, sized([1.0, 64.0], Some(bar)));
            add(world, button, grow(1.0));
            button
        })
        .collect();
    let rects = buttons
        .iter()
        .map(|&button| {
            let rect = spawn(world);
            add(world, rect, fill(button));
            rect
        })
        .collect();
    let corner = spawn(world);
    add(
        world,
        corner,
        UiGroup {
            anchor: Anchor::BottomRight,
            offset: [-24.0, -24.0],
            ..sized([280.0, 64.0], None)
        },
    );
    let backdrop = spawn(world);
    add(world, backdrop, fill(corner));
    Bar {
        bar,
        buttons,
        rects,
        corner,
    }
}

/// 1920×1080 at two other pixel scales: 2/3 and 2.
const SCALED: [(u32, u32); 2] = [(1280, 720), (3840, 2160)];

/// Pixels per canvas unit, and the canvas width.
fn canvas((width, height): (u32, u32)) -> (f32, f32) {
    let ps = height as f32 / 1080.0;
    (ps, width as f32 / ps)
}

/// The pixel box of button `k`.
fn slot(viewport: (u32, u32), k: usize) -> [f32; 4] {
    let (ps, width) = canvas(viewport);
    let w = (width - 344.0 - 8.0 * 8.0) / 9.0;
    [24.0 + k as f32 * (w + 8.0), 992.0, w, 64.0].map(|v| v * ps)
}

fn centre([x, y, w, h]: [f32; 4]) -> [f32; 2] {
    [x + w * 0.5, y + h * 0.5]
}

#[test]
fn grown_buttons_fill_the_spanned_bar_at_every_extent() {
    let mut engine = engine();
    let ui = bar(engine.world_mut(), World::spawn_presentation);
    for viewport in EXTENTS.into_iter().chain(SCALED) {
        let (ps, width) = canvas(viewport);
        let drawn = boxes(&engine, viewport);
        assert_eq!(drawn.len(), 10, "{viewport:?}");
        for (k, &rect) in drawn.iter().take(9).enumerate() {
            near(rect, slot(viewport, k), &format!("{viewport:?} button {k}"));
        }
        let last = drawn[8];
        assert!(
            (last[0] + last[2] - (width - 320.0) * ps).abs() < 1e-2,
            "{viewport:?}: {last:?}"
        );
        let corner = drawn[9];
        near(
            corner,
            [width - 304.0, 992.0, 280.0, 64.0].map(|v| v * ps),
            "corner",
        );
        assert!(last[0] + last[2] < corner[0], "{viewport:?} overlap");
    }
    assert!(ui.bar != ui.corner);
}

#[test]
fn ui_hit_takes_the_grown_slot_and_leaves_the_gap() {
    let mut engine = engine();
    let ui = bar(engine.world_mut(), World::spawn_presentation);
    for viewport in EXTENTS {
        for k in 0..9 {
            let at = centre(slot(viewport, k));
            assert!(
                hit(&engine, ui.rects[k], viewport, at),
                "{viewport:?} button {k}"
            );
            let [x, y, w, h] = slot(viewport, k);
            let gap = [x + w + 4.0, y + h * 0.5];
            assert!(
                ui.rects.iter().all(|&r| !hit(&engine, r, viewport, gap)),
                "{viewport:?} gap after {k}"
            );
        }
    }
}

#[test]
fn spans_and_grown_groups_nest() {
    let mut engine = engine();
    let world = engine.world_mut();
    let spawn = World::spawn_presentation;
    // A span inside a fixed parent.
    let outer = spawn(world);
    add(
        world,
        outer,
        UiGroup {
            offset: [100.0, 100.0],
            ..sized([600.0, 200.0], None)
        },
    );
    let inner = spawn(world);
    add(world, inner, sized([1.0, 1.0], Some(outer)));
    add(
        world,
        inner,
        UiSpan {
            x: Some([10.0, 20.0]),
            y: Some([5.0, 5.0]),
        },
    );
    let inner_rect = spawn(world);
    add(world, inner_rect, fill(inner));
    // A 400-wide row of two grown groups.
    let row_group = spawn(world);
    add(
        world,
        row_group,
        UiGroup {
            offset: [0.0, 500.0],
            ..sized([400.0, 50.0], None)
        },
    );
    add(world, row_group, row(0.0));
    // The first holds a spanned group; its own `UiSpan` is ignored, the slot places it.
    let spanned_parent = spawn(world);
    // Both bases are 2 wide (the second's fit), so the two share the 400 evenly.
    add(world, spanned_parent, sized([2.0, 50.0], Some(row_group)));
    add(world, spanned_parent, grow(1.0));
    add(
        world,
        spanned_parent,
        UiSpan {
            x: Some([7.0, 7.0]),
            y: None,
        },
    );
    let nested = spawn(world);
    add(world, nested, sized([1.0, 1.0], Some(spanned_parent)));
    add(
        world,
        nested,
        UiSpan {
            x: Some([10.0, 10.0]),
            y: Some([0.0, 0.0]),
        },
    );
    let nested_rect = spawn(world);
    add(world, nested_rect, fill(nested));
    // The second has a row of its own and a fit the grown slot overrides.
    let grown = spawn(world);
    add(world, grown, sized([1.0, 50.0], Some(row_group)));
    add(world, grown, grow(1.0));
    add(
        world,
        grown,
        UiLayout {
            fit: UiLayoutFit::Width,
            ..row(0.0)
        },
    );
    for _ in 0..2 {
        let cell = spawn(world);
        add(
            world,
            cell,
            UiRect {
                size: [1.0, 50.0],
                group: Some(grown),
                ..UiRect::default()
            },
        );
        add(world, cell, grow(1.0));
    }
    for viewport in EXTENTS {
        let drawn = boxes(&engine, viewport);
        assert_eq!(drawn.len(), 4, "{viewport:?}");
        near(drawn[0], [110.0, 105.0, 570.0, 190.0], "span in a parent");
        near(
            drawn[1],
            [10.0, 500.0, 180.0, 50.0],
            "span in a grown group",
        );
        near(drawn[2], [200.0, 500.0, 100.0, 50.0], "first grown cell");
        near(drawn[3], [300.0, 500.0, 100.0, 50.0], "second grown cell");
    }
}

#[test]
fn text_in_a_grown_slot_keeps_its_size_and_anchors() {
    let mut engine = engine();
    let world = engine.world_mut();
    let group = world.spawn_presentation();
    add(world, group, sized([400.0, 40.0], None));
    add(world, group, row(0.0));
    let block = world.spawn_presentation();
    add(
        world,
        block,
        UiRect {
            size: [50.0, 40.0],
            group: Some(group),
            ..UiRect::default()
        },
    );
    let text = world.spawn_presentation();
    add(
        world,
        text,
        UiText {
            text: "Hi".to_string(),
            anchor: Anchor::TopRight,
            group: Some(group),
            ..UiText::default()
        },
    );
    add(world, text, grow(1.0));
    let viewport = EXTENTS[0];
    assert!(hit(&engine, text, viewport, [395.0, 8.0]), "the right end");
    assert!(!hit(&engine, text, viewport, [60.0, 8.0]), "the left end");
    assert!(!hit(&engine, text, viewport, [225.0, 8.0]), "not stretched");
}

#[test]
fn a_span_shorter_than_nothing_draws_zero_long_and_reports_l2309() {
    let mut engine = engine();
    let world = engine.world_mut();
    let group = world.spawn_presentation();
    add(world, group, sized([100.0, 64.0], None));
    add(
        world,
        group,
        UiSpan {
            x: Some([1000.0, 1000.0]),
            y: None,
        },
    );
    let rect = world.spawn_presentation();
    add(world, rect, fill(group));
    // The headless target is 16:9, so its canvas is 1920 wide.
    engine.extract_present_scene().expect("extracts");
    let reported = engine
        .world()
        .resource::<Diagnostics>()
        .map_or(0, |d| d.reported(code::UI_SPAN_NEGATIVE).count());
    assert_eq!(reported, 1);
    for drawn in boxes(&engine, EXTENTS[0]) {
        assert_eq!(drawn[2], 0.0);
    }
    // The wider canvas has room again.
    near(
        boxes(&engine, EXTENTS[1])[0],
        [1000.0, 0.0, 520.0, 64.0],
        "21:9",
    );
}

/// Focus driven by the pad, then a click on button 3, and the hash after every step.
fn drive(viewport: (u32, u32)) -> (Vec<u64>, Option<EntityId>, EntityId) {
    let mut engine = engine();
    let ui = bar(engine.world_mut(), World::spawn);
    let world = engine.world_mut();
    add(world, ui.bar, UiFocusGroup::default());
    for &button in &ui.buttons {
        add(world, button, UiFocusable {});
    }
    let cursor = world.spawn();
    add(world, cursor, UiFocus::default());

    let mut hashes = Vec::new();
    let held = UiFocusNav {
        right: true,
        ..UiFocusNav::default()
    };
    for tick in 0..6 {
        let nav = if tick % 2 == 0 {
            held
        } else {
            UiFocusNav::default()
        };
        ui_focus_step(engine.world_mut(), cursor, nav, TickRate::DEFAULT);
        hashes.push(engine.world_hash().unwrap().as_u64());
    }
    let at = centre(slot(viewport, 3));
    for (pressed, released) in [(true, false), (false, true)] {
        let pointer = UiPointer {
            position: at,
            viewport,
            pressed,
            held: pressed,
            released,
            ..UiPointer::default()
        };
        let result = ui_pointer_step(engine.world_mut(), cursor, pointer, now());
        if released {
            assert_eq!(
                result.activation.map(|a| a.item),
                Some(ui.buttons[3]),
                "{viewport:?}"
            );
        }
        hashes.push(engine.world_hash().unwrap().as_u64());
    }
    let focused = engine
        .world()
        .get::<UiFocusState>(cursor)
        .unwrap()
        .and_then(|state| state.focused);
    (hashes, focused, ui.buttons[3])
}

#[test]
fn focus_and_clicks_hash_the_same_at_every_extent() {
    let (hashes, focused, clicked) = drive(EXTENTS[0]);
    assert_eq!(focused, Some(clicked));
    for viewport in &EXTENTS[1..] {
        let other = drive(*viewport);
        assert_eq!(other.0, hashes, "{viewport:?}");
        assert_eq!(other.1, focused, "{viewport:?}");
    }
}

#[test]
fn ui_scroll_by_measures_spans_on_the_reference_canvas() {
    let mut engine = engine();
    let world = engine.world_mut();
    let spawn = World::spawn;
    let column = spawn(world);
    add(world, column, sized([200.0, 1.0], None));
    add(
        world,
        column,
        UiSpan {
            x: None,
            y: Some([100.0, 100.0]),
        },
    );
    add(world, column, UiLayout::default());
    let wide = spawn(world);
    add(world, wide, sized([1.0, 100.0], None));
    add(
        world,
        wide,
        UiSpan {
            x: Some([60.0, 60.0]),
            y: None,
        },
    );
    add(world, wide, row(0.0));
    for _ in 0..20 {
        for (parent, size) in [(column, [200.0, 50.0]), (wide, [100.0, 50.0])] {
            let child = spawn(world);
            add(
                world,
                child,
                UiRect {
                    size,
                    group: Some(parent),
                    ..UiRect::default()
                },
            );
        }
    }
    // 1000 of content in 880, and 2000 in the 1800 of a 1920-wide canvas.
    assert_eq!(ui_scroll_by(world, column, f32::INFINITY), 120.0);
    assert_eq!(ui_scroll_by(world, wide, f32::INFINITY), 200.0);
}

/// The focused item and hash after each step of a walk down a spanned, scrolling column, and where
/// it ends.
fn walk(viewport: (u32, u32)) -> (Vec<u64>, f32, Option<EntityId>, EntityId) {
    let mut engine = engine();
    let world = engine.world_mut();
    let column = world.spawn();
    add(world, column, sized([200.0, 1.0], None));
    add(
        world,
        column,
        UiSpan {
            x: None,
            y: Some([100.0, 100.0]),
        },
    );
    add(world, column, UiLayout::default());
    add(world, column, UiFocusGroup::default());
    let items: Vec<EntityId> = (0..20)
        .map(|k| {
            let item = world.spawn();
            add(
                world,
                item,
                UiRect {
                    size: [200.0, 80.0],
                    group: Some(column),
                    ..UiRect::default()
                },
            );
            add(world, item, UiFocusable {});
            if k == 0 {
                add(world, item, grow(1.0));
            }
            item
        })
        .collect();
    let cursor = world.spawn();
    add(world, cursor, UiFocus::default());

    let mut hashes = Vec::new();
    for tick in 0..30 {
        let nav = UiFocusNav {
            down: tick % 2 == 0,
            ..UiFocusNav::default()
        };
        ui_focus_step(engine.world_mut(), cursor, nav, TickRate::DEFAULT);
        hashes.push(engine.world_hash().unwrap().as_u64());
    }
    // Click the walked-to item where this extent draws it.
    let at = centre(boxes(&engine, viewport)[15]);
    for (pressed, released) in [(true, false), (false, true)] {
        let pointer = UiPointer {
            position: at,
            viewport,
            pressed,
            held: pressed,
            released,
            ..UiPointer::default()
        };
        let result = ui_pointer_step(engine.world_mut(), cursor, pointer, now());
        if released {
            assert_eq!(
                result.activation.map(|a| a.item),
                Some(items[15]),
                "{viewport:?}"
            );
        }
        hashes.push(engine.world_hash().unwrap().as_u64());
    }
    let world = engine.world();
    let scroll = world.get::<UiLayout>(column).unwrap().unwrap().scroll;
    let focused = world
        .get::<UiFocusState>(cursor)
        .unwrap()
        .and_then(|state| state.focused);
    (hashes, scroll, focused, items[15])
}

#[test]
fn focus_walking_a_spanned_scrolling_column_hashes_the_same_at_every_extent() {
    let (hashes, scroll, focused, reached) = walk(EXTENTS[0]);
    assert!(scroll > 0.0, "the walk went past the fold");
    assert_eq!(focused, Some(reached));
    for viewport in SCALED.into_iter().chain([(1080, 1920)]) {
        let other = walk(viewport);
        assert_eq!(other.0, hashes, "{viewport:?}");
        assert_eq!((other.1, other.2), (scroll, focused), "{viewport:?}");
    }
}

#[test]
fn a_world_anchor_moves_a_spanned_group_on_the_other_axis_only() {
    let mut engine = engine();
    let world = engine.world_mut();
    let target = world.spawn_presentation();
    add(world, target, Transform::default());
    for spanned in [false, true] {
        let group = world.spawn_presentation();
        add(
            world,
            group,
            UiGroup {
                anchor: Anchor::Center,
                ..sized([200.0, 40.0], None)
            },
        );
        if spanned {
            add(
                world,
                group,
                UiSpan {
                    x: Some([100.0, 300.0]),
                    y: None,
                },
            );
        }
        let mut anchor = UiWorldAnchor::new(target);
        anchor.world_offset = [2.0, 1.0, 0.0];
        add(world, group, anchor);
        let rect = world.spawn_presentation();
        add(world, rect, fill(group));
    }
    for viewport in EXTENTS {
        let (ps, width) = canvas(viewport);
        let rows = boxes(&engine, viewport);
        let [free, spanned] = [rows[0], rows[1]];
        assert!(
            free[1] + free[3] * 0.5 < 540.0 * ps - 1.0,
            "{viewport:?}: the target is above the centre: {free:?}"
        );
        near(
            spanned,
            [100.0 * ps, free[1], (width - 400.0) * ps, 40.0 * ps],
            &format!("{viewport:?}"),
        );
    }
    // The presenter re-places the rows by this mask, so the spanned axis must be off in it too.
    let (_, blend) = engine.extract_present_scene().expect("the scene extracts");
    let follows: Vec<[bool; 2]> = blend.ui_anchors.iter().map(|a| a.follows).collect();
    assert_eq!(follows, [[true, true], [false, true]]);
}
