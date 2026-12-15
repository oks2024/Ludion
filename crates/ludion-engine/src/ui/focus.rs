//! UI focus across panels (`Plan/ui-panels.md` F1–F4): [`ui_focus_step`] moves one cursor's focus
//! over the [`UiFocusable`] items of every live [`UiFocusGroup`] panel, by slot geometry inside a
//! panel and by panel order across panels, with a held-direction repeat latch kept in
//! [`UiFocusState`]; along a focused `UiValue`'s axis the direction steps the value instead. The
//! scene check reports focus components that have no effect (`L1625`).

use std::collections::BTreeSet;

use ludion_components::ui::{
    UiFocus, UiFocusDir, UiFocusGroup, UiFocusNav, UiFocusState, UiFocusable, UiGroup, UiLayout,
    UiNav, UiPointerState,
};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::time::TickRate;
use ludion_ecs::{Phase, World, is_presentation};
use ludion_scene::Scene;

use super::group::{MAX_GROUP_DEPTH, reference};
use super::layout::ScrollRange;
use super::layout_draw::{LayoutMemo, layout_frame};
use super::tooltip::note_input;
use super::ui_list_window;
use super::value::{UiValueChange, clamp_values, editable, step_target, value_control, value_step};
use crate::components::{UiList, UiValue, UiValueStep};
use crate::diagnostics::{is_latched, report};
use crate::fonts::FontLibrary;

/// What [`ui_focus_step`] returns for one tick.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiFocusResult {
    /// `activate` fired over the focused item, unless it is a `UiValueStep` button.
    pub activation: Option<UiActivation>,
    /// The focused `UiValue` changed or its edit ended, or `activate` stepped a button's target.
    pub value: Option<UiValueChange>,
}

/// What [`ui_focus_step`] returns when `activate` fired over the focused item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiActivation {
    /// The focused item.
    pub item: EntityId,
    /// For a focused `UiList`, the activated item index; `None` for any other item.
    pub index: Option<u32>,
}

/// One live panel, read before any write.
pub(crate) struct Panel {
    pub(crate) id: EntityId,
    last: Option<EntityId>,
    /// The panel's items, in slot order.
    pub(crate) items: Vec<EntityId>,
    /// Each item's slot `[x, y, w, h]` with the scroll undone, relative to the group box.
    rects: Vec<[f32; 4]>,
    /// The scroll axis: 0 for `row`, 1 for `column` and `grid`.
    axis: usize,
    padding: f32,
    /// The inner length along the scroll axis.
    view: f32,
    /// The scroll applied this tick and its upper bound.
    scroll: f32,
    max_scroll: f32,
    /// The authored `UiLayout.scroll`.
    scroll_field: f32,
}

impl Panel {
    fn index_of(&self, item: EntityId) -> Option<usize> {
        self.items.iter().position(|&i| i == item)
    }

    /// Where focus lands on entering: `last` while it is still an item, else the first item.
    fn entry(&self) -> EntityId {
        self.last
            .filter(|last| self.items.contains(last))
            .unwrap_or(self.items[0])
    }
}

