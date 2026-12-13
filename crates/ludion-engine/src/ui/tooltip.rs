//! Tooltips: [`ui_tooltip_step`] decides, once per tick and cursor, which element's
//! [`UiTooltip`] is up, and keeps that in the cursor's hashed [`UiTooltipState`]. The pointer and
//! focus steps tell it what the player did ([`note_input`]).

use std::collections::BTreeMap;

use ludion_components::ui::{UiFocusState, UiGroup, UiPointerState, UiWorldAnchor};
use ludion_components::{UiShape, UiTooltip, UiTooltipInterrupt, UiTooltipState, UiTooltipView};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate, TickSerial};
use ludion_ecs::{Component, Phase, World, is_presentation};

use super::focus::seconds_to_ticks;
use super::pointer::{floating_refusal, group_chain};
use crate::components::{UiList, UiRadial, UiRect, UiText};
use crate::diagnostics::{is_latched, offender_key, report, report_full};
use crate::localization::resolve_tooltip;

/// What [`ui_tooltip_step`] returns for one tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiTooltipResult {
    /// The element whose tooltip is up.
    pub source: Option<EntityId>,
    /// `source` differs from before this call.
    pub changed: bool,
}

/// The tick each cursor was last stepped on. Never hashed or snapshotted: only drawing reads it, so
/// a tooltip whose cursor is no longer stepped leaves the screen.
#[derive(Default)]
pub(crate) struct TooltipSteps(BTreeMap<EntityId, TickSerial>);

/// Where each cursor's pointer last was, as a fraction of its viewport. Never hashed or
/// snapshotted: drawing alone moves a tooltip out from under the pointer. A resource of its own,
/// since the presence of [`TooltipSteps`] has a meaning.
#[derive(Default)]
pub(crate) struct TooltipPointers(BTreeMap<EntityId, [f32; 2]>);

impl TooltipPointers {
    pub(crate) fn get(&self, cursor: EntityId) -> Option<[f32; 2]> {
        self.0.get(&cursor).copied()
    }
}

/// Records where `cursor`'s pointer is on a viewport of that size: nothing without a
/// [`UiTooltipView`].
pub(super) fn note_pointer(
    world: &mut World,
    cursor: EntityId,
    position: [f32; 2],
    viewport: (u32, u32),
) {
    let at = [
        position[0] / viewport.0 as f32,
        position[1] / viewport.1 as f32,
    ];
    if !world.has::<UiTooltipView>(cursor) || !at.iter().all(|v| v.is_finite()) {
        return;
    }
    let mut pointers = world
        .remove_resource::<TooltipPointers>()
        .unwrap_or_default();
    pointers.0.retain(|&id, _| world.is_alive(id));
    pointers.0.insert(cursor, at);
    world.insert_resource(pointers);
}

