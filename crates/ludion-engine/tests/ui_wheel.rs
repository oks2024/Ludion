//! Wheel scrolling of `UiLayout` groups through `ui_pointer_step` and `ui_scroll_by`: which
//! scroller a wheel reaches (nesting, gaps, backdrops, covering panels, scale, cursor kinds), what
//! it writes and reports, and the same hash identities as the rest of the pointer.

use std::sync::atomic::{AtomicU32, Ordering};

use ludion_components::ui::UiWorldAnchor;
use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::{SystemCtx, World};
use ludion_engine::Engine;
use ludion_engine::components::{
    UiClipShape, UiDraggable, UiFocus, UiFocusGroup, UiFocusState, UiFocusable, UiGroup, UiLayout,
    UiLayoutDirection, UiLayoutFit, UiPointerState, UiRect, UiSlot, UiText,
};
use ludion_engine::ui::{
    UiFocusNav, UiPointer, UiPointerResult, ui_focus_step, ui_pointer_step, ui_scroll_by,
};
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::{InputEvent, InputState};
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

const VIEWPORT: (u32, u32) = (1920, 1080);
const ORIGIN: [f32; 2] = [100.0, 100.0];
/// Over the first row of a default list, away from any text.
const OVER_LIST: [f32; 2] = [280.0, 125.0];
const NOWHERE: [f32; 2] = [1700.0, 900.0];

/// What a list is built from; the default is a clipped column, 5 rows of 200 × 50 in a 200 × 100
/// box: 250 of content, 150 of scroll.
#[derive(Clone)]
struct Spec {
    offset: [f32; 2],
    size: [f32; 2],
    direction: UiLayoutDirection,
    rows: usize,
    row: [f32; 2],
    gap: f32,
    group: Option<EntityId>,
    wheel_step: f32,
    clip: bool,
    scale: f32,
    focus: bool,
}

impl Default for Spec {
    fn default() -> Self {
        Spec {
            offset: ORIGIN,
            size: [200.0, 100.0],
            direction: UiLayoutDirection::Column,
            rows: 5,
            row: [200.0, 50.0],
            gap: 0.0,
            group: None,
            wheel_step: 40.0,
            clip: true,
            scale: 1.0,
            focus: false,
        }
    }
}

struct List {
    id: EntityId,
    rows: Vec<EntityId>,
}

fn add_list(world: &mut World, spawn: fn(&mut World) -> EntityId, spec: &Spec) -> List {
    let id = spawn(world);
    world
        .insert(
            id,
            UiGroup {
                offset: spec.offset,
                size: spec.size,
                group: spec.group,
                scale: spec.scale,
                clip: if spec.clip {
                    UiClipShape::Rect
                } else {
                    UiClipShape::None
                },
                ..UiGroup::default()
            },
        )
        .unwrap();
    world
        .insert(
            id,
            UiLayout {
                direction: spec.direction,
                gap: spec.gap,
                wheel_step: spec.wheel_step,
                ..UiLayout::default()
            },
        )
        .unwrap();
    if spec.focus {
        world.insert(id, UiFocusGroup::default()).unwrap();
    }
    let rows = (0..spec.rows)
        .map(|_| {
            let row = spawn(world);
            world
                .insert(
                    row,
                    UiRect {
                        size: spec.row,
                        group: Some(id),
                        ..UiRect::default()
                    },
                )
                .unwrap();
            if spec.focus {
                world.insert(row, UiFocusable {}).unwrap();
            }
            row
        })
        .collect();
    List { id, rows }
}

struct Rig {
    engine: Engine,
    cursor: EntityId,
}

impl Rig {
    fn new() -> Self {
        Self::of(World::spawn)
    }

    fn of(spawn: fn(&mut World) -> EntityId) -> Self {
        let mut engine = Engine::builder().build().expect("boots");
        engine.load_inline_scene(SCENE).expect("the scene loads");
        let cursor = spawn(engine.world_mut());
        engine
            .world_mut()
            .insert(cursor, UiFocus::default())
            .unwrap();
        Rig { engine, cursor }
    }

    fn list(&mut self, spec: &Spec) -> List {
        add_list(self.engine.world_mut(), World::spawn, spec)
    }

    fn step(&mut self, pointer: UiPointer) -> UiPointerResult {
        ui_pointer_step(self.engine.world_mut(), self.cursor, pointer, now())
    }

    fn wheel(&mut self, position: [f32; 2], wheel: [f32; 2]) -> UiPointerResult {
        self.step(wheel_at(position, wheel))
    }

    fn scroll(&self, id: EntityId) -> f32 {
        self.engine
            .world()
            .get::<UiLayout>(id)
            .unwrap()
            .unwrap()
            .scroll
    }

    fn set_scroll(&mut self, id: EntityId, scroll: f32) {
        self.engine
            .world_mut()
            .get_mut::<UiLayout>(id)
            .unwrap()
            .unwrap()
            .scroll = scroll;
    }