/// Moves `cursor`'s focus for one tick and returns what it did besides: an activation and a changed
/// value. A game system calls it once per tick per cursor; nothing runs unless it does.
///
/// `cursor` carries [`UiFocus`]; the step writes [`UiFocusState`] beside it, each panel's
/// [`UiFocusGroup::last`] when focus leaves that panel, the focused panel's `UiLayout.scroll` so the
/// focused slot shows whole, and a focused `UiList`'s `selected`. Each is written only when it
/// changes. A dead cursor or one without `UiFocus` returns the default and writes nothing.
///
/// A focused `UiValue` takes the directions along its axis (its `UiSlider.direction`, horizontal
/// without one; right and up increase): each repeat steps the value, by the big step while `coarse`
/// is held, and focus stays, also at an end or on a locked or disabled control. A hold changes only
/// the control it was pressed on, also when the game writes [`UiFocusState::focused`] mid-hold.
/// [`UiFocusResult::value`] reports each change with `committed: false`, then once with
/// `committed: true` when the direction is released or replaced or focus leaves; a control that is
/// despawned, hidden, disabled or no longer one is dropped unreported. A direction newly pressed in
/// the tick that commits steps at once: the result is the commit, with the value from before that
/// step, and the new edit is reported from the next call. Every `UiValue` of the cursor's kind is
/// first clamped into its range.
///
/// `activate` on a focused `UiValueStep` button makes one step of its target, committed at once,
/// and returns no activation; it does not repeat, and a target the mouse holds is not stepped. When
/// the call already reports another control's commit, the step happens now and the next call commits
/// it. It takes over an open edit of `ui_pointer_step` on the target.
///
/// A cursor only sees panels of its own kind: a sim cursor the sim panels, a presentation cursor the
/// presentation panels, and a panel's child of the other kind is not an item. Call it for a
/// presentation cursor from a presentation system; from a sim system its panels are invisible, so it
/// reports `L1626` once and returns the default.
///
/// Within one tick, a group edge moves first, then a fired direction, then `activate` on the final
/// focus. Panel geometry is the authored `UiGroup.size` (or the fitted size), with a `UiSpan` and a
/// grown `UiSlot` resolved on the 1920×1080 reference canvas rather than the render extent; tweens
/// are ignored, so the result never depends on the render extent or the clock.
pub fn ui_focus_step(
    world: &mut World,
    cursor: EntityId,
    nav: UiFocusNav,
    rate: TickRate,
) -> UiFocusResult {
    if !world.is_alive(cursor) {
        return UiFocusResult::default();
    }
    let presentation = is_presentation(cursor);
    if presentation && world.phase() == Phase::Sim {
        report_phase(world);
        return UiFocusResult::default();
    }
    let Some(focus) = world.get::<UiFocus>(cursor).ok().flatten().copied() else {
        return UiFocusResult::default();
    };
    clamp_values(world, presentation);
    let before = world.get::<UiFocusState>(cursor).ok().flatten().copied();
    let mut state = before.unwrap_or_default();
    state.scrolled = false;
    // Read once: a game that stops calling `ui_pointer_step` mid-drag blocks the keys for one call.
    let grabbed = state.grabbed.take();
    let mut panels = collect_panels(world, rate, presentation);

    let dir = resolve_dir(&nav, focus.deadzone);
    let fresh = dir != state.held;
    let mut edit = state
        .edited
        .zip(state.edited_value)
        .filter(|&(id, _)| editable(world, id));
    if edit.is_none() {
        (state.edited, state.edited_value) = (None, None);
    }
    let (held, held_ticks, fired) = latch(
        state.held,
        state.held_ticks,
        dir,
        seconds_to_ticks(focus.repeat_delay, rate),
        seconds_to_ticks(focus.repeat_interval, rate),
    );
    state.held = held;
    state.held_ticks = held_ticks;

    let start = state.focused;
    let mut at = state.focused.and_then(|item| locate(&panels, item));
    // With no focus to leave, the first landing records no panel's `last`.
    let mut leaving = at.is_some();
    if at.is_none() {
        at = panels
            .first()
            .map(|panel| (0, panel.index_of(panel.entry()).unwrap_or(0)));
    }
    let mut moved_panels: Vec<(usize, EntityId)> = Vec::new();
    // Moving to the panel already focused (a group edge with one live panel) changes nothing.
    let mut move_to = |at: &mut Option<(usize, usize)>, panels: &mut [Panel], to: usize| {
        if let Some((from, item)) = *at {
            if from == to {
                return;
            }
            if leaving {
                let old = panels[from].items[item];
                panels[from].last = Some(old);
                moved_panels.push((from, old));
            }
        }
        leaving = true;
        let entry = panels[to].entry();
        *at = Some((to, panels[to].index_of(entry).unwrap_or(0)));
    };

    let count = panels.len();
    if let Some((p, _)) = at {
        if nav.next_group && !nav.prev_group {
            move_to(&mut at, &mut panels, (p + 1) % count);
        } else if nav.prev_group && !nav.next_group {
            move_to(&mut at, &mut panels, (p + count - 1) % count);
        }
    }

    let here = at.map(|(p, i)| panels[p].items[i]);
    if fresh {
        state.held_on = here.filter(|&item| held.is_some() && value_control(world, item).is_some());
    } else if state.held_on != here {
        state.held_on = None;
    }
    if grabbed.is_some() && state.held_on == grabbed {
        state.held_on = None;
    }
    // `held` is none for an edit an `activate` left behind another commit.
    let ended = edit.is_some_and(|(id, _)| fresh || held.is_none() || here != Some(id));
    // The commit is read before this tick's step moves the value.
    let mut value = None;
    if ended {
        value = report_value(world, &mut state, edit.take(), true);
    }

    if fired && let (Some(dir), Some((p, i))) = (held, at) {
        let item = panels[p].items[i];
        let vertical = matches!(dir, UiFocusDir::Up | UiFocusDir::Down);
        let list = world.get::<UiList>(item).ok().flatten().cloned();
        if let Some(steps) = value_step(world, item, dir) {
            if state.held_on == Some(item)
                && let Some(old) = step_value(world, item, steps, nav.coarse)
                && edit.is_none()
            {
                (state.edited, state.edited_value) = (Some(item), Some(old));
                edit = Some((item, old));
            }
        } else if let Some(mut list) = list.filter(|_| vertical) {
            let original = list.clone();
            list.navigate(UiNav {
                prev: dir == UiFocusDir::Up,
                next: dir == UiFocusDir::Down,
                ..UiNav::default()
            });
            state.scrolled |= ui_list_window(&list) != ui_list_window(&original);
            write_list(world, item, list, &original);
        } else if let Some(next) = nearest(&panels[p].rects, i, dir) {
            at = Some((p, next));
        } else {
            let forward = matches!(dir, UiFocusDir::Right | UiFocusDir::Down);
            let target = if forward {
                (p + 1 < count).then_some(p + 1)
            } else {
                p.checked_sub(1)
            };
            if let Some(target) = target {
                move_to(&mut at, &mut panels, target);
            }
        }
    }

    state.focused = at.map(|(p, i)| panels[p].items[i]);
    if state.held_on != state.focused {
        state.held_on = None;
    }
    for (panel, old) in moved_panels {
        if let Ok(Some(group)) = world.get_mut::<UiFocusGroup>(panels[panel].id)
            && group.last != Some(old)
        {
            group.last = Some(old);
        }
    }
    if state.focused != start
        && let Some((p, i)) = at
    {
        let panel = &panels[p];
        let target = scroll_target(
            panel.rects[i],
            panel.axis,
            panel.padding,
            panel.view,
            panel.scroll,
            panel.max_scroll,
        );
        if target.to_bits() != panel.scroll_field.to_bits()
            && let Ok(Some(layout)) = world.get_mut::<UiLayout>(panel.id)
        {
            layout.scroll = target;
            state.scrolled |= target.to_bits() != panel.scroll.to_bits();
        }
    }

    // After a commit, an edit this tick's step opened is first reported on the next.
    if !ended {
        value = report_value(world, &mut state, edit, false);
    }

    let button = state
        .focused
        .filter(|&item| nav.activate && world.has::<UiValueStep>(item));
    if let Some(button) = button
        && let Some((id, step)) = step_target(world, button, presentation)
        && grabbed != Some(id)
        // One edit slot: another control's open edit must still get its commit.
        && state.edited.is_none_or(|open| open == id)
        && editable(world, id)
        && let Some(control) = value_control(world, id)
    {
        let (before_step, to) = (control.value, step.next(control, nav.coarse));
        if to != before_step
            && let Ok(Some(written)) = world.get_mut::<UiValue>(id)
        {
            written.value = to;
            let reported = take_pointer_edit(world, cursor, id);
            // As the wheel: this control's commit, unless the call already reports another's.
            if value.is_none_or(|r| r.item == id) {
                value = report_value(world, &mut state, Some((id, before_step)), true);
            } else {
                (state.edited, state.edited_value) =
                    (Some(id), Some(reported.unwrap_or(before_step)));
            }
        }
    }

    let activation = if nav.activate
        && button.is_none()
        && let Some(item) = state.focused
    {
        match world.get::<UiList>(item).ok().flatten().cloned() {
            Some(mut list) => {
                let original = list.clone();
                let index = list.navigate(UiNav {
                    activate: true,
                    ..UiNav::default()
                });
                write_list(world, item, list, &original);
                index.map(|index| UiActivation {
                    item,
                    index: Some(index),
                })
            }
            None => Some(UiActivation { item, index: None }),
        }
    } else {
        None
    };

    if before != Some(state) && !(before.is_none() && state == UiFocusState::default()) {
        match world.get_mut::<UiFocusState>(cursor) {
            Ok(Some(written)) => *written = state,
            _ => {
                let _ = world.insert(cursor, state);
            }
        }
    }
    // This call's edges, not the held direction: a stick held on would take the tooltip back from
    // the mouse every tick.
    let input = fired || nav.next_group || nav.prev_group || nav.activate;
    if input && state.focused.is_some() {
        note_input(world, cursor, |tooltip| tooltip.by_focus = true);
    }
    UiFocusResult { activation, value }
}