/// Decides which [`UiTooltip`] of `cursor` is up this tick. A game system calls it once per tick
/// per cursor, after [`ui_pointer_step`](super::ui_pointer_step),
/// [`ui_focus_step`](super::ui_focus_step) and the systems that write tooltip text.
///
/// It needs a [`UiTooltipView`] on the cursor: without one it returns the default, and resets a
/// leftover state.
///
/// A tooltip is a `text` or a `panel`: a top-level `UiGroup` the game owns and authors
/// `visible: false`, which drawing shows beside the element without writing it. The game fills it
/// when this reports `changed`. A refused panel (`L1638`) shows nothing. A panel belongs to the
/// cursor whose tooltip came up on it last, within one tick the one stepped last: the others report
/// none at their next step and stay without it until their own tooltip comes up again, since the
/// panel holds the taker's content. Two players who read cards at the same time need a panel each.
///
/// The element looked at is the focused one when the last input was the keys or pad
/// ([`UiTooltipState::by_focus`]), else the hovered one. It must be drawn: itself and every group
/// above it visible. The tooltip is the first one of the cursor's kind found on it or up its
/// `group` chain; one with no content stops the search, so it mutes a panel's tooltip for one child.
///
/// It shows after `delay` seconds on the element, or `focus_delay` for the keys or pad. Moving on to
/// another element while one is up, or within that time of one going away, waits `next_delay`
/// instead. A press hides it until the element changes; a wheel the UI takes restarts the wait.
/// Text going empty or a panel going refused hides it at once, and content coming back after the
/// wait shows at once. Disabled and locked controls have tooltips like any other.
///
/// The hover and focus are believed as last written: a game leaving pointer mode stops calling this
/// too, or hides the element. A cursor that stops being stepped draws no tooltip.
///
/// Cursors are independent: two of them show two tooltips. A presentation cursor stepped from a sim
/// system reports `L1627` once and returns the default.
///
/// ```
/// use ludion_core::time::{SimTime, TickRate};
/// use ludion_ecs::World;
/// use ludion_engine::components::{UiPointerState, UiRect, UiTooltip, UiTooltipView};
/// use ludion_engine::ui::ui_tooltip_step;
///
/// let mut world = World::new();
/// let button = world.spawn();
/// world.insert(button, UiRect::default()).unwrap();
/// let tooltip = UiTooltip { text: "Open the map".into(), ..Default::default() };
/// world.insert(button, tooltip).unwrap();
/// let cursor = world.spawn();
/// let view = UiTooltipView { delay: 0.0, ..Default::default() };
/// world.insert(cursor, view).unwrap();
/// // `ui_pointer_step` writes this from the mouse.
/// let hover = UiPointerState { hovered: Some(button), ..Default::default() };
/// world.insert(cursor, hover).unwrap();
///
/// let now = SimTime::from_ticks(0, TickRate::DEFAULT);
/// let result = ui_tooltip_step(&mut world, cursor, now);
/// assert_eq!(result.source, Some(button));
/// assert!(result.changed);
/// ```
pub fn ui_tooltip_step(world: &mut World, cursor: EntityId, now: SimTime) -> UiTooltipResult {
    if !world.is_alive(cursor) {
        return UiTooltipResult::default();
    }
    let presentation = is_presentation(cursor);
    if presentation && world.phase() == Phase::Sim {
        report_phase(world);
        return UiTooltipResult::default();
    }
    let before = world.get::<UiTooltipState>(cursor).ok().flatten().copied();
    let mut state = before.unwrap_or_default();
    let was = state.source.filter(|_| state.shown);
    let Some((delays, longest)) = world
        .get::<UiTooltipView>(cursor)
        .ok()
        .flatten()
        .map(|view| Delays::of(view, now.rate()))
    else {
        write(world, cursor, before, UiTooltipState::default());
        return UiTooltipResult {
            source: None,
            changed: was.is_some(),
        };
    };
    mark(world, cursor);

    let at = now.ticks();
    let interrupt = state.interrupt.take();
    let found = candidate(world, cursor, presentation, state.by_focus);
    let full = if state.by_focus {
        delays.focus
    } else {
        delays.pointer
    };
    // A wait further off than any delay means the clock restarted under a carried cursor.
    let latest = at.saturating_add(longest);
    state.due = state.due.map(|due| due.min(latest));
    if found != state.source {
        let short = state.shown || state.hid.is_some_and(|hid| hid <= at && at - hid <= full);
        if state.shown {
            state.hid = Some(at);
        }
        state.source = found;
        state.shown = false;
        let wait = if short { delays.next } else { full };
        state.due = found.map(|_| at.saturating_add(wait));
    }
    match interrupt {
        Some(UiTooltipInterrupt::Press) => {
            (state.due, state.shown, state.hid) = (None, false, None);
        }
        Some(UiTooltipInterrupt::Scroll) => {
            state.due = state.due.map(|_| at.saturating_add(full));
            (state.shown, state.hid) = (false, None);
        }
        None => {}
    }
    if let Some(source) = state.source {
        resolve_tooltip(world, source);
        // Only while it could show: a drag holds its ghost visible, which refuses it as a panel.
        if state.due.is_some() {
            report_refused_panel(world, source);
        }
    }
    let up = state.due.is_some_and(|due| at >= due)
        && state.source.is_some_and(|id| content(world, id).is_some());
    let panel = match state
        .source
        .filter(|_| up)
        .and_then(|id| content(world, id))
    {
        Some(Content::Panel(panel)) => Some(panel),
        _ => None,
    };
    let takes = panel.is_some() && (!state.shown || state.panel != panel);
    if up && (!state.shown || takes) {
        // The tick it came up: what orders two cursors sharing a panel.
        state.due = Some(at);
    }
    state.panel = panel;
    if state.shown && !up {
        state.hid = Some(at);
    }
    if up {
        state.hid = None;
    }
    state.shown = up;

    let source = state.source.filter(|_| state.shown);
    write(world, cursor, before, state);
    if let Some(panel) = panel.filter(|_| takes) {
        take_panel(world, cursor, panel);
    }
    UiTooltipResult {
        source,
        changed: source != was,
    }
}

/// Every other cursor showing `panel` loses it. With no `due` it is down from its next step, and
/// stays so until its tooltip comes up again: the card holds the taker's content.
fn take_panel(world: &mut World, cursor: EntityId, panel: EntityId) {
    let losers: Vec<EntityId> = world
        .query_ids::<(&UiTooltipState,)>()
        .filter(|&(id, (state,))| {
            id != cursor && state.shown && state.panel == Some(panel) && state.due.is_some()
        })
        .map(|(id, _)| id)
        .collect();
    for id in losers {
        if let Ok(Some(state)) = world.get_mut::<UiTooltipState>(id) {
            state.due = None;
        }
    }
}

