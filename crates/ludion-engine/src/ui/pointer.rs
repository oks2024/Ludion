//! Pointer routing (`Plan/ui-panels.md` P1–P6): [`ui_pointer_step`] finds the topmost UI element
//! under one cursor's mouse, moves that cursor's focus to its item, turns a press and release over
//! the same item into an activation or a drag of a [`UiDraggable`] into a drop, and records in
//! [`UiPointerState`] whether UI took the pointer.

use std::collections::BTreeSet;

use ludion_components::ui::{
    UiDraggable, UiDropTarget, UiFocusGroup, UiFocusState, UiFocusable, UiGroup, UiPointer,
    UiPointerState, UiWorldAnchor,
};
use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::time::SimTime;
use ludion_ecs::{Phase, World, is_presentation};

use super::focus::{Panel, UiActivation, collect_panels, focus_item};
use super::group::MAX_GROUP_DEPTH;
use super::hit::{BarGeometry, HitScene};
use super::pixel_scale;
use super::scroll::{WheelTarget, route_wheel, wheel_targets, write_scroll};
use super::scroll_bar::{BarPart, canvas_point, fraction_at, thumb_offset};
use super::value::clamp_values;
use crate::components::{Anchor, UiList, UiRadial, UiRect, UiShape, UiText};
use crate::diagnostics::{is_latched, report};

/// The reference canvas height `UiDraggable.threshold` and `UiGroup.offset` are measured in.
const CANVAS_HEIGHT: f32 = 1080.0;

/// What [`ui_pointer_step`] returns for one tick.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct UiPointerResult {
    /// UI took the pointer this tick: the game's world pick skips it.
    pub consumed: bool,
    /// A scroller took this tick's wheel, even at its end, or a non-zero wheel arrived while a scroll
    /// bar's thumb is grabbed: a camera zoom skips it. Separate from `consumed`.
    pub wheel_consumed: bool,
    /// The topmost element of the cursor's kind under the pointer.
    pub hovered: Option<EntityId>,
    /// The focus item `hovered` belongs to.
    pub item: Option<EntityId>,
    /// A release over the item the button went down on: that item, and for a `UiList` the line.
    /// Never set by the release that ends a drag.
    pub activation: Option<UiActivation>,
    /// The drag in progress: every held tick past the threshold, not the release tick.
    pub drag: Option<UiDrag>,
    /// The release that ended a drag.
    pub drop: Option<UiDrop>,
}

/// A press on a [`UiDraggable`] that has moved past its threshold.
#[derive(Clone, Debug, PartialEq)]
pub struct UiDrag {
    /// The draggable item.
    pub source: EntityId,
    /// Its `payload`.
    pub payload: String,
    /// Pointer position minus the press position, render pixels, for a game that draws its own
    /// copy keeping the grab point: add it to the source's drawn position. The engine's `ghost` is
    /// centred on the pointer instead.
    pub ghost_offset: [f32; 2],
}

/// The end of a drag. `target: None` with `over_ui: false` is a drop on the world, which the game
/// resolves from `position`.
#[derive(Clone, Debug, PartialEq)]
pub struct UiDrop {
    /// The draggable item.
    pub source: EntityId,
    /// Its `payload`.
    pub payload: String,
    /// The accepting [`UiDropTarget`] under the pointer.
    pub target: Option<EntityId>,
    /// The release landed on an element of the cursor's kind.
    pub over_ui: bool,
    /// The release position, render pixels.
    pub position: [f32; 2],
}