/// Closes the pointer's open edit of `id`, which `activate` takes over, and returns the value it
/// last reported.
fn take_pointer_edit(world: &mut World, cursor: EntityId, id: EntityId) -> Option<f64> {
    let pointer = world.get::<UiPointerState>(cursor).ok().flatten()?;
    if pointer.edited != Some(id) {
        return None;
    }
    let pointer = world.get_mut::<UiPointerState>(cursor).ok().flatten()?;
    pointer.edited = None;
    pointer.edited_value.take()
}

/// Steps an enabled control and returns the value it had, if it moved.
fn step_value(world: &mut World, item: EntityId, steps: i64, coarse: bool) -> Option<f64> {
    let control = value_control(world, item).filter(|control| control.enabled)?;
    let old = control.value;
    let new = if coarse {
        control.big_stepped(steps)
    } else {
        control.stepped(steps)
    };
    if new == old {
        return None;
    }
    world.get_mut::<UiValue>(item).ok().flatten()?.value = new;
    Some(old)
}

/// The tick's report on the open `edit`: its commit when it `ended`, else its value when that
/// differs from the one last reported, whoever wrote it.
fn report_value(
    world: &World,
    state: &mut UiFocusState,
    edit: Option<(EntityId, f64)>,
    ended: bool,
) -> Option<UiValueChange> {
    let (item, reported) = edit?;
    let value = value_control(world, item)?.value;
    if ended {
        (state.edited, state.edited_value) = (None, None);
    } else if value != reported {
        state.edited_value = Some(value);
    } else {
        return None;
    }
    Some(UiValueChange {
        item,
        value,
        committed: ended,
    })
}

fn write_list(world: &mut World, item: EntityId, list: UiList, original: &UiList) {
    if list != *original
        && let Ok(Some(written)) = world.get_mut::<UiList>(item)
    {
        *written = list;
    }
}

pub(crate) fn locate(panels: &[Panel], item: EntityId) -> Option<(usize, usize)> {
    panels
        .iter()
        .enumerate()
        .find_map(|(p, panel)| panel.index_of(item).map(|i| (p, i)))
}