/// What a tooltip shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Content<'w> {
    Text(&'w str),
    Panel(EntityId),
}

/// What the tooltip on `source` shows; none for an empty text or a refused panel.
pub(super) fn content(world: &World, source: EntityId) -> Option<Content<'_>> {
    let tooltip = world.get::<UiTooltip>(source).ok().flatten()?;
    match tooltip.panel {
        Some(panel) => panel_refusal(world, panel, source)
            .is_none()
            .then_some(Content::Panel(panel)),
        None => Some(tooltip.shown())
            .filter(|text| !text.is_empty())
            .map(Content::Text),
    }
}

/// Why `panel` cannot be the tooltip of `source`.
fn panel_refusal(world: &World, panel: EntityId, source: EntityId) -> Option<&'static str> {
    floating_refusal(world, panel, source).or_else(|| {
        if world.has::<UiWorldAnchor>(panel) {
            Some("it carries `UiWorldAnchor`")
        } else {
            world
                .get::<UiGroup>(panel)
                .ok()
                .flatten()
                .is_some_and(|group| group.visible)
                .then_some("it is `visible: true`")
        }
    })
}

/// `L1638`, once per element.
fn report_refused_panel(world: &mut World, source: EntityId) {
    let Some(panel) = world
        .get::<UiTooltip>(source)
        .ok()
        .flatten()
        .and_then(|tooltip| tooltip.panel)
    else {
        return;
    };
    let Some(why) = panel_refusal(world, panel, source) else {
        return;
    };
    let key = format!("{}/ui-tooltip-panel", offender_key(world, source));
    if is_latched(world, code::UI_TOOLTIP_PANEL_REFUSED, &key) {
        return;
    }
    report_full(
        world,
        key,
        Diagnostic::new(
            code::UI_TOOLTIP_PANEL_REFUSED,
            format!("the `UiTooltip.panel` {panel} of {source} is never shown: {why}"),
        )
        .with_help(
            "point `panel` at a top-level `UiGroup` of its own, authored `visible: false`; \
             `ludion explain L1638`",
        ),
    );
}

/// The element whose tooltip `cursor` draws. Host observation: a sim rule must not read it.
#[doc(hidden)]
pub fn ui_tooltip_drawn(world: &World, cursor: EntityId) -> Option<EntityId> {
    world.get::<UiTooltipView>(cursor).ok().flatten()?;
    let state = world.get::<UiTooltipState>(cursor).ok().flatten()?;
    let live = match (
        world.resource::<TooltipSteps>(),
        world.resource::<TickSerial>(),
    ) {
        (Some(steps), Some(serial)) => steps.0.get(&cursor) == Some(serial),
        _ => true,
    };
    state.source.filter(|_| state.shown && live)
}

/// Lets an input step write the cursor's tooltip state: nothing without a `UiTooltipView`, and only
/// a change.
pub(super) fn note_input(world: &mut World, cursor: EntityId, f: impl FnOnce(&mut UiTooltipState)) {
    if !world.has::<UiTooltipView>(cursor) {
        return;
    }
    let before = world.get::<UiTooltipState>(cursor).ok().flatten().copied();
    let mut state = before.unwrap_or_default();
    f(&mut state);
    write(world, cursor, before, state);
}

/// The view's delays in ticks.
struct Delays {
    pointer: u64,
    focus: u64,
    next: u64,
}

impl Delays {
    /// The delays, and the longest of them.
    fn of(view: &UiTooltipView, rate: TickRate) -> (Delays, u64) {
        // Zero is the same tick, which `seconds_to_ticks` rounds up to one.
        let ticks = |seconds: f32| {
            if seconds > 0.0 {
                u64::from(seconds_to_ticks(seconds, rate))
            } else {
                0
            }
        };
        let delays = Delays {
            pointer: ticks(view.delay),
            focus: ticks(view.focus_delay),
            next: ticks(view.next_delay),
        };
        let longest = delays.pointer.max(delays.focus).max(delays.next);
        (delays, longest)
    }
}

/// Writes `state` over `before` if it differs, adding the component only for a state that is not the
/// default.
fn write(
    world: &mut World,
    cursor: EntityId,
    before: Option<UiTooltipState>,
    state: UiTooltipState,
) {
    if state == before.unwrap_or_default() {
        return;
    }
    match world.get_mut::<UiTooltipState>(cursor) {
        Ok(Some(written)) => *written = state,
        _ => {
            let _ = world.insert(cursor, state);
        }
    }
}

/// Records that `cursor` was stepped on this tick.
fn mark(world: &mut World, cursor: EntityId) {
    let serial = world.resource::<TickSerial>().copied().unwrap_or_default();
    let mut steps = world.remove_resource::<TooltipSteps>().unwrap_or_default();
    steps.0.retain(|&id, _| world.is_alive(id));
    steps.0.insert(cursor, serial);
    world.insert_resource(steps);
}