    fn state(&self) -> Option<UiPointerState> {
        self.engine
            .world()
            .get::<UiPointerState>(self.cursor)
            .unwrap()
            .copied()
    }

    fn focused(&self) -> Option<EntityId> {
        self.engine
            .world()
            .get::<UiFocusState>(self.cursor)
            .unwrap()
            .and_then(|s| s.focused)
    }
}

fn now() -> SimTime {
    SimTime::from_ticks(0, TickRate::DEFAULT)
}

fn wheel_at(position: [f32; 2], wheel: [f32; 2]) -> UiPointer {
    UiPointer {
        position,
        viewport: VIEWPORT,
        wheel,
        ..UiPointer::default()
    }
}

#[test]
fn a_column_scrolls_a_notch_each_way() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    assert!(rig.wheel(OVER_LIST, [0.0, -1.0]).wheel_consumed);
    assert_eq!(rig.scroll(list.id), 40.0);
    rig.wheel(OVER_LIST, [0.0, 1.0]);
    assert_eq!(rig.scroll(list.id), 0.0);
}

#[test]
fn a_wheel_outside_the_window_scrolls_nothing() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    let mut input = InputState::default();
    input.begin_tick();
    input.apply(InputEvent::MouseMove {
        position: OVER_LIST,
    });
    input.apply(InputEvent::CursorInside { inside: false });
    input.apply(InputEvent::MouseWheel { delta: [0.0, -1.0] });
    let result = rig.step(UiPointer::from_input(&input, VIEWPORT));
    assert!(!result.wheel_consumed);
    assert_eq!(rig.scroll(list.id), 0.0);
}

#[test]
fn a_row_scrolls_from_either_wheel_axis() {
    let spec = Spec {
        size: [200.0, 100.0],
        direction: UiLayoutDirection::Row,
        row: [100.0, 100.0],
        ..Spec::default()
    };
    let mut rig = Rig::new();
    let list = rig.list(&spec);
    rig.wheel(OVER_LIST, [-1.0, 0.0]);
    assert_eq!(rig.scroll(list.id), 40.0);
    rig.wheel(OVER_LIST, [0.0, -1.0]);
    assert_eq!(rig.scroll(list.id), 80.0, "a vertical wheel moves a row");
}

#[test]
fn a_horizontal_wheel_over_a_lone_column_moves_nothing() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    let result = rig.wheel(OVER_LIST, [-1.0, 0.0]);
    assert_eq!(rig.scroll(list.id), 0.0);
    assert!(!result.wheel_consumed);
}

#[test]
fn a_diagonal_delta_on_a_row_adds_both_axes() {
    let spec = Spec {
        direction: UiLayoutDirection::Row,
        row: [100.0, 100.0],
        ..Spec::default()
    };
    let mut rig = Rig::new();
    let list = rig.list(&spec);
    rig.wheel(OVER_LIST, [-1.0, -1.0]);
    assert_eq!(rig.scroll(list.id), 80.0);
}

#[test]
fn a_fractional_wheel_scales_the_notch() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    rig.wheel(OVER_LIST, [0.0, -0.25]);
    assert_eq!(rig.scroll(list.id), 10.0);
    for _ in 0..3 {
        rig.wheel(OVER_LIST, [0.0, -0.25]);
    }
    assert_eq!(rig.scroll(list.id), 40.0, "four quarters are one notch");
}

#[test]
fn the_scroll_clamps_at_both_ends() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    rig.wheel(OVER_LIST, [0.0, -10.0]);
    assert_eq!(rig.scroll(list.id), 150.0);
    rig.wheel(OVER_LIST, [0.0, 10.0]);
    assert_eq!(rig.scroll(list.id), 0.0);
}

#[test]
fn a_stale_stored_scroll_steps_back_from_the_maximum() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    rig.set_scroll(list.id, 1000.0);
    rig.wheel(OVER_LIST, [0.0, 1.0]);
    assert_eq!(rig.scroll(list.id), 110.0);
}

#[test]
fn nothing_is_written_at_an_end() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    rig.set_scroll(list.id, 1000.0);
    let result = rig.wheel(OVER_LIST, [0.0, -1.0]);
    assert!(result.wheel_consumed);
    assert_eq!(
        rig.scroll(list.id),
        1000.0,
        "the applied scroll did not move"
    );
    rig.set_scroll(list.id, 0.0);
    rig.wheel(OVER_LIST, [0.0, 1.0]);
    assert_eq!(rig.scroll(list.id), 0.0);
}