/// Moves `cursor`'s focus to `item` for the pointer (`Plan/ui-panels.md` P5): a no-op without
/// [`UiFocus`] or when `item` is already focused. Keeps the repeat latch, records the panel focus
/// leaves in its [`UiFocusGroup::last`], and never writes scroll — the item is under the pointer.
pub(crate) fn focus_item(world: &mut World, cursor: EntityId, item: EntityId, panels: &[Panel]) {
    if world.get::<UiFocus>(cursor).ok().flatten().is_none() {
        return;
    }
    let before = world.get::<UiFocusState>(cursor).ok().flatten().copied();
    let mut state = before.unwrap_or_default();
    if state.focused == Some(item) {
        return;
    }
    let from = state
        .focused
        .and_then(|old| locate(panels, old).map(|(p, _)| (p, old)));
    let to = locate(panels, item).map(|(p, _)| p);
    if let Some((from, old)) = from
        && Some(from) != to
        && let Ok(Some(group)) = world.get_mut::<UiFocusGroup>(panels[from].id)
        && group.last != Some(old)
    {
        group.last = Some(old);
    }
    state.focused = Some(item);
    match world.get_mut::<UiFocusState>(cursor) {
        Ok(Some(written)) => *written = state,
        _ => {
            let _ = world.insert(cursor, state);
        }
    }
}

/// `L1626`, once per session.
fn report_phase(world: &mut World) {
    if is_latched(world, code::UI_FOCUS_PHASE, "ui_focus_step") {
        return;
    }
    report(
        world,
        code::UI_FOCUS_PHASE,
        "ui_focus_step",
        "`ui_focus_step` ran for a presentation cursor from a sim system, where its panels are \
         invisible, so focus did not move: call it from a presentation system, or make the menu sim \
         entities",
    );
}

/// Every live panel with at least one item, in `(order, id)` order: the presentation panels for a
/// presentation cursor, else the sim panels.
pub(crate) fn collect_panels(world: &World, rate: TickRate, presentation: bool) -> Vec<Panel> {
    let entities: Vec<EntityId> = if presentation {
        world.presentation_entities().collect()
    } else {
        world.entities().collect()
    };
    let mut ids: Vec<(i32, EntityId)> = entities
        .into_iter()
        .filter_map(|id| {
            let group = world.get::<UiFocusGroup>(id).ok().flatten()?;
            Some((group.order, id))
        })
        .collect();
    if ids.is_empty() {
        return Vec::new();
    }
    ids.sort_unstable();
    let fonts = world.resource::<FontLibrary>();
    let locale = fonts
        .filter(|library| library.has_locale_overrides())
        .map(|_| crate::localization::active_locale(world));
    let frame = layout_frame(world, rate, fonts, locale.as_deref());
    let mut memo = LayoutMemo::new(world);
    let mut panels = Vec::new();
    for (_, id) in ids {
        let (Some(_), Some(layout), Some(focus_group)) = (
            world.get::<UiGroup>(id).ok().flatten(),
            world.get::<UiLayout>(id).ok().flatten(),
            world.get::<UiFocusGroup>(id).ok().flatten(),
        ) else {
            continue;
        };
        if !shown(world, id) {
            continue;
        }
        let children = memo.child_sizes(&frame, id);
        let result = memo.reference_layout(&frame, id, layout, &children);
        let range = ScrollRange::of(layout, &result);
        let axis = range.axis;
        let mut items = Vec::new();
        let mut rects = Vec::new();
        for (&(child, ..), &slot) in children.iter().zip(&result.slots) {
            if is_presentation(child) == presentation
                && world.get::<UiFocusable>(child).ok().flatten().is_some()
            {
                let mut rect = slot;
                rect[axis] += range.scroll;
                items.push(child);
                rects.push(rect);
            }
        }
        if items.is_empty() {
            continue;
        }
        let padding = if layout.padding.is_finite() && layout.padding > 0.0 {
            layout.padding
        } else {
            0.0
        };
        panels.push(Panel {
            id,
            last: focus_group.last,
            items,
            rects,
            axis,
            padding,
            view: range.view,
            scroll: range.scroll,
            max_scroll: range.max,
            scroll_field: layout.scroll,
        });
    }
    panels
}

/// Whether the group and every ancestor group are `visible`; a chain that loops or runs past
/// [`MAX_GROUP_DEPTH`] is not shown.
pub(super) fn shown(world: &World, id: EntityId) -> bool {
    let mut seen = BTreeSet::new();
    let mut current = Some(id);
    while let Some(at) = current {
        let Some(group) = world.get::<UiGroup>(at).ok().flatten() else {
            return true;
        };
        if !group.visible || !seen.insert(at) || seen.len() > MAX_GROUP_DEPTH + 1 {
            return false;
        }
        current = group.group;
    }
    true
}

/// The direction this tick: the held levels (up, down, left, right; opposite pairs cancel), else
/// the stick past `deadzone` along its dominant axis (ties vertical, `+y` up).
fn resolve_dir(nav: &UiFocusNav, deadzone: f32) -> Option<UiFocusDir> {
    if nav.up != nav.down {
        return Some(if nav.up {
            UiFocusDir::Up
        } else {
            UiFocusDir::Down
        });
    }
    if nav.left != nav.right {
        return Some(if nav.left {
            UiFocusDir::Left
        } else {
            UiFocusDir::Right
        });
    }
    let [x, y] = nav.stick;
    if !(x.is_finite() && y.is_finite()) || ludion_core::math::hypot(x, y) <= deadzone {
        return None;
    }
    Some(if y.abs() >= x.abs() {
        if y > 0.0 {
            UiFocusDir::Up
        } else {
            UiFocusDir::Down
        }
    } else if x > 0.0 {
        UiFocusDir::Right
    } else {
        UiFocusDir::Left
    })
}