/// The element whose tooltip `cursor` is on: up the `group` chain of the element looked at, the
/// first of the cursor's kind with a [`UiTooltip`].
fn candidate(
    world: &World,
    cursor: EntityId,
    presentation: bool,
    by_focus: bool,
) -> Option<EntityId> {
    let start = if by_focus {
        world
            .get::<UiFocusState>(cursor)
            .ok()
            .flatten()
            .and_then(|s| s.focused)
    } else {
        world
            .get::<UiPointerState>(cursor)
            .ok()
            .flatten()
            .and_then(|s| s.hovered)
    }?;
    if !world.is_alive(start) || !drawn(world, start) {
        return None;
    }
    group_chain(world, start)
        .find(|&id| is_presentation(id) == presentation && world.has::<UiTooltip>(id))
}

/// One of `element`'s own UI components is visible, and every group above it.
fn drawn(world: &World, element: EntityId) -> bool {
    let own = shows::<UiRect>(world, element, |c| c.visible)
        || shows::<UiText>(world, element, |c| c.visible)
        || shows::<UiList>(world, element, |c| c.visible)
        || shows::<UiShape>(world, element, |c| c.visible)
        || shows::<UiRadial>(world, element, |c| c.visible)
        || shows::<UiGroup>(world, element, |c| c.visible);
    own && group_chain(world, element).skip(1).all(|at| {
        world
            .get::<UiGroup>(at)
            .ok()
            .flatten()
            .is_none_or(|group| group.visible)
    })
}

/// `element` has a `T` that is visible.
fn shows<T: Component>(world: &World, element: EntityId, visible: fn(&T) -> bool) -> bool {
    world.get::<T>(element).ok().flatten().is_some_and(visible)
}

/// `L1627`, once per session.
fn report_phase(world: &mut World) {
    if is_latched(world, code::UI_POINTER_PHASE, "ui_tooltip_step") {
        return;
    }
    report(
        world,
        code::UI_POINTER_PHASE,
        "ui_tooltip_step",
        "`ui_tooltip_step` ran for a presentation cursor from a sim system, where its elements are \
         invisible, so no tooltip was decided: call it from a presentation system, or make the menu \
         sim entities",
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_components::ui::{UiFocusGroup, UiFocusable};

    fn hidden() -> UiGroup {
        UiGroup {
            visible: false,
            ..UiGroup::default()
        }
    }

    fn group(world: &mut World, group: UiGroup) -> EntityId {
        let id = world.spawn();
        world.insert(id, group).unwrap();
        id
    }

    /// Each reason a panel is refused for is its own, the ancestor one for a hidden ancestor too.
    #[test]
    fn a_refused_panel_says_why() {
        let mut world = World::new();
        let above = group(&mut world, hidden());
        let element = world.spawn();
        let rect = UiRect {
            group: Some(above),
            ..UiRect::default()
        };
        world.insert(element, rect).unwrap();
        let why = |world: &World, panel| panel_refusal(world, panel, element);

        assert_eq!(
            why(&world, above),
            Some("it is the element or one of its `group` ancestors")
        );
        let fine = group(&mut world, hidden());
        assert_eq!(why(&world, fine), None);
        let dead = group(&mut world, hidden());
        world.despawn(dead).unwrap();
        assert_eq!(why(&world, dead), Some("it is dead"));
        let bare = world.spawn();
        assert_eq!(why(&world, bare), Some("it has no `UiGroup`"));
        let nested = group(
            &mut world,
            UiGroup {
                group: Some(fine),
                ..hidden()
            },
        );
        assert_eq!(why(&world, nested), Some("its `UiGroup` has a `group`"));
        let focusable = group(&mut world, hidden());
        world.insert(focusable, UiFocusable {}).unwrap();
        let focus_group = group(&mut world, hidden());
        world.insert(focus_group, UiFocusGroup::default()).unwrap();
        for panel in [focusable, focus_group] {
            assert_eq!(
                why(&world, panel),
                Some("it carries `UiFocusable` or `UiFocusGroup`")
            );
        }
        let anchored = group(&mut world, hidden());
        let anchor: UiWorldAnchor = serde_json::from_value(serde_json::json!({
            "target": { "index": element.index, "generation": element.generation }
        }))
        .unwrap();
        world.insert(anchored, anchor).unwrap();
        assert_eq!(why(&world, anchored), Some("it carries `UiWorldAnchor`"));
        let visible = group(&mut world, UiGroup::default());
        assert_eq!(why(&world, visible), Some("it is `visible: true`"));
        let other = world.spawn_presentation();
        world.insert(other, hidden()).unwrap();
        assert_eq!(
            why(&world, other),
            Some("it is not of the element's kind, sim or presentation")
        );
    }
}