/// An outer column of 200 × 200 holding an inner scroller and three plain 100-tall rows.
fn nested(rig: &mut Rig, inner_step: f32) -> (EntityId, EntityId) {
    let world = rig.engine.world_mut();
    let outer = add_list(
        world,
        World::spawn,
        &Spec {
            size: [200.0, 200.0],
            rows: 3,
            row: [200.0, 100.0],
            ..Spec::default()
        },
    );
    let inner = add_list(
        world,
        World::spawn,
        &Spec {
            offset: [0.0, 0.0],
            group: Some(outer.id),
            wheel_step: inner_step,
            ..Spec::default()
        },
    );
    world
        .insert(
            inner.id,
            UiSlot {
                order: -1,
                grow: 0.0,
            },
        )
        .unwrap();
    (outer.id, inner.id)
}

#[test]
fn nested_columns_hand_the_wheel_outward_at_the_end() {
    let mut rig = Rig::new();
    let (outer, inner) = nested(&mut rig, 40.0);
    for _ in 0..4 {
        rig.wheel(OVER_LIST, [0.0, -1.0]);
    }
    assert_eq!((rig.scroll(inner), rig.scroll(outer)), (150.0, 0.0));
    let result = rig.wheel(OVER_LIST, [0.0, -1.0]);
    assert!(result.wheel_consumed);
    assert_eq!((rig.scroll(inner), rig.scroll(outer)), (150.0, 40.0));
}

#[test]
fn nested_columns_hand_the_wheel_towards_the_start() {
    let mut rig = Rig::new();
    let (outer, inner) = nested(&mut rig, 40.0);
    rig.set_scroll(outer, 80.0);
    let result = rig.wheel(OVER_LIST, [0.0, 1.0]);
    assert!(result.wheel_consumed);
    assert_eq!((rig.scroll(inner), rig.scroll(outer)), (0.0, 40.0));
}

#[test]
fn the_wheel_scrolls_while_the_left_button_is_held() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    let held = UiPointer {
        held: true,
        ..wheel_at(OVER_LIST, [0.0, -1.0])
    };
    let result = rig.step(held);
    assert!(result.wheel_consumed);
    assert_eq!(rig.scroll(list.id), 40.0);
    let result = rig.step(UiPointer {
        released: true,
        ..wheel_at(OVER_LIST, [0.0, -1.0])
    });
    assert!(result.wheel_consumed);
    assert_eq!(rig.scroll(list.id), 80.0);
}

#[test]
fn an_inner_with_no_wheel_step_is_skipped() {
    let mut rig = Rig::new();
    let (outer, inner) = nested(&mut rig, 0.0);
    rig.wheel(OVER_LIST, [0.0, -1.0]);
    assert_eq!((rig.scroll(inner), rig.scroll(outer)), (0.0, 40.0));
}

#[test]
fn wheel_consumed_only_for_a_scroller_that_overflows_and_clips() {
    // At its end a scroller still takes the wheel.
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    rig.wheel(OVER_LIST, [0.0, -10.0]);
    assert!(rig.wheel(OVER_LIST, [0.0, -1.0]).wheel_consumed);
    assert!(rig.state().unwrap().wheel_consumed);
    assert_eq!(rig.scroll(list.id), 150.0);

    // Over a plain panel, over nothing.
    let panel = rig.engine.world_mut().spawn();
    rig.engine
        .world_mut()
        .insert(
            panel,
            UiRect {
                offset: [600.0, 600.0],
                ..UiRect::default()
            },
        )
        .unwrap();
    let on_panel = rig.wheel([650.0, 650.0], [0.0, -1.0]);
    assert!(on_panel.consumed && !on_panel.wheel_consumed);
    assert!(!rig.wheel(NOWHERE, [0.0, -1.0]).wheel_consumed);

    // A lone group that opted out, one that does not clip, one that fits.
    let cases = [
        Spec {
            wheel_step: 0.0,
            ..Spec::default()
        },
        Spec {
            clip: false,
            ..Spec::default()
        },
        Spec {
            rows: 2,
            ..Spec::default()
        },
    ];
    for spec in cases {
        let mut rig = Rig::new();
        let list = rig.list(&spec);
        let result = rig.wheel(OVER_LIST, [0.0, -1.0]);
        assert!(!result.wheel_consumed, "step {}", spec.wheel_step);
        assert_eq!(rig.scroll(list.id), 0.0);
    }
}

#[test]
fn a_fitted_group_with_fractional_sizes_does_not_overflow() {
    let mut rig = Rig::new();
    let world = rig.engine.world_mut();
    let list = world.spawn();
    world
        .insert(
            list,
            UiGroup {
                offset: ORIGIN,
                size: [10.0, 10.0],
                clip: UiClipShape::Rect,
                ..UiGroup::default()
            },
        )
        .unwrap();
    world
        .insert(
            list,
            UiLayout {
                gap: 0.1,
                padding: 7.7,
                fit: UiLayoutFit::Both,
                ..UiLayout::default()
            },
        )
        .unwrap();
    for height in [17.17; 3] {
        let row = world.spawn();
        world
            .insert(
                row,
                UiRect {
                    size: [190.7, height],
                    group: Some(list),
                    ..UiRect::default()
                },
            )
            .unwrap();
    }
    let result = rig.wheel([200.0, 115.0], [0.0, -1.0]);
    assert!(result.hovered.is_some());
    assert!(!result.wheel_consumed);
    assert_eq!(rig.scroll(list), 0.0);
}