/// The repeat latch: `(held, held_ticks, fired)` after this tick. A new direction fires at once; a
/// held one fires again at `delay` ticks and every `interval` ticks after.
fn latch(
    held: Option<UiFocusDir>,
    held_ticks: u32,
    dir: Option<UiFocusDir>,
    delay: u32,
    interval: u32,
) -> (Option<UiFocusDir>, u32, bool) {
    match dir {
        None => (None, 0, false),
        Some(dir) if held != Some(dir) => (Some(dir), 0, true),
        Some(dir) => {
            let ticks = held_ticks.saturating_add(1);
            (Some(dir), ticks, repeats(ticks, delay, interval))
        }
    }
}

/// Whether a hold `ticks` old fires again: at `delay` ticks and every `interval` ticks after.
pub(crate) fn repeats(ticks: u32, delay: u32, interval: u32) -> bool {
    ticks >= delay && (ticks - delay).is_multiple_of(interval.max(1))
}

/// Seconds to ticks: round half up, minimum one — as input actions convert their timings.
pub(crate) fn seconds_to_ticks(seconds: f32, rate: TickRate) -> u32 {
    let ticks = ((f64::from(seconds) * f64::from(rate.hz())) + 0.5).floor();
    (ticks as u32).max(1)
}

/// The slot strictly in `dir` from slot `from` whose centre minimises `along + 2 × across`; ties
/// go to the earlier slot.
fn nearest(rects: &[[f32; 4]], from: usize, dir: UiFocusDir) -> Option<usize> {
    let centre = |r: [f32; 4]| [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5];
    let origin = centre(rects[from]);
    let mut best: Option<(f32, usize)> = None;
    for (i, &rect) in rects.iter().enumerate() {
        if i == from {
            continue;
        }
        let c = centre(rect);
        let (dx, dy) = (c[0] - origin[0], c[1] - origin[1]);
        let (along, across) = match dir {
            UiFocusDir::Right => (dx, dy),
            UiFocusDir::Left => (-dx, dy),
            UiFocusDir::Down => (dy, dx),
            UiFocusDir::Up => (-dy, dx),
        };
        if along <= 0.0 || along.is_nan() {
            continue;
        }
        let score = along + 2.0 * across.abs();
        if best.is_none_or(|(most, _)| score < most) {
            best = Some((score, i));
        }
    }
    best.map(|(_, i)| i)
}

/// The smallest scroll from `scroll` that shows `rect` (unscrolled) whole along `axis`, or its
/// start when it is longer than the view, clamped to `[0, max_scroll]`.
fn scroll_target(
    rect: [f32; 4],
    axis: usize,
    padding: f32,
    view: f32,
    scroll: f32,
    max_scroll: f32,
) -> f32 {
    let start = rect[axis] - padding;
    let len = rect[axis + 2];
    let target = if start < scroll || len > view {
        start
    } else if start + len > scroll + view {
        start + len - view
    } else {
        scroll
    };
    target.max(0.0).min(max_scroll)
}

