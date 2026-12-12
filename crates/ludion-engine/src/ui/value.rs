//! What the two UI steps share about a [`UiValue`]: the live range, which controls an edit can be
//! on, and the axis a direction steps it along.

use ludion_components::ui::{UiFocusDir, UiGroup};
use ludion_core::ids::EntityId;
use ludion_ecs::{World, is_presentation};

use super::focus::shown;
use crate::components::{UiSlider, UiSliderDirection, UiValue, UiValueStep};

/// A change of a `UiValue` that [`ui_focus_step`](super::ui_focus_step) and
/// [`ui_pointer_step`](super::ui_pointer_step) report.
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

/// The control the button `id` steps and the button itself: none when either is gone or the target
/// is of the other kind.
pub(crate) fn step_target(
    world: &World,
    id: EntityId,
    presentation: bool,
) -> Option<(EntityId, UiValueStep)> {
    let button = *world.get::<UiValueStep>(id).ok().flatten()?;
    let target = button.target;
    (is_presentation(target) == presentation && value_control(world, target).is_some())
        .then_some((target, button))
}

/// A sum of fractions this close to a whole step is that step: ten tenths make one.
const WHOLE: f32 = 1e-4;

/// Whole steps to take now and the fraction left, for `turned` steps on top of `rest`, which a
/// wheel that reverses drops. A sum past the `i64` range saturates and leaves nothing.
pub(crate) fn wheel_steps(rest: f32, turned: f32) -> (i64, f32) {
    let rest = if rest * turned < 0.0 { 0.0 } else { rest };
    let mut sum = rest + turned;
    if (sum - sum.round()).abs() <= WHOLE {
        sum = sum.round();
    }
    if !sum.is_finite() {
        return (sum as i64, 0.0);
    }
    let whole = sum.trunc();
    // `+ 0.0`: the rest is hashed, and the sign of a zero is not to leak into it.
    (whole as i64, sum - whole + 0.0)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole steps and the final rest after `turns`, from nothing.
    fn after(turns: &[f32]) -> (i64, f32) {
        turns.iter().fold((0, 0.0), |(total, rest), &turned| {
            let (steps, rest) = wheel_steps(rest, turned);
            (total + steps, rest)
        })
    }

    #[test]
    fn fractions_add_up_to_whole_steps() {
        assert_eq!(after(&[0.1; 10]), (1, 0.0));
        // Twelve twelfths fall short of one in f32.
        assert_eq!(after(&[1.0 / 12.0; 12]), (1, 0.0));
        assert_eq!(after(&[-1.0 / 12.0; 12]), (-1, 0.0));
        assert_eq!(after(&[0.25; 4]), (1, 0.0));
        assert_eq!(after(&[-0.25; 4]), (-1, 0.0));
        assert_eq!(after(&[0.25; 3]), (0, 0.75));
        assert_eq!(wheel_steps(0.75, 1.5), (2, 0.25));
        assert_eq!(wheel_steps(-0.75, -1.5), (-2, -0.25));
    }

    #[test]
    fn a_reversal_drops_the_rest() {
        assert_eq!(wheel_steps(0.75, -0.5), (0, -0.5));
        assert_eq!(wheel_steps(-0.75, 0.5), (0, 0.5));
        assert_eq!(wheel_steps(0.75, -1.0), (-1, 0.0));
    }

    #[test]
    fn whole_notches_leave_no_rest() {
        for turned in [1.0, -1.0, 5.0, -15.0] {
            let (steps, rest) = wheel_steps(0.0, turned);
            assert_eq!((steps as f32, rest.to_bits()), (turned, 0), "{turned}");
        }
    }

    #[test]
    fn a_huge_turn_saturates_and_leaves_nothing() {
        for (turned, steps) in [
            (1e30, i64::MAX),
            (-1e30, i64::MIN),
            (f32::INFINITY, i64::MAX),
            (f32::NEG_INFINITY, i64::MIN),
        ] {
            assert_eq!(wheel_steps(0.5, turned), (steps, 0.0), "{turned}");
        }
    }
}