/// Spaced rows: 5 of 200 × 40, 10 apart in a 200 × 100 box.
fn gapped() -> Spec {
    Spec {
        row: [200.0, 40.0],
        gap: 10.0,
        ..Spec::default()
    }
}
/// Between the first and second row of [`gapped`].
const IN_GAP: [f32; 2] = [200.0, 145.0];

#[test]
fn a_gap_between_rows_scrolls_with_nothing_behind() {
    let mut rig = Rig::new();
    let list = rig.list(&gapped());
    let result = rig.wheel(IN_GAP, [0.0, -1.0]);
    assert_eq!(result.hovered, None, "the pick finds nothing in a gap");
    assert!(result.wheel_consumed);
    assert_eq!(rig.scroll(list.id), 40.0);
}

#[test]
fn a_gap_with_the_outer_groups_backdrop_behind_scrolls() {
    let mut rig = Rig::new();
    let world = rig.engine.world_mut();
    let outer = world.spawn();
    world
        .insert(
            outer,
            UiGroup {
                offset: ORIGIN,
                size: [200.0, 100.0],
                ..UiGroup::default()
            },
        )
        .unwrap();
    let backdrop = world.spawn();
    world
        .insert(
            backdrop,
            UiRect {
                group: Some(outer),
                fill_group: true,
                order: -1,
                ..UiRect::default()
            },
        )
        .unwrap();
    let list = add_list(
        world,
        World::spawn,
        &Spec {
            offset: [0.0, 0.0],
            group: Some(outer),
            ..gapped()
        },
    );
    let result = rig.wheel(IN_GAP, [0.0, -1.0]);
    assert_eq!(result.hovered, Some(backdrop));
    assert_eq!(rig.scroll(list.id), 40.0);
}

#[test]
fn a_gap_with_a_self_backdrop_scrolls() {
    let mut rig = Rig::new();
    let list = rig.list(&gapped());
    rig.engine
        .world_mut()
        .insert(
            list.id,
            UiRect {
                group: Some(list.id),
                fill_group: true,
                order: -1,
                ..UiRect::default()
            },
        )
        .unwrap();
    let result = rig.wheel(IN_GAP, [0.0, -1.0]);
    assert_eq!(result.hovered, Some(list.id));
    assert_eq!(rig.scroll(list.id), 40.0);
}

fn cover(rig: &mut Rig, order: i32) -> EntityId {
    let world = rig.engine.world_mut();
    let panel = world.spawn();
    world
        .insert(
            panel,
            UiRect {
                offset: ORIGIN,
                size: [200.0, 100.0],
                order,
                ..UiRect::default()
            },
        )
        .unwrap();
    panel
}

#[test]
fn a_panel_over_the_scroller_blocks_over_a_row_and_over_a_gap() {
    for point in [OVER_LIST, IN_GAP] {
        let mut rig = Rig::new();
        let list = rig.list(&gapped());
        let panel = cover(&mut rig, 5);
        let result = rig.wheel(point, [0.0, -1.0]);
        assert_eq!(result.hovered, Some(panel));
        assert!(!result.wheel_consumed);
        assert_eq!(rig.scroll(list.id), 0.0);
    }
}

#[test]
fn a_panel_between_a_rows_backdrop_and_its_text_still_blocks() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    for &row in &list.rows {
        rig.engine
            .world_mut()
            .insert(
                row,
                UiText {
                    text: "A".to_string(),
                    group: Some(list.id),
                    order: 10,
                    ..UiText::default()
                },
            )
            .unwrap();
    }
    // The row rect is hovered away from its glyph; without the panel the wheel scrolls.
    let free = rig.wheel(OVER_LIST, [0.0, -1.0]);
    assert_eq!(free.hovered, Some(list.rows[0]));
    assert_eq!(rig.scroll(list.id), 40.0);
    rig.set_scroll(list.id, 0.0);

    cover(&mut rig, 5);
    let result = rig.wheel(OVER_LIST, [0.0, -1.0]);
    assert!(!result.wheel_consumed);
    assert_eq!(rig.scroll(list.id), 0.0);
}

#[test]
fn a_scaled_group_scrolls_canvas_units_and_hits_its_scaled_edge() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec {
        scale: 2.0,
        ..Spec::default()
    });
    // Scaled about its centre (200, 150) the box spans x 0..400 and y 50..250.
    let result = rig.wheel([380.0, 240.0], [0.0, -1.0]);
    assert!(result.hovered.is_some() && result.wheel_consumed);
    assert_eq!(rig.scroll(list.id), 40.0);
    assert!(!rig.wheel([420.0, 150.0], [0.0, -1.0]).wheel_consumed);
}

