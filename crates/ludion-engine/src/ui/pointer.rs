//! Pointer routing (`Plan/ui-panels.md` P1–P6): [`ui_pointer_step`] finds the topmost UI element
//! under one cursor's mouse, moves that cursor's focus to its item, turns a press and release over
//! the same item into an activation, and records in [`UiPointerState`] whether UI took the pointer.

use std::collections::BTreeSet;

use ludion_components::ui::{UiFocusState, UiGroup, UiPointer, UiPointerState, UiWorldAnchor};
use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::time::SimTime;
use ludion_ecs::{Phase, World, is_presentation};

use super::focus::{Panel, UiActivation, collect_panels, focus_item};
use super::group::MAX_GROUP_DEPTH;
use super::hit::HitScene;
use crate::components::{UiList, UiRadial, UiRect, UiShape, UiText};
use crate::diagnostics::{is_latched, report};

/// What [`ui_pointer_step`] returns for one tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct UiPointerResult {
    /// UI took the pointer this tick: the game's world pick skips it.
    pub consumed: bool,
    /// The topmost element of the cursor's kind under the pointer.
    pub hovered: Option<EntityId>,
    /// The focus item `hovered` belongs to.
    pub item: Option<EntityId>,
    /// A release over the item the button went down on: that item, and for a `UiList` the line.
    pub activation: Option<UiActivation>,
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
    let before = world.get::<UiPointerState>(cursor).ok().flatten().copied();
    let prev = before.unwrap_or_default();
    let panels = collect_panels(world, now.rate(), presentation);

    let (hovered, line, skipped) =
        match HitScene::new(world, pointer.viewport, now, Some(presentation)) {
            Some(mut scene) => {
                let hovered = scene.pick(Some(presentation), pointer.position);
                let line = hovered.and_then(|h| scene.list_line(h, pointer.position));
                (hovered, line, scene.skips_anchored())
            }
            None => (None, None, false),
        };
    if skipped && world.entities().any(|id| world.has::<UiWorldAnchor>(id)) {
        report_camera(world);
    }
    let item = hovered.and_then(|h| item_of(world, h, &panels));
    let pressed_on = if pointer.pressed { hovered } else { prev.press };
    let press = pressed_on.filter(|_| pointer.held);
    let consumed =
        hovered.is_some() || press.is_some() || (pointer.released && pressed_on.is_some());

    let activation = if pointer.released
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

    // Owned reads are done; the writes follow.
    if let Some(item) = item
        && (prev.item != Some(item) || pointer.pressed)
    {
        focus_item(world, cursor, item, &panels);
    }
    if let (Some(list_id), Some(l)) = (hovered, line)
        && (line != prev.line || hovered != prev.hovered || pointer.pressed)
    {
        follow_line(world, cursor, list_id, l);
    }

    let state = UiPointerState {
        hovered,
        item,
        line,
        press,
        consumed,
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
        hovered,
        item,
        activation,
    }
}

/// The item `element` belongs to: itself, or the first group up its `group` chain that is an item
/// of a live panel (`Plan/ui-panels.md` P5).
fn item_of(world: &World, element: EntityId, panels: &[Panel]) -> Option<EntityId> {
    let is_item = |id: EntityId| panels.iter().any(|panel| panel.items.contains(&id));
    if is_item(element) {
        return Some(element);
    }
    let mut seen = BTreeSet::from([element]);
    let mut next = element_group(world, element);
    while let Some(at) = next {
        if !seen.insert(at) || seen.len() > MAX_GROUP_DEPTH + 1 {
            return None;
        }
        if is_item(at) {
            return Some(at);
        }
        next = world
            .get::<UiGroup>(at)
            .ok()
            .flatten()
            .and_then(|g| g.group);
    }
    None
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