/// `L1625` for a `UiFocusGroup` on an entity without both `UiGroup` and `UiLayout`, and for a
/// `UiFocusable` whose entity names no `UiFocusGroup` entity in a `UiRect` (not `fill`/`fill_group`),
/// `UiText`, `UiList` or `UiGroup` `group`. `L1629` for a `UiDraggable` without `UiFocusable`, and
/// for a `ghost` that is not a top-level `UiGroup`, is the source or an ancestor of it, or carries
/// `UiFocusable`, `UiFocusGroup` or `UiSpan`. `L1638` for a `UiTooltip.panel` the engine would refuse.
pub(crate) fn scene_ui_focus_diagnostics(scene: &Scene) -> Vec<Diagnostic> {
    let has = |index: usize, component: &str| {
        scene
            .entities
            .get(index)
            .is_some_and(|entity| entity.components.iter().any(|(n, _)| n == component))
    };
    let mut out = Vec::new();
    for (i, entity) in scene.entities.iter().enumerate() {
        if has(i, "UiFocusGroup") && !(has(i, "UiGroup") && has(i, "UiLayout")) {
            out.push(
                Diagnostic::new(
                    code::UI_FOCUS_IGNORED,
                    "this `UiFocusGroup` has no effect: its entity needs both `UiGroup` and \
                     `UiLayout`"
                        .to_string(),
                )
                .with_path(format!("/entities/{i}/components/UiFocusGroup"))
                .with_help(
                    "add the missing `UiGroup` or `UiLayout`, or remove `UiFocusGroup`; \
                     `ludion explain L1625`",
                ),
            );
        }
        if has(i, "UiFocusable") {
            let in_panel = entity.components.iter().any(|(name, value)| {
                let element = matches!(name.as_str(), "UiRect" | "UiText" | "UiList" | "UiGroup");
                let filled = name == "UiRect"
                    && ["fill", "fill_group"]
                        .iter()
                        .any(|f| value.get(f).and_then(serde_json::Value::as_bool) == Some(true));
                element
                    && !filled
                    && reference(value).is_some_and(|group| has(group, "UiFocusGroup"))
            });
            if !in_panel {
                out.push(
                    Diagnostic::new(
                        code::UI_FOCUS_IGNORED,
                        "this `UiFocusable` has no effect: it is not a laid-out child of a \
                         `UiFocusGroup` panel"
                            .to_string(),
                    )
                    .with_path(format!("/entities/{i}/components/UiFocusable"))
                    .with_help(
                        "point the element's `group` at an entity carrying `UiFocusGroup`, or \
                         remove `UiFocusable`; `ludion explain L1625`",
                    ),
                );
            }
        }
        if let Some((_, draggable)) = entity.components.iter().find(|(n, _)| n == "UiDraggable") {
            if !has(i, "UiFocusable") {
                out.push(
                    Diagnostic::new(
                        code::UI_DRAG_IGNORED,
                        "this `UiDraggable` has no effect: its entity needs `UiFocusable`"
                            .to_string(),
                    )
                    .with_path(format!("/entities/{i}/components/UiDraggable"))
                    .with_help(
                        "add `UiFocusable`, or remove `UiDraggable`; `ludion explain L1629`",
                    ),
                );
            }
            let refused = ghost_reference(draggable).and_then(|ghost| {
                scene_floating_refusal(scene, ghost, i)
                    .or_else(|| has(ghost, "UiSpan").then_some("it carries a `UiSpan`"))
            });
            if let Some(why) = refused {
                out.push(
                    Diagnostic::new(
                        code::UI_DRAG_IGNORED,
                        format!("this `UiDraggable` ghost is never shown: {why}"),
                    )
                    .with_path(format!("/entities/{i}/components/UiDraggable/ghost"))
                    .with_help(
                        "point `ghost` at a top-level `UiGroup` of its own, or remove it; \
                         `ludion explain L1629`",
                    ),
                );
            }
        }
        if let Some((_, tooltip)) = entity.components.iter().find(|(n, _)| n == "UiTooltip")
            && let Some(panel) = entity_index(tooltip, "panel")
            && let Some(why) = scene_panel_refusal(scene, panel, i)
        {
            out.push(
                Diagnostic::new(
                    code::UI_TOOLTIP_PANEL_REFUSED,
                    format!("this `UiTooltip` panel is never shown: {why}"),
                )
                .with_path(format!("/entities/{i}/components/UiTooltip/panel"))
                .with_help(
                    "point `panel` at a top-level `UiGroup` of its own, authored `visible: false`; \
                     `ludion explain L1638`",
                ),
            );
        }
    }
    out
}

/// The static twin of the pointer step's `floating_refusal`, without its kind test.
fn scene_floating_refusal(scene: &Scene, id: usize, source: usize) -> Option<&'static str> {
    let components = &scene.entities.get(id)?.components;
    let has = |component: &str| components.iter().any(|(n, _)| n == component);
    let Some((_, group)) = components.iter().find(|(n, _)| n == "UiGroup") else {
        return Some("it has no `UiGroup`");
    };
    if group.get("group").is_some_and(|g| !g.is_null()) {
        Some("its `UiGroup` has a `group`")
    } else if scene_chain(scene, source).any(|at| at == id) {
        Some("it is the element or one of its `group` ancestors")
    } else if has("UiFocusable") || has("UiFocusGroup") {
        Some("it carries `UiFocusable` or `UiFocusGroup`")
    } else {
        None
    }
}

/// Why the engine refuses `panel` as the tooltip of `source`. A sim element naming a presentation
/// panel is already `L1036`, so it is not repeated.
fn scene_panel_refusal(scene: &Scene, panel: usize, source: usize) -> Option<&'static str> {
    let entity = scene.entities.get(panel)?;
    match (
        scene.entities.get(source)?.presentation,
        entity.presentation,
    ) {
        (false, true) => return None,
        (true, false) => return Some("it is not of the element's kind, sim or presentation"),
        _ => {}
    }
    scene_floating_refusal(scene, panel, source).or_else(|| {
        let component = |name: &str| entity.components.iter().find(|(n, _)| n == name);
        if component("UiWorldAnchor").is_some() {
            return Some("it carries `UiWorldAnchor`");
        }
        // An absent `visible` is true.
        component("UiGroup")
            .is_some_and(|(_, group)| {
                group.get("visible").and_then(serde_json::Value::as_bool) != Some(false)
            })
            .then_some("it is `visible: true`")
    })
}

/// Entity `index`, then each group up its `group` chain: the static twin of the pointer step's walk.
fn scene_chain(scene: &Scene, index: usize) -> impl Iterator<Item = usize> + '_ {
    let group_in = move |at: usize, component: &str| {
        let components = &scene.entities.get(at)?.components;
        let (_, value) = components.iter().find(|(n, _)| n == component)?;
        let flag = |f: &str| value.get(f).and_then(serde_json::Value::as_bool) == Some(true);
        // A canvas-`fill` rect names no group.
        if component == "UiRect" && flag("fill") && !flag("fill_group") {
            return None;
        }
        reference(value)
    };
    std::iter::successors(Some(index), move |&at| {
        if at == index {
            [
                "UiRect", "UiText", "UiList", "UiShape", "UiRadial", "UiGroup",
            ]
            .iter()
            .find_map(|component| group_in(at, component))
        } else {
            group_in(at, "UiGroup")
        }
    })
    .take(MAX_GROUP_DEPTH + 1)
}