/// Steps the presentation cursor from a presentation system.
struct Driver {
    cursor: EntityId,
    pointer: UiPointer,
}

fn drive(world: &mut World, ctx: &SystemCtx) {
    let driver = world.resource::<Driver>().unwrap();
    let (cursor, pointer) = (driver.cursor, driver.pointer);
    ui_pointer_step(world, cursor, pointer, ctx.time);
}

#[test]
fn a_presentation_cursor_scrolls_a_presentation_list() {
    let mut engine = Engine::builder()
        .presentation_system("drive", drive)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let list = add_list(
        engine.world_mut(),
        World::spawn_presentation,
        &Spec::default(),
    );
    let cursor = engine.world_mut().spawn_presentation();
    engine
        .world_mut()
        .insert(cursor, UiFocus::default())
        .unwrap();
    engine.world_mut().insert_resource(Driver {
        cursor,
        pointer: wheel_at(OVER_LIST, [0.0, -1.0]),
    });
    engine.advance_live();
    let scroll = engine
        .world()
        .get::<UiLayout>(list.id)
        .unwrap()
        .unwrap()
        .scroll;
    assert_eq!(scroll, 40.0);
}

#[test]
fn a_sim_cursor_ignores_a_presentation_list() {
    let mut rig = Rig::new();
    let list = add_list(
        rig.engine.world_mut(),
        World::spawn_presentation,
        &Spec::default(),
    );
    let result = rig.wheel(OVER_LIST, [0.0, -1.0]);
    assert!(!result.wheel_consumed);
    assert_eq!(rig.scroll(list.id), 0.0);
}

#[test]
fn hover_and_focus_follow_the_scroll_on_the_next_tick() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec {
        focus: true,
        ..Spec::default()
    });
    let at = [200.0, 125.0];
    rig.step(wheel_at(at, [0.0, 0.0]));
    assert_eq!(rig.focused(), Some(list.rows[0]));

    let scrolled = rig.wheel(at, [0.0, -1.0]);
    assert_eq!(rig.scroll(list.id), 40.0);
    assert_eq!(
        scrolled.hovered,
        Some(list.rows[0]),
        "picked before the write"
    );
    assert_eq!(rig.focused(), Some(list.rows[0]));

    let next = rig.wheel(at, [0.0, 0.0]);
    assert_eq!(next.hovered, Some(list.rows[1]));
    assert_eq!(rig.focused(), Some(list.rows[1]));
    assert_eq!(rig.scroll(list.id), 40.0, "focus never writes scroll");
}

#[test]
fn a_pad_press_scrolls_to_an_item_the_wheel_pushed_out_of_view() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec {
        focus: true,
        ..gapped()
    });
    rig.step(wheel_at([200.0, 120.0], [0.0, 0.0]));
    assert_eq!(rig.focused(), Some(list.rows[0]));
    rig.wheel([200.0, 120.0], [0.0, -10.0]);
    assert_eq!(rig.scroll(list.id), 140.0, "the first row is out of view");

    let down = UiFocusNav {
        down: true,
        ..UiFocusNav::default()
    };
    ui_focus_step(rig.engine.world_mut(), rig.cursor, down, TickRate::DEFAULT);
    assert_eq!(rig.focused(), Some(list.rows[1]));
    let scroll = rig.scroll(list.id);
    // The second row spans 50..90 of the content; the view is [scroll, scroll + 100].
    assert!(scroll <= 50.0 && scroll + 100.0 >= 90.0, "scroll {scroll}");
}

#[test]
fn ui_scroll_by_moves_clamps_and_returns_the_distance() {
    let mut world = World::new();
    let list = add_list(&mut world, World::spawn, &Spec::default()).id;
    let scroll = |world: &World| world.get::<UiLayout>(list).unwrap().unwrap().scroll;
    assert_eq!(ui_scroll_by(&mut world, list, 60.0), 60.0);
    assert_eq!(ui_scroll_by(&mut world, list, -20.0), -20.0);
    assert_eq!(scroll(&world), 40.0);
    assert_eq!(ui_scroll_by(&mut world, list, 500.0), 110.0);
    assert_eq!(ui_scroll_by(&mut world, list, 1.0), 0.0);
    assert_eq!(ui_scroll_by(&mut world, list, -500.0), -150.0);
    assert_eq!(ui_scroll_by(&mut world, list, -1.0), 0.0);
    assert_eq!(scroll(&world), 0.0);
    assert_eq!(ui_scroll_by(&mut world, list, f32::NAN), 0.0);
    assert_eq!(scroll(&world), 0.0);
    assert_eq!(ui_scroll_by(&mut world, list, f32::INFINITY), 150.0);
    assert_eq!(ui_scroll_by(&mut world, list, f32::NEG_INFINITY), -150.0);
    assert_eq!(scroll(&world), 0.0);

    let plain = world.spawn();
    world.insert(plain, UiGroup::default()).unwrap();
    assert_eq!(ui_scroll_by(&mut world, plain, 10.0), 0.0);
    world.despawn(list).unwrap();
    assert_eq!(ui_scroll_by(&mut world, list, 10.0), 0.0);
}

