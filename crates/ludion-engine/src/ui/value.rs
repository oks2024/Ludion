//! What the two UI steps share about a [`UiValue`]: the live range, which controls an edit can be
//! on, and the axis a direction steps it along.

use ludion_components::ui::{UiFocusDir, UiGroup};
use ludion_core::ids::EntityId;
use ludion_ecs::{World, is_presentation};

use super::focus::shown;
use crate::components::{UiSlider, UiSliderDirection, UiValue};

/// A change of a `UiValue` that [`ui_focus_step`](super::ui_focus_step) reports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiValueChange {
    /// The control.
    pub item: EntityId,
    /// Its value now.
    pub value: f64,
    /// `false` is a live preview while the edit goes on; `true` ends the edit, the moment to save.
    pub committed: bool,
}

/// Holds every `UiValue` of one kind inside its range, never snapping to the grid; writes only the
/// values that change.
pub(crate) fn clamp_values(world: &mut World, presentation: bool) {
    let outside: Vec<(EntityId, f64)> = world
        .query_ids::<(&UiValue,)>()
        .filter(|&(id, _)| is_presentation(id) == presentation)
        .filter_map(|(id, (control,))| {
            let held = control.clamped(control.value);
            // By value, not by bits: the sign of a clamped zero differs between platforms.
            (held != control.value).then_some((id, held))
        })
        .collect();
    for (id, held) in outside {
        if let Ok(Some(control)) = world.get_mut::<UiValue>(id) {
            control.value = held;
        }
    }
}

/// The `UiValue` of a live control: an entity with both `UiGroup` and `UiValue`.
pub(crate) fn value_control(world: &World, id: EntityId) -> Option<&UiValue> {
    if !world.is_alive(id) {
        return None;
    }
    world.get::<UiGroup>(id).ok().flatten()?;
    world.get::<UiValue>(id).ok().flatten()
}

/// Whether an edit can go on: a control that is enabled and shown.
pub(crate) fn editable(world: &World, id: EntityId) -> bool {
    value_control(world, id).is_some_and(|control| control.enabled) && shown(world, id)
}

/// The steps `dir` asks of the control `id`: `+1` or `-1` along its axis (right and up increase),
/// `None` across it or for an item that is no control.
pub(crate) fn value_step(world: &World, id: EntityId, dir: UiFocusDir) -> Option<i64> {
    value_control(world, id)?;
    let axis = world
        .get::<UiSlider>(id)
        .ok()
        .flatten()
        .map_or_else(UiSliderDirection::default, |slider| slider.direction);
    match (axis, dir) {
        (UiSliderDirection::Horizontal, UiFocusDir::Right)
        | (UiSliderDirection::Vertical, UiFocusDir::Up) => Some(1),
        (UiSliderDirection::Horizontal, UiFocusDir::Left)
        | (UiSliderDirection::Vertical, UiFocusDir::Down) => Some(-1),
        _ => None,
    }
}