/// Routes `cursor`'s mouse for one tick. A game system calls it once per tick per cursor, before
/// its own world pick; nothing runs unless it does.
///
/// The hovered element is the topmost drawn element of the cursor's kind under
/// `pointer.position` ([`ui_pick`](super::ui_pick) over sim elements for a sim cursor, presentation
/// elements for a presentation cursor). Its item is the element itself or the first group up its
/// `group` chain that is an item of a live focus panel. With [`UiFocus`](crate::components::UiFocus)
/// on the cursor, focus moves to the item when the hovered item changes and on a press, never
/// writing scroll; a hovered enabled line of the focused `UiList` becomes its `selected`. A release
/// over the item the button went down on returns a [`UiActivation`] (a disabled list line returns
/// none). A press that started on UI keeps the pointer consumed until its release tick inclusive.
///
/// A press on an item carrying [`UiDraggable`] becomes a drag once the pointer has travelled
/// `threshold` canvas units from it: [`UiPointerResult::drag`] is set every held tick, and the
/// release returns a [`UiDrop`] instead of an activation, also when the travel and the release
/// arrive in one tick. Its target is the first [`UiDropTarget`] accepting the payload, from the
/// hovered element up its `group` chain. While dragging, focus stays on the source and no
/// `UiList.selected` follows the pointer. A `ghost` group is centred on the pointer and shown while
/// dragging, hidden after, and never hovered; one that is the source or an ancestor of it, or that
/// carries `UiFocusable` or `UiFocusGroup`, is not shown. A source that dies or loses `UiDraggable`
/// mid-press cancels: no drop, no activation.
///
/// The wheel (`UiPointer::wheel`, notches; positive moves content right and down) scrolls the
/// `UiLayout` groups under the pointer: a scroller is a group that clips, has `wheel_step > 0` and
/// overflows. Each axis goes to the innermost scroller that can still move that way, else the next
/// one out; a vertical wheel with no column scroller moves a row. The pointer finds its scroller
/// through the pick, or through a clipped box holding it when the pick lands in a gap or on a
/// backdrop behind the scroller; a panel drawn over the scroller blocks the wheel. Positions are
/// picked against the layout as last drawn: the scroll is written after the pick, so hover and
/// focus follow it on the next tick, and the step never writes scroll for focus. A scroller at its
/// end still takes the wheel ([`UiPointerResult::wheel_consumed`]). Call it once per tick per
/// cursor, or the wheel scrolls twice.
///
/// A press on a scroll bar's thumb, or on its track, which centres the thumb there, holds the
/// pointer until release: the pointer may leave the bar and the list follows its position along the
/// track, and nothing else is hovered into focus, selected, activated, dragged or dropped, and the
/// wheel scrolls nothing (a non-zero wheel still reports `wheel_consumed`). A bar that goes away
/// mid-press moves nothing, and the release still activates nothing.
///
/// Every `UiValue` of the cursor's kind is clamped into its range first; the mouse moves none.
///
/// The step writes [`UiPointerState`] on the cursor, only when it changes. A dead cursor returns the
/// default and writes nothing; a presentation cursor stepped from a sim system reports `L1627` once
/// and does the same. A sim cursor places world-anchored elements with a sim `Camera` only; without
/// one they are skipped, and `L1627` reports it once when such elements exist.
pub fn ui_pointer_step(
    world: &mut World,
    cursor: EntityId,
    pointer: UiPointer,
    now: SimTime,
) -> UiPointerResult {
    if !world.is_alive(cursor) {
        return UiPointerResult::default();
    }
    let presentation = is_presentation(cursor);
    if presentation && world.phase() == Phase::Sim {
        report_phase(world);
        return UiPointerResult::default();
    }
    clamp_values(world, presentation);
    let before = world.get::<UiPointerState>(cursor).ok().flatten().copied();
    let prev = before.unwrap_or_default();
    let panels = collect_panels(world, now.rate(), presentation);
    let scrolled = world
        .get::<UiFocusState>(cursor)
        .ok()
        .flatten()
        .is_some_and(|s| s.scrolled);
    if scrolled {
        // Read once: a game that stops calling `ui_focus_step` must not keep hover focus suppressed.
        if let Ok(Some(focus_state)) = world.get_mut::<UiFocusState>(cursor) {
            focus_state.scrolled = false;
        }
    }

    // A source without `drag_from` is a cancelled press, remembered until its release.
    let mut source = prev.drag_source.filter(|&s| world.is_alive(s));
    let mut dragged = source
        .filter(|_| prev.drag_from.is_some())
        .and_then(|s| draggable(world, s));
    let mut from = prev.drag_from.filter(|_| dragged.is_some());
    let mut was_dragging = prev.dragging;

    let wheel_live = pointer.wheel.iter().any(|&c| c.is_finite() && c != 0.0);
    // A thumb grab lasts from the press on a bar to its release; a press starts a new one.
    let grab_prev = prev
        .thumb_grab
        .filter(|g| g.is_finite() && !pointer.pressed && (pointer.held || pointer.released));
    let (top, line, skipped, mut wheel_targets, grab, drag_write) =
        match HitScene::new(world, pointer.viewport, now, Some(presentation)) {
            Some(mut scene) => {
                let top = match prev.drag_ghost {
                    Some(ghost) => {
                        scene.top_where(Some(presentation), pointer.position, |element| {
                            group_chain(world, element).all(|at| at != ghost)
                        })
                    }
                    None => scene.top_where(Some(presentation), pointer.position, |_| true),
                };
                let scroller = if pointer.pressed {
                    top.filter(|t| t.bar).map(|t| t.id)
                } else {
                    prev.press.filter(|_| grab_prev.is_some())
                };
                let geometry = scroller.and_then(|id| scene.bar_geometry(id).map(|g| (id, g)));
                let mut grab = grab_prev;
                if pointer.pressed {
                    grab = geometry.and_then(|(id, g)| {
                        let along = along_track(&g, pointer)?;
                        match scene.bar_part(id, pointer.position)? {
                            BarPart::Thumb => Some(along - g.boxes.thumb[g.range.axis]),
                            BarPart::Track => Some(g.boxes.thumb[2 + g.range.axis] * 0.5),
                        }
                    });
                }
                let drag_write = geometry.zip(grab).and_then(|((id, g), grab)| {
                    let scroll = thumb_scroll(&g, along_track(&g, pointer)?, grab)?;
                    Some((id, g.range, scroll))
                });
                let line = top
                    .filter(|t| !t.bar && grab.is_none())
                    .and_then(|t| scene.list_line(t.id, pointer.position));
                let targets = if wheel_live && grab.is_none() {
                    wheel_targets(
                        &mut scene,
                        world,
                        presentation,
                        pointer.position,
                        top,
                        prev.drag_ghost,
                    )
                } else {
                    Vec::new()
                };
                (top, line, scene.skips_anchored(), targets, grab, drag_write)
            }
            None => (None, None, false, Vec::new(), grab_prev, None),
        };
    let hovered = top.map(|t| t.id);
    let wheel_before: Vec<WheelTarget> = wheel_targets.clone();
    if skipped && world.entities().any(|id| world.has::<UiWorldAnchor>(id)) {
        report_camera(world);
    }
    // A press on a scroll bar focuses, drags and activates nothing: it is not an item, and nothing
    // is while a thumb is grabbed.
    let item = top
        .filter(|t| !t.bar && grab.is_none())
        .and_then(|t| item_of(world, t.id, &panels));
    let pressed_on = if pointer.pressed { hovered } else { prev.press };
    let press = pressed_on.filter(|_| pointer.held);
    let consumed =
        hovered.is_some() || press.is_some() || (pointer.released && pressed_on.is_some());

    if pointer.pressed {
        dragged = item
            .filter(|_| pointer.position.iter().all(|c| c.is_finite()))
            .and_then(|i| draggable(world, i));
        source = item.filter(|_| dragged.is_some());
        from = source.map(|_| pointer.position);
        was_dragging = false;
    } else if !pointer.held && !pointer.released {
        (source, from, dragged) = (None, None, None);
    }
    let cancelled = source.is_some() && from.is_none();
    let dragging = match (&dragged, from) {
        (Some(d), Some(from)) => {
            // A release can carry the whole travel; one in the press's own tick is a click.
            was_dragging
                || ((pointer.held || (pointer.released && !pointer.pressed))
                    && crossed(from, pointer.position, pointer.viewport, d.threshold))
        }
        _ => false,
    };
    let carried = source.zip(dragged.as_ref()).filter(|_| dragging);
    let drop = carried
        .filter(|_| pointer.released)
        .map(|(source, d)| UiDrop {
            source,
            payload: d.payload.clone(),
            target: accepting_target(world, hovered, &d.payload),
            over_ui: hovered.is_some(),
            position: pointer.position,
        });
    let carried = carried.filter(|_| pointer.held && !pointer.released);
    let drop_hover = carried.and_then(|(_, d)| accepting_target(world, hovered, &d.payload));
    let drag = carried.zip(from).map(|((source, d), from)| UiDrag {
        source,
        payload: d.payload.clone(),
        ghost_offset: [pointer.position[0] - from[0], pointer.position[1] - from[1]],
    });
    let drag_ghost = carried
        .and_then(|(_, d)| d.ghost)
        .zip(source)
        .filter(|&(g, source)| is_ghost(world, g, source, presentation))
        .map(|(g, _)| g);

    let activation = if pointer.released
        && drop.is_none()
        && !cancelled
        && let Some(item) = item
        && pressed_on.and_then(|p| item_of(world, p, &panels)) == Some(item)
    {
        match world.get::<UiList>(item).ok().flatten() {
            Some(list) => line
                .filter(|_| hovered == Some(item))
                .filter(|&l| line_enabled(list, l))
                .map(|l| UiActivation {
                    item,
                    index: Some(l),
                }),
            None => Some(UiActivation { item, index: None }),
        }
    } else {
        None
    };

    // Owned reads are done; the writes follow. A pad scroll moved content under a still pointer:
    // the pointer records what it sees but leaves focus alone, unless a press asks for it.
    let pad_scrolled = scrolled && !pointer.pressed;
    if dragging {
        // Focus may have followed the pointer off the source before the threshold.
        if !was_dragging && let Some(source) = source {
            focus_item(world, cursor, source, &panels);
        }
    } else if let Some(item) = item
        && ((prev.item != Some(item) && !pad_scrolled) || pointer.pressed)
    {
        focus_item(world, cursor, item, &panels);
    }
    if !dragging
        && let (Some(list_id), Some(l)) = (hovered, line)
        && ((line != prev.line || hovered != prev.hovered) && !pad_scrolled || pointer.pressed)
    {
        follow_line(world, cursor, list_id, l);
    }
    if let Some(old) = prev.drag_ghost
        && drag_ghost != Some(old)
    {
        hide_ghost(world, old);
    }
    if let Some(ghost) = drag_ghost {
        place_ghost(world, ghost, pointer);
    }

    let wheel_consumed = if grab.is_some() {
        wheel_live
    } else {
        route_wheel(&mut wheel_targets, pointer.wheel)
    };
    for (moved, was) in wheel_targets.iter().zip(&wheel_before) {
        write_scroll(world, moved.id, was.range, moved.range.scroll);
    }
    if let Some((id, range, scroll)) = drag_write {
        write_scroll(world, id, range, scroll);
    }

    let state = UiPointerState {
        hovered,
        item,
        line,
        press,
        consumed,
        drag_source: source.filter(|_| pointer.held),
        drag_from: from.filter(|_| pointer.held),
        dragging: dragging && pointer.held,
        drop_hover,
        drag_ghost,
        wheel_consumed,
        thumb_grab: grab.filter(|_| pointer.held && !pointer.released),
    };
    if before != Some(state) && !(before.is_none() && state == UiPointerState::default()) {
        match world.get_mut::<UiPointerState>(cursor) {
            Ok(Some(written)) => *written = state,
            _ => {
                let _ = world.insert(cursor, state);
            }
        }
    }
    UiPointerResult {
        consumed,
        wheel_consumed,
        hovered,
        item,
        activation,
        drag,
        drop,
    }
}