#[test]
fn ui_scroll_by_ignores_clip_and_wheel_step() {
    let mut world = World::new();
    let list = add_list(
        &mut world,
        World::spawn,
        &Spec {
            clip: false,
            wheel_step: 0.0,
            ..Spec::default()
        },
    )
    .id;
    assert_eq!(ui_scroll_by(&mut world, list, 30.0), 30.0);
}

/// Scrolls one scripted list from the frame number: notches, fractions and reversals.
fn wheel_driver(world: &mut World, ctx: &SystemCtx) {
    let cursors: Vec<EntityId> = world.query_ids::<(&UiFocus,)>().map(|(id, _)| id).collect();
    let f = ctx.frame.0;
    let wheel = match f % 13 {
        0 | 1 => [0.0, -1.0],
        4 => [0.0, -0.25],
        7 => [0.0, 1.0],
        10 => [0.0, 0.5],
        _ => [0.0, 0.0],
    };
    let pointer = wheel_at([200.0, 110.0 + (f % 5) as f32 * 8.0], wheel);
    for cursor in cursors {
        ui_pointer_step(world, cursor, pointer, ctx.time);
    }
}

fn scripted_bare() -> Engine {
    let mut engine = Engine::builder()
        .system("wheel_driver", wheel_driver)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn scripted() -> Engine {
    let mut engine = scripted_bare();
    let world = engine.world_mut();
    add_list(
        world,
        World::spawn,
        &Spec {
            rows: 12,
            focus: true,
            ..Spec::default()
        },
    );
    let cursor = world.spawn();
    world.insert(cursor, UiFocus::default()).unwrap();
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
fn a_scripted_wheel_run_repeats_its_hash_trace() {
    let a = trace(&mut scripted(), 120);
    let b = trace(&mut scripted(), 120);
    assert_eq!(a, b);
    assert!(a.windows(2).any(|w| w[0] != w[1]), "the wheel moves state");
}

#[test]
fn the_wheel_trace_is_thread_count_invariant() {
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
fn a_wheel_run_continues_after_a_mid_run_restore() {
    let whole = trace(&mut scripted(), 120);
    let mut first = scripted();
    let split = 50;
    assert_eq!(trace(&mut first, split as u64), whole[..split]);
    let snapshot = snapshot_of(&mut first);
    let mut restored = scripted_bare();
    restored
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .expect("restores");
    assert_eq!(
        trace(&mut restored, (whole.len() - split) as u64),
        whole[split..]
    );
}

#[test]
fn a_zero_wheel_changes_nothing_and_leaves_no_key() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    rig.wheel(OVER_LIST, [0.0, 0.0]);
    let first = rig.engine.world_hash().unwrap();
    for _ in 0..5 {
        rig.wheel(OVER_LIST, [0.0, 0.0]);
        assert_eq!(rig.engine.world_hash().unwrap(), first);
    }
    let state = serde_json::to_value(rig.state().unwrap()).unwrap();
    assert!(state.get("wheel_consumed").is_none(), "{state}");
    assert_eq!(rig.scroll(list.id), 0.0);

    rig.wheel(OVER_LIST, [0.0, -1.0]);
    let state = serde_json::to_value(rig.state().unwrap()).unwrap();
    assert_eq!(state["wheel_consumed"], true);
}

#[test]
fn a_non_finite_component_does_not_drop_the_other() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    let result = rig.wheel(OVER_LIST, [f32::NAN, -1.0]);
    assert!(result.wheel_consumed);
    assert_eq!(rig.scroll(list.id), 40.0);
}

/// A 200 x 100 clipped column of `rows` row groups, each 40 tall and holding a rect.
fn group_rows(rig: &mut Rig, rows: usize, gap: f32, spacers: bool) -> EntityId {
    let list = rig
        .list(&Spec {
            rows: 0,
            gap,
            ..Spec::default()
        })
        .id;
    let world = rig.engine.world_mut();
    for i in 0..rows {
        if spacers && i > 0 {
            let spacer = world.spawn();
            let group = UiGroup {
                size: [200.0, 100.0],
                group: Some(list),
                ..UiGroup::default()
            };
            world.insert(spacer, group).unwrap();
        }
        let row = world.spawn();
        let group = UiGroup {
            size: [200.0, 40.0],
            group: Some(list),
            ..UiGroup::default()
        };
        world.insert(row, group).unwrap();
        let rect = world.spawn();
        let face = UiRect {
            group: Some(row),
            fill_group: true,
            ..UiRect::default()
        };
        world.insert(rect, face).unwrap();
    }
    list
}

const CENTRE: [f32; 2] = [200.0, 150.0];

fn scrolls_to_the_end_with_every_row_culled(spacers: bool) {
    let mut rig = Rig::new();
    let list = group_rows(&mut rig, 5, 150.0, spacers);
    let mut previous = -1.0;
    for notch in 0..60 {
        let result = rig.wheel(CENTRE, [0.0, -1.0]);
        assert!(result.wheel_consumed, "notch {notch}");
        let scroll = rig.scroll(list);
        assert!(scroll >= previous, "notch {notch}: {scroll}");
        previous = scroll;
    }
    assert!(previous > 400.0, "the list reached its end: {previous}");
    assert!(
        rig.wheel(CENTRE, [0.0, -1.0]).wheel_consumed,
        "also at the end"
    );
}

#[test]
fn a_scroller_keeps_the_wheel_when_every_row_is_culled() {
    scrolls_to_the_end_with_every_row_culled(false);
}

#[test]
fn a_scroller_keeps_the_wheel_across_empty_spacers() {
    scrolls_to_the_end_with_every_row_culled(true);
}

#[test]
fn a_panel_still_blocks_a_scroller_whose_rows_are_all_culled() {
    let mut rig = Rig::new();
    let list = group_rows(&mut rig, 5, 150.0, false);
    rig.set_scroll(list, 40.0);
    let panel = cover(&mut rig, 5);
    let result = rig.wheel(CENTRE, [0.0, -1.0]);
    assert_eq!(result.hovered, Some(panel));
    assert!(!result.wheel_consumed);
    assert_eq!(rig.scroll(list), 40.0);
}

#[test]
fn a_hidden_row_does_not_lower_the_floor() {
    let mut rig = Rig::new();
    let list = rig.list(&gapped());
    let world = rig.engine.world_mut();
    let backdrop = world.spawn();
    let face = UiRect {
        group: Some(list.id),
        fill_group: true,
        order: -1,
        ..UiRect::default()
    };
    world.insert(backdrop, face).unwrap();
    let hidden = world.spawn();
    let group = UiGroup {
        size: [200.0, 40.0],
        group: Some(list.id),
        visible: false,
        ..UiGroup::default()
    };
    world.insert(hidden, group).unwrap();
    let low = world.spawn();
    let face = UiRect {
        group: Some(hidden),
        fill_group: true,
        order: -10,
        ..UiRect::default()
    };
    world.insert(low, face).unwrap();
    let result = rig.wheel(IN_GAP, [0.0, -1.0]);
    assert_eq!(result.hovered, Some(backdrop));
    assert!(result.wheel_consumed);
    assert_eq!(rig.scroll(list.id), 40.0);
}

#[test]
fn ui_scroll_by_from_a_presentation_system_returns_zero() {
    struct Target(EntityId);
    static APPLIED: AtomicU32 = AtomicU32::new(u32::MAX);
    fn nudge(world: &mut World, _: &SystemCtx) {
        let Target(list) = *world.resource::<Target>().unwrap();
        let applied = ui_scroll_by(world, list, 30.0);
        APPLIED.store(applied.to_bits(), Ordering::SeqCst);
    }
    let mut engine = Engine::builder()
        .presentation_system("nudge", nudge)
        .build()
        .expect("boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    let list = add_list(engine.world_mut(), World::spawn, &Spec::default()).id;
    engine.world_mut().insert_resource(Target(list));
    engine.advance_live();
    assert_eq!(f32::from_bits(APPLIED.load(Ordering::SeqCst)), 0.0);
    let scroll = engine
        .world()
        .get::<UiLayout>(list)
        .unwrap()
        .unwrap()
        .scroll;
    assert_eq!(scroll, 0.0);
}

#[test]
fn a_huge_wheel_clamps_to_an_end() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    for huge in [-1e38, -1e30] {
        rig.set_scroll(list.id, 0.0);
        rig.wheel(OVER_LIST, [0.0, huge]);
        assert_eq!(rig.scroll(list.id), 150.0, "{huge}");
    }
    rig.wheel(OVER_LIST, [0.0, 1e38]);
    assert_eq!(rig.scroll(list.id), 0.0);
}

#[test]
fn a_drag_ghost_holding_a_scroller_never_takes_the_wheel() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    let world = rig.engine.world_mut();
    let ghost = world.spawn();
    let group = UiGroup {
        size: [200.0, 100.0],
        visible: false,
        ..UiGroup::default()
    };
    world.insert(ghost, group).unwrap();
    let inner = add_list(
        world,
        World::spawn,
        &Spec {
            offset: [0.0, 0.0],
            group: Some(ghost),
            ..Spec::default()
        },
    );
    let panel = world.spawn();
    let group = UiGroup {
        offset: [1000.0, 600.0],
        size: [100.0, 50.0],
        ..UiGroup::default()
    };
    world.insert(panel, group).unwrap();
    world.insert(panel, UiLayout::default()).unwrap();
    world.insert(panel, UiFocusGroup::default()).unwrap();
    let source = world.spawn();
    let card = UiGroup {
        size: [100.0, 50.0],
        group: Some(panel),
        ..UiGroup::default()
    };
    world.insert(source, card).unwrap();
    let face_entity = world.spawn();
    let face = UiRect {
        group: Some(source),
        fill_group: true,
        ..UiRect::default()
    };
    world.insert(face_entity, face).unwrap();
    world.insert(source, UiFocusable {}).unwrap();
    let draggable = UiDraggable {
        payload: "x".to_string(),
        threshold: 8.0,
        ghost: Some(ghost),
    };
    world.insert(source, draggable).unwrap();

    let held = |position, wheel| UiPointer {
        held: true,
        ..wheel_at(position, wheel)
    };
    rig.step(UiPointer {
        pressed: true,
        ..held([1050.0, 625.0], [0.0, 0.0])
    });
    rig.step(held(OVER_LIST, [0.0, 0.0]));
    assert!(rig.state().unwrap().drag_ghost.is_some(), "the ghost is up");
    let result = rig.step(held(OVER_LIST, [0.0, -1.0]));
    assert!(result.wheel_consumed);
    assert_eq!(
        rig.scroll(list.id),
        40.0,
        "the list under the ghost scrolls"
    );
    assert_eq!(
        rig.scroll(inner.id),
        0.0,
        "the ghost's own scroller does not"
    );
}