/// The scene index a `UiDraggable`'s `ghost` field names, if it has one.
fn ghost_reference(draggable: &serde_json::Value) -> Option<usize> {
    entity_index(draggable, "ghost")
}

/// The scene index the entity reference `field` of a component names, if it has one.
fn entity_index(component: &serde_json::Value, field: &str) -> Option<usize> {
    let index = component.get(field)?.get("index")?.as_u64()?;
    usize::try_from(index).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RIGHT: Option<UiFocusDir> = Some(UiFocusDir::Right);

    #[test]
    fn levels_win_over_the_stick_and_opposites_cancel() {
        let nav = |f: fn(&mut UiFocusNav)| {
            let mut nav = UiFocusNav::default();
            f(&mut nav);
            resolve_dir(&nav, 0.5)
        };
        assert_eq!(
            nav(|n| {
                n.up = true;
                n.left = true;
            }),
            Some(UiFocusDir::Up)
        );
        assert_eq!(
            nav(|n| {
                n.up = true;
                n.down = true;
                n.right = true;
            }),
            RIGHT
        );
        assert_eq!(
            nav(|n| {
                n.left = true;
                n.right = true;
            }),
            None
        );
        assert_eq!(
            nav(|n| {
                n.down = true;
                n.stick = [1.0, 0.0];
            }),
            Some(UiFocusDir::Down)
        );
    }

    #[test]
    fn the_stick_reads_past_the_deadzone_on_its_dominant_axis() {
        let stick = |stick: [f32; 2]| {
            resolve_dir(
                &UiFocusNav {
                    stick,
                    ..UiFocusNav::default()
                },
                0.5,
            )
        };
        assert_eq!(stick([0.8, 0.1]), RIGHT);
        assert_eq!(stick([-0.8, 0.1]), Some(UiFocusDir::Left));
        assert_eq!(stick([0.1, 0.8]), Some(UiFocusDir::Up));
        assert_eq!(stick([0.6, -0.6]), Some(UiFocusDir::Down), "ties vertical");
        assert_eq!(stick([0.3, 0.0]), None);
        assert_eq!(stick([0.5, 0.0]), None, "the deadzone itself is inside");
        assert_eq!(stick([f32::NAN, 1.0]), None);
    }

    #[test]
    fn the_latch_fires_at_once_then_after_the_delay_every_interval() {
        let (mut held, mut ticks) = (None, 0);
        let mut fired = Vec::new();
        for tick in 0..40 {
            let (h, t, fire) = latch(held, ticks, RIGHT, 24, 6);
            (held, ticks) = (h, t);
            if fire {
                fired.push(tick);
            }
        }
        assert_eq!(fired, [0, 24, 30, 36]);
        assert_eq!(latch(held, ticks, None, 24, 6), (None, 0, false));
        assert_eq!(
            latch(held, ticks, Some(UiFocusDir::Up), 24, 6),
            (Some(UiFocusDir::Up), 0, true),
            "a new direction resets and fires"
        );
    }

    #[test]
    fn seconds_round_half_up_with_a_minimum_of_one() {
        let rate = TickRate::DEFAULT;
        assert_eq!(seconds_to_ticks(0.4, rate), 24);
        assert_eq!(seconds_to_ticks(0.1, rate), 6);
        assert_eq!(seconds_to_ticks(0.0, rate), 1);
    }

    #[test]
    fn nearest_scores_along_plus_twice_across_and_ties_go_first() {
        // A 3 × 2 grid of 10 × 10 cells.
        let rects: Vec<[f32; 4]> = (0..6)
            .map(|i| [(i % 3) as f32 * 10.0, (i / 3) as f32 * 10.0, 10.0, 10.0])
            .collect();
        assert_eq!(nearest(&rects, 0, UiFocusDir::Right), Some(1));
        assert_eq!(nearest(&rects, 0, UiFocusDir::Down), Some(3));
        assert_eq!(nearest(&rects, 0, UiFocusDir::Left), None);
        assert_eq!(nearest(&rects, 4, UiFocusDir::Up), Some(1));
        // Two candidates at equal score: the earlier slot wins.
        let tie = [
            [10.0, 10.0, 10.0, 10.0],
            [20.0, 0.0, 10.0, 10.0],
            [20.0, 20.0, 10.0, 10.0],
        ];
        assert_eq!(nearest(&tie, 0, UiFocusDir::Right), Some(1));
    }

    #[test]
    fn scroll_shows_the_slot_whole_with_the_least_motion() {
        // Column axis 1, padding 10, view 100, max 300; slots 40 tall.
        let at = |y: f32, scroll: f32| {
            scroll_target([10.0, y, 50.0, 40.0], 1, 10.0, 100.0, scroll, 300.0)
        };
        assert_eq!(at(50.0, 0.0), 0.0, "already shown");
        assert_eq!(at(130.0, 0.0), 60.0, "below: its end meets the view's end");
        assert_eq!(
            at(30.0, 100.0),
            20.0,
            "above: its start meets the view's start"
        );
        assert_eq!(at(500.0, 0.0), 300.0, "clamped to max_scroll");
        let long = scroll_target([10.0, 210.0, 50.0, 140.0], 1, 10.0, 100.0, 0.0, 300.0);
        assert_eq!(long, 200.0, "longer than the view: its start");
    }

    fn scene(yaml: &str) -> Scene {
        ludion_scene::check(yaml, &crate::builtin_registry()).unwrap_or_else(|d| panic!("{d:?}"))
    }

    #[test]
    fn scene_check_reports_ignored_focus_components() {
        let bad = scene(
            "format: 1
entities:
  - components:
      UiGroup: {}
      UiFocusGroup: {}
  - components:
      UiRect:
        group:
          index: 4
          generation: 0
      UiFocusable: {}
  - components:
      UiGroup: {}
      UiLayout: {}
      UiFocusGroup: {}
  - components:
      UiRect:
        group:
          index: 2
          generation: 0
        fill_group: true
      UiFocusable: {}
  - components:
      UiGroup: {}
",
        );
        let diagnostics = scene_ui_focus_diagnostics(&bad);
        let found: Vec<(&str, Option<&str>)> = diagnostics
            .iter()
            .map(|d| (d.code.as_str(), d.path.as_deref()))
            .collect();
        assert_eq!(
            found,
            [
                ("L1625", Some("/entities/0/components/UiFocusGroup")),
                ("L1625", Some("/entities/1/components/UiFocusable")),
                ("L1625", Some("/entities/3/components/UiFocusable")),
            ]
        );
        let clean = scene(
            "format: 1
entities:
  - components:
      UiGroup: {}
      UiLayout: {}
      UiFocusGroup: {}
  - components:
      UiText:
        text: PLAY
        group:
          index: 0
          generation: 0
      UiFocusable: {}
",
        );
        assert!(scene_ui_focus_diagnostics(&clean).is_empty());
    }

    #[test]
    fn scene_check_reports_ignored_drag_components() {
        let found = scene_ui_focus_diagnostics(&scene(
            "format: 1
entities:
  - components:
      UiGroup: {}
      UiLayout: {}
      UiFocusGroup: {}
  - components:
      UiDraggable:
        payload: shoot
  - components:
      UiText:
        text: SHOOT
        group:
          index: 0
          generation: 0
      UiFocusable: {}
      UiDraggable:
        payload: shoot
        ghost:
          index: 1
          generation: 0
  - components:
      UiGroup:
        group:
          index: 0
          generation: 0
  - components:
      UiText:
        text: WAIT
        group:
          index: 0
          generation: 0
      UiFocusable: {}
      UiDraggable:
        payload: wait
        ghost:
          index: 3
          generation: 0
  - components:
      UiGroup: {}
  - components:
      UiText:
        text: MOVE
        group:
          index: 0
          generation: 0
      UiFocusable: {}
      UiDraggable:
        payload: move
        ghost:
          index: 5
          generation: 0
",
        ));
        let found: Vec<(&str, Option<&str>)> = found
            .iter()
            .map(|d| (d.code.as_str(), d.path.as_deref()))
            .collect();
        assert_eq!(
            found,
            [
                ("L1629", Some("/entities/1/components/UiDraggable")),
                ("L1629", Some("/entities/2/components/UiDraggable/ghost")),
                ("L1629", Some("/entities/4/components/UiDraggable/ghost")),
            ]
        );
    }

    #[test]
    fn scene_check_refuses_a_ghost_holding_the_source_or_focus() {
        // 0 a plain root, 1 the panel in it; items 2–4 name as ghost the root, the panel and the
        // focusable 5; item 6 names the clean group 7 and item 8 the spanned group 9. A self ghost
        // never loads (`L1017`).
        let at = |field: &str, index: usize| {
            format!("        {field}:\n          index: {index}\n          generation: 0\n")
        };
        let draggable = |ghost: usize| {
            format!(
                "      UiFocusable: {{}}\n      UiDraggable:\n        payload: shoot\n{}",
                at("ghost", ghost)
            )
        };
        let item = |ghost: usize| {
            format!(
                "  - components:\n      UiGroup:\n{}{}",
                at("group", 1),
                draggable(ghost)
            )
        };
        let group = "  - components:\n      UiGroup: {}\n";
        let text = [
            "format: 1\nentities:\n".to_string(),
            group.to_string(),
            format!(
                "  - components:\n      UiGroup:\n{}      UiLayout: {{}}\n      UiFocusGroup: {{}}\n",
                at("group", 0)
            ),
            item(0),
            item(1),
            item(5),
            format!("{group}      UiFocusable: {{}}\n"),
            item(7),
            group.to_string(),
            item(9),
            format!("{group}      UiSpan: {{}}\n"),
        ]
        .concat();
        let found: Vec<String> = scene_ui_focus_diagnostics(&scene(&text))
            .iter()
            .filter(|d| d.code == code::UI_DRAG_IGNORED)
            .filter_map(|d| d.path.clone())
            .collect();
        let ghost = |i: usize| format!("/entities/{i}/components/UiDraggable/ghost");
        assert_eq!(found, [ghost(2), ghost(3), ghost(4), ghost(8)]);
    }
}