/// The pointer along `geometry`'s track in canvas units from the group box's top-left, if finite.
fn along_track(geometry: &BarGeometry, pointer: UiPointer) -> Option<f32> {
    let canvas = canvas_point(
        pointer.position,
        &geometry.xf,
        pixel_scale(pointer.viewport),
    );
    Some(canvas[geometry.range.axis]).filter(|c| c.is_finite())
}

/// The scroll that puts the thumb `grab` canvas units under the pointer at `along`, or `None` when
/// the thumb has no travel or already sits within 1e-3 of there. A grab longer than the thumb is held to it, so a
/// thumb that shrank stays under the pointer.
fn thumb_scroll(geometry: &BarGeometry, along: f32, grab: f32) -> Option<f32> {
    let (axis, boxes) = (geometry.range.axis, geometry.boxes);
    let (start, track, thumb) = (
        boxes.track[axis],
        boxes.track[2 + axis],
        boxes.thumb[2 + axis],
    );
    if track - thumb <= 0.0 {
        return None;
    }
    let fraction = fraction_at(track, thumb, along - start - grab.min(thumb));
    let max = geometry.range.max;
    if fraction <= 0.0 || fraction >= 1.0 {
        // At an end the thumb offset hides a long list's remaining scroll: compare the scroll itself.
        let end = if fraction <= 0.0 { 0.0 } else { max };
        return (geometry.range.scroll != end).then_some(end);
    }
    let target = thumb_offset(track, thumb, fraction);
    ((target - (boxes.thumb[axis] - start)).abs() > 1e-3).then_some(fraction * max)
}