#[test]
fn a_hidden_or_despawned_list_takes_nothing() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    rig.engine
        .world_mut()
        .get_mut::<UiGroup>(list.id)
        .unwrap()
        .unwrap()
        .visible = false;
    assert!(!rig.wheel(OVER_LIST, [0.0, -1.0]).wheel_consumed);
    assert_eq!(rig.scroll(list.id), 0.0);

    rig.engine
        .world_mut()
        .get_mut::<UiGroup>(list.id)
        .unwrap()
        .unwrap()
        .visible = true;
    assert!(rig.wheel(OVER_LIST, [0.0, -1.0]).wheel_consumed);
    rig.engine.world_mut().despawn(list.id).unwrap();
    assert!(!rig.wheel(OVER_LIST, [0.0, -1.0]).wheel_consumed);
    for row in list.rows {
        let _ = rig.engine.world_mut().despawn(row);
    }
    assert!(!rig.wheel(OVER_LIST, [0.0, -1.0]).wheel_consumed);
}

#[test]
fn a_rotated_group_scrolls_over_its_drawn_box_only() {
    let mut rig = Rig::new();
    let list = rig.list(&Spec::default());
    rig.engine
        .world_mut()
        .get_mut::<UiGroup>(list.id)
        .unwrap()
        .unwrap()
        .rotation = 90.0;
    // About its centre (200, 150) the box spans x 150..250, y 50..250.
    assert!(!rig.wheel([110.0, 150.0], [0.0, -1.0]).wheel_consumed);
    assert_eq!(rig.scroll(list.id), 0.0);
    assert!(rig.wheel([200.0, 60.0], [0.0, -1.0]).wheel_consumed);
    assert_eq!(rig.scroll(list.id), 40.0);
}

const NO_CAMERA: &str = "format: 1\nseed: 3\nentities: []\n";

fn anchored_rig(scene: &str) -> (Rig, EntityId, [f32; 2]) {
    let mut engine = Engine::builder().build().expect("boots");
    engine.load_inline_scene(scene).expect("the scene loads");
    let cursor = engine.world_mut().spawn();
    engine
        .world_mut()
        .insert(cursor, UiFocus::default())
        .unwrap();
    let mut rig = Rig { engine, cursor };
    let target = rig.engine.world_mut().spawn();
    rig.engine
        .world_mut()
        .insert(target, ludion_engine::Transform::default())
        .unwrap();
    let list = rig.list(&Spec {
        offset: [0.0, 0.0],
        ..Spec::default()
    });
    rig.engine
        .world_mut()
        .insert(list.id, UiWorldAnchor::new(target))
        .unwrap();
    (
        rig,
        list.id,
        [VIEWPORT.0 as f32 / 2.0, VIEWPORT.1 as f32 / 2.0],
    )
}

#[test]
fn a_world_anchored_scroller_needs_a_sim_camera() {
    let (mut rig, list, _) = anchored_rig(SCENE);
    let mut found = None;
    for y in (0..1080).step_by(10) {
        for x in (0..1920).step_by(10) {
            if rig.wheel([x as f32, y as f32], [0.0, -1.0]).wheel_consumed {
                found = Some([x as f32, y as f32]);
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    let at = found.expect("the anchored scroller takes the wheel somewhere");
    assert_eq!(rig.scroll(list), 40.0);

    let (mut bare, list, _) = anchored_rig(NO_CAMERA);
    assert!(!bare.wheel(at, [0.0, -1.0]).wheel_consumed);
    assert_eq!(bare.scroll(list), 0.0);
}