/// `element`, then each group up its `group` chain, stopping at a cycle or [`MAX_GROUP_DEPTH`].
fn group_chain(world: &World, element: EntityId) -> impl Iterator<Item = EntityId> + '_ {
    let mut seen = BTreeSet::new();
    std::iter::successors(Some(element), move |&at| {
        if at == element {
            element_group(world, at)
        } else {
            world
                .get::<UiGroup>(at)
                .ok()
                .flatten()
                .and_then(|g| g.group)
        }
    })
    .take_while(move |&at| seen.insert(at) && seen.len() <= MAX_GROUP_DEPTH + 1)
}

/// The item `element` belongs to: itself, or the first group up its `group` chain that is an item
/// of a live panel (`Plan/ui-panels.md` P5).
fn item_of(world: &World, element: EntityId, panels: &[Panel]) -> Option<EntityId> {
    group_chain(world, element).find(|id| panels.iter().any(|panel| panel.items.contains(id)))
}

fn draggable(world: &World, id: EntityId) -> Option<UiDraggable> {
    world.get::<UiDraggable>(id).ok().flatten().cloned()
}

/// The first element from `hovered` up its `group` chain whose [`UiDropTarget`] accepts `payload`.
fn accepting_target(world: &World, hovered: Option<EntityId>, payload: &str) -> Option<EntityId> {
    group_chain(world, hovered?).find(|&id| {
        world
            .get::<UiDropTarget>(id)
            .ok()
            .flatten()
            .is_some_and(|target| target.accepts.iter().any(|a| a == payload))
    })
}

/// The pointer is at least `threshold` canvas units from `from`.
fn crossed(from: [f32; 2], to: [f32; 2], viewport: (u32, u32), threshold: f32) -> bool {
    if viewport.1 == 0 {
        return false;
    }
    let scale = CANVAS_HEIGHT / viewport.1 as f32;
    let (x, y) = ((to[0] - from[0]) * scale, (to[1] - from[1]) * scale);
    x * x + y * y >= threshold * threshold
}

/// A top-level `UiGroup` of the cursor's kind that moving and hiding cannot take `source` or a
/// focus item with.
fn is_ghost(world: &World, id: EntityId, source: EntityId, presentation: bool) -> bool {
    is_presentation(id) == presentation
        && !group_chain(world, source).any(|at| at == id)
        && !world.has::<UiFocusable>(id)
        && !world.has::<UiFocusGroup>(id)
        && world
            .get::<UiGroup>(id)
            .ok()
            .flatten()
            .is_some_and(|g| g.group.is_none())
}

/// Shows the ghost with its box centred on the pointer, writing only a change.
fn place_ghost(world: &mut World, ghost: EntityId, pointer: UiPointer) {
    if pointer.viewport.1 == 0 || !pointer.position.iter().all(|c| c.is_finite()) {
        return;
    }
    let Some(group) = world.get::<UiGroup>(ghost).ok().flatten() else {
        return;
    };
    let scale = CANVAS_HEIGHT / pointer.viewport.1 as f32;
    let offset = [
        pointer.position[0] * scale - group.size[0] / 2.0,
        pointer.position[1] * scale - group.size[1] / 2.0,
    ];
    if group.visible && group.anchor == Anchor::TopLeft && group.offset == offset {
        return;
    }
    if let Ok(Some(group)) = world.get_mut::<UiGroup>(ghost) {
        group.anchor = Anchor::TopLeft;
        group.offset = offset;
        group.visible = true;
    }
}

fn hide_ghost(world: &mut World, ghost: EntityId) {
    let shown = world
        .get::<UiGroup>(ghost)
        .ok()
        .flatten()
        .is_some_and(|g| g.visible);
    if shown && let Ok(Some(group)) = world.get_mut::<UiGroup>(ghost) {
        group.visible = false;
    }
}

/// The first `group` an element's UI components name; a canvas-`fill` rect names none.
pub(super) fn element_group(world: &World, id: EntityId) -> Option<EntityId> {
    let rect = world
        .get::<UiRect>(id)
        .ok()
        .flatten()
        .filter(|r| !r.fill || r.fill_group)
        .and_then(|r| r.group);
    rect.or_else(|| world.get::<UiText>(id).ok().flatten().and_then(|t| t.group))
        .or_else(|| world.get::<UiList>(id).ok().flatten().and_then(|l| l.group))
        .or_else(|| {
            world
                .get::<UiShape>(id)
                .ok()
                .flatten()
                .and_then(|s| s.group)
        })
        .or_else(|| {
            world
                .get::<UiRadial>(id)
                .ok()
                .flatten()
                .and_then(|r| r.group)
        })
        .or_else(|| {
            world
                .get::<UiGroup>(id)
                .ok()
                .flatten()
                .and_then(|g| g.group)
        })
}

fn line_enabled(list: &UiList, line: u32) -> bool {
    list.items
        .get(line as usize)
        .is_some_and(|item| item.enabled)
}

/// Sets the focused `UiList`'s `selected` to the hovered enabled `line`.
fn follow_line(world: &mut World, cursor: EntityId, list_id: EntityId, line: u32) {
    let focused = world
        .get::<UiFocusState>(cursor)
        .ok()
        .flatten()
        .and_then(|s| s.focused);
    if focused != Some(list_id) {
        return;
    }
    if let Ok(Some(list)) = world.get_mut::<UiList>(list_id)
        && line_enabled(list, line)
        && list.selected != line
    {
        list.selected = line;
    }
}

/// `L1627`, once per session.
fn report_phase(world: &mut World) {
    if is_latched(world, code::UI_POINTER_PHASE, "ui_pointer_step") {
        return;
    }
    report(
        world,
        code::UI_POINTER_PHASE,
        "ui_pointer_step",
        "`ui_pointer_step` ran for a presentation cursor from a sim system, where its elements are \
         invisible, so nothing was routed: call it from a presentation system, or make the menu sim \
         entities",
    );
}

/// `L1627` for a sim cursor that skipped world-anchored UI for want of a sim camera, once per session.
fn report_camera(world: &mut World) {
    const KEY: &str = "ui_pointer_step/camera";
    if is_latched(world, code::UI_POINTER_PHASE, KEY) {
        return;
    }
    report(
        world,
        code::UI_POINTER_PHASE,
        KEY,
        "`ui_pointer_step` ran a sim cursor in a world with world-anchored UI but no sim `Camera`, \
         so those elements were skipped: the presentation camera is invisible to the sim, and \
         hashed state never reads it. Put the camera on a sim entity, or route a presentation \
         cursor from a presentation system",
    );
}
