//! Reading `gilrs` pads into the engine's terms (`gamepad.rs`): samples and what a pad is.
//!
//! `gilrs` names buttons/axes after the SDL game-controller model, which the engine's
//! `GamepadButton`/`GamepadAxis` (Plan/phase-13-input.md decision 1) already mirrors. The engine takes
//! each analog trigger as an axis (`GamepadAxis::LeftTrigger`/`RightTrigger`, level `[0, 1]`), but
//! gilrs 0.11 reports it as a button: XInput and WGI on Windows, and IOKit on macOS (Sim
//! Brake/Accelerator, `gilrs-core` `platform/macos/io_kit.rs`), map it to `Button::LeftTrigger2`/
//! `RightTrigger2` and send its level as `ButtonChanged`. A mapping that names the trigger `leftz`/
//! `rightz` sends `Axis::LeftZ`/`RightZ` instead. Both sources write the one trigger axis, last sample
//! wins. gilrs's own `ButtonPressed`/`Released` for the trigger buttons (its threshold) are dropped:
//! the sim synthesises `GamepadButton::LeftTrigger`/`RightTrigger` from the axis at
//! `TRIGGER_THRESHOLD`. `Button::LeftTrigger`/`RightTrigger` (the *shoulder* buttons, SDL `LB`/`RB`)
//! map to `"left_shoulder"`/`"right_shoulder"`, the standard gilrs/SDL naming (shoulder = `Trigger`,
//! analog trigger = `Trigger2`). `Axis::DPadX`/`DPadY` (a hat reported as an axis pair on some
//! backends) are unmapped: the engine has no d-pad axis, only d-pad buttons, and the button path is
//! what every platform this crate targets actually reports.

use gilrs::{Axis, Button};

use crate::gamepad::{PadInfo, PadSample, family_name};

/// Every button that can reach the engine, as a button or as a trigger level.
const BUTTONS: [Button; 16] = [
    Button::South,
    Button::East,
    Button::West,
    Button::North,
    Button::LeftTrigger,
    Button::RightTrigger,
    Button::LeftThumb,
    Button::RightThumb,
    Button::Start,
    Button::Select,
    Button::DPadUp,
    Button::DPadDown,
    Button::DPadLeft,
    Button::DPadRight,
    Button::LeftTrigger2,
    Button::RightTrigger2,
];

/// Every axis that can reach the engine. gilrs's `axis_dpad_to_button` filter turns the d-pad pair
/// into d-pad buttons, so those two count although [`axis_name`] drops them.
const AXES: [Axis; 8] = [
    Axis::LeftStickX,
    Axis::LeftStickY,
    Axis::RightStickX,
    Axis::RightStickY,
    Axis::LeftZ,
    Axis::RightZ,
    Axis::DPadX,
    Axis::DPadY,
];

/// Maps a `gilrs` axis to the engine's abstract axis name, or `None` for an axis the engine's vocabulary
/// has no name for (`DPadX`/`DPadY`/`Unknown`). `LeftZ`/`RightZ` are one of the two trigger sources
/// (see the module docs).
fn axis_name(axis: Axis) -> Option<&'static str> {
    match axis {
        Axis::LeftStickX => Some("left_stick_x"),
        Axis::LeftStickY => Some("left_stick_y"),
        Axis::RightStickX => Some("right_stick_x"),
        Axis::RightStickY => Some("right_stick_y"),
        Axis::LeftZ => Some("left_trigger"),
        Axis::RightZ => Some("right_trigger"),
        Axis::DPadX | Axis::DPadY | Axis::Unknown => None,
    }
}

/// Maps a `gilrs` button to the engine's abstract button name, or `None` for one with no engine
/// equivalent (`C`, `Z`, `Mode`, `Unknown`) and for the analog trigger buttons `LeftTrigger2`/
/// `RightTrigger2`, whose digital edges the engine synthesises from the trigger axis (module docs).
fn button_name(button: Button) -> Option<&'static str> {
    match button {
        Button::South => Some("south"),
        Button::East => Some("east"),
        Button::West => Some("west"),
        Button::North => Some("north"),
        Button::LeftTrigger => Some("left_shoulder"),
        Button::RightTrigger => Some("right_shoulder"),
        Button::LeftThumb => Some("left_stick"),
        Button::RightThumb => Some("right_stick"),
        Button::Start => Some("start"),
        Button::Select => Some("select"),
        Button::DPadUp => Some("dpad_up"),
        Button::DPadDown => Some("dpad_down"),
        Button::DPadLeft => Some("dpad_left"),
        Button::DPadRight => Some("dpad_right"),
        Button::C
        | Button::Z
        | Button::Mode
        | Button::LeftTrigger2
        | Button::RightTrigger2
        | Button::Unknown => None,
    }
}

/// The engine trigger axis name for a `gilrs` `ButtonChanged` of an analog trigger button, or `None`
/// for any other button (digital buttons go through Pressed/Released).
fn trigger_name(button: Button) -> Option<&'static str> {
    match button {
        Button::LeftTrigger2 => Some("left_trigger"),
        Button::RightTrigger2 => Some("right_trigger"),
        _ => None,
    }
}

/// `None` for an event the engine has no name for.
pub(crate) fn sample(event: &gilrs::EventType) -> Option<PadSample> {
    match *event {
        gilrs::EventType::AxisChanged(axis, value, _) => {
            Some(PadSample::Axis(axis_name(axis)?, value))
        }
        gilrs::EventType::ButtonChanged(button, value, _) => {
            Some(PadSample::Axis(trigger_name(button)?, value))
        }
        gilrs::EventType::ButtonPressed(button, _) => {
            Some(PadSample::Button(button_name(button)?, true))
        }
        gilrs::EventType::ButtonReleased(button, _) => {
            Some(PadSample::Button(button_name(button)?, false))
        }
        _ => None,
    }
}

/// What the pad rules need to know about a pad.
///
/// gilrs lists no raw elements, but every named event goes through the pad's mapping (an element
/// outside it arrives as `Unknown`, which [`sample`] drops), so a mapping without a forwardable name
/// means a pad that can never produce an engine event. A Windows pad with a WGI `Gamepad` has fixed
/// tables and so always reads as readable.
pub(crate) fn describe(pad: &gilrs::Gamepad<'_>) -> PadInfo {
    PadInfo {
        name: pad.name().to_string(),
        family: family_name(pad.vendor_id()),
        vendor: pad.vendor_id(),
        product: pad.product_id(),
        readable: readable(
            |button| pad.button_code(button).is_some(),
            |axis| pad.axis_code(axis).is_some(),
        ),
    }
}

/// Pure half of [`describe`]: whether the mapping holds a name the engine can forward.
fn readable(has_button: impl Fn(Button) -> bool, has_axis: impl Fn(Axis) -> bool) -> bool {
    BUTTONS.into_iter().any(has_button) || AXES.into_iter().any(has_axis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamepad::{PadHeld, axis_value};
    use gilrs::EventType;
    use gilrs::ev::Code;

    /// `sample` ignores the raw code; any constructible one will do.
    fn code() -> Code {
        Button::South.to_nec().unwrap()
    }

    fn axis(axis: Axis, value: f32) -> EventType {
        EventType::AxisChanged(axis, value, code())
    }

    fn trigger(button: Button, value: f32) -> EventType {
        EventType::ButtonChanged(button, value, code())
    }

    /// The production path: the gilrs sample, then what the pad holds.
    fn forward(held: &mut PadHeld, event: &EventType) -> Option<serde_json::Value> {
        sample(event).map(|sample| held.forward(sample))
    }

    fn axis_event(a: Axis, value: f32) -> Option<serde_json::Value> {
        forward(&mut PadHeld::default(), &axis(a, value))
    }

    fn button_down_event(button: Button) -> Option<serde_json::Value> {
        forward(
            &mut PadHeld::default(),
            &EventType::ButtonPressed(button, code()),
        )
    }

    fn button_up_event(button: Button) -> Option<serde_json::Value> {
        forward(
            &mut PadHeld::default(),
            &EventType::ButtonReleased(button, code()),
        )
    }

    #[test]
    fn trigger_button_edges_are_never_forwarded_or_released() {
        let mut held = PadHeld::default();
        assert_eq!(
            forward(
                &mut held,
                &EventType::ButtonPressed(Button::RightTrigger2, code())
            ),
            None
        );
        assert_eq!(
            forward(
                &mut held,
                &EventType::ButtonReleased(Button::LeftTrigger2, code())
            ),
            None
        );
        forward(&mut held, &axis(Axis::LeftZ, 1.0));
        let out = held.release();
        assert_eq!(out, vec![axis_value("left_trigger", 0.0)]);
        assert!(out.iter().all(|e| e["kind"] == "gamepad_axis"));
    }

    #[test]
    fn a_trigger_button_change_forwards_the_trigger_axis() {
        assert_eq!(
            forward(&mut PadHeld::default(), &trigger(Button::LeftTrigger2, 0.8)),
            Some(serde_json::json!({
                "kind": "gamepad_axis",
                "axis": "left_trigger",
                "value_bits": 0.8f32.to_bits(),
            }))
        );
        for (raw, clamped) in [(1.3, 1.0f32), (-0.2, 0.0)] {
            assert_eq!(
                forward(
                    &mut PadHeld::default(),
                    &trigger(Button::RightTrigger2, raw)
                ),
                Some(axis_value("right_trigger", clamped)),
                "{raw}"
            );
        }
    }

    #[test]
    fn a_non_trigger_button_change_forwards_nothing() {
        let mut held = PadHeld::default();
        assert_eq!(forward(&mut held, &trigger(Button::South, 1.0)), None);
        assert!(held.release().is_empty());
    }

    #[test]
    fn both_trigger_sources_share_one_slot_last_sample_wins() {
        let mut held = PadHeld::default();
        forward(&mut held, &axis(Axis::LeftZ, 0.9));
        forward(&mut held, &trigger(Button::LeftTrigger2, 0.0));
        assert!(held.release().is_empty());

        forward(&mut held, &trigger(Button::LeftTrigger2, 0.9));
        forward(&mut held, &axis(Axis::LeftZ, 0.4));
        assert_eq!(held.axes, vec![("left_trigger", 0.4)]);
    }

    #[test]
    fn stick_axes_map_to_the_pinned_shape() {
        assert_eq!(
            axis_event(Axis::LeftStickX, -0.75),
            Some(serde_json::json!({
                "kind": "gamepad_axis",
                "axis": "left_stick_x",
                "value_bits": (-0.75f32).to_bits(),
            }))
        );
        assert_eq!(
            axis_event(Axis::RightStickY, 0.5),
            Some(serde_json::json!({
                "kind": "gamepad_axis",
                "axis": "right_stick_y",
                "value_bits": 0.5f32.to_bits(),
            }))
        );
    }

    #[test]
    fn trigger_axes_map_and_clamp_to_zero_one() {
        assert_eq!(
            axis_event(Axis::LeftZ, 1.0),
            Some(serde_json::json!({
                "kind": "gamepad_axis",
                "axis": "left_trigger",
                "value_bits": 1.0f32.to_bits(),
            }))
        );
        // Out-of-range on the low side (a driver quirk): clamps to 0.0, never a negative trigger.
        assert_eq!(
            axis_event(Axis::RightZ, -0.2),
            Some(serde_json::json!({
                "kind": "gamepad_axis",
                "axis": "right_trigger",
                "value_bits": 0.0f32.to_bits(),
            }))
        );
    }

    #[test]
    fn stick_axes_clamp_to_minus_one_one() {
        assert_eq!(
            axis_event(Axis::LeftStickX, 1.5),
            Some(serde_json::json!({
                "kind": "gamepad_axis",
                "axis": "left_stick_x",
                "value_bits": 1.0f32.to_bits(),
            }))
        );
        assert_eq!(
            axis_event(Axis::LeftStickY, -1.5),
            Some(serde_json::json!({
                "kind": "gamepad_axis",
                "axis": "left_stick_y",
                "value_bits": (-1.0f32).to_bits(),
            }))
        );
    }

    #[test]
    fn dpad_and_unknown_axes_are_unmapped() {
        assert_eq!(axis_event(Axis::DPadX, 1.0), None);
        assert_eq!(axis_event(Axis::DPadY, 1.0), None);
        assert_eq!(axis_event(Axis::Unknown, 1.0), None);
    }

    #[test]
    fn face_and_shoulder_buttons_map_to_the_pinned_shape() {
        assert_eq!(
            button_down_event(Button::South),
            Some(serde_json::json!({"kind": "gamepad_button_down", "button": "south"}))
        );
        assert_eq!(
            button_up_event(Button::LeftTrigger),
            Some(serde_json::json!({"kind": "gamepad_button_up", "button": "left_shoulder"}))
        );
        assert_eq!(
            button_down_event(Button::DPadUp),
            Some(serde_json::json!({"kind": "gamepad_button_down", "button": "dpad_up"}))
        );
    }

    #[test]
    fn trigger_button_edges_and_unknown_are_unmapped() {
        // gilrs's digital trigger edges are dropped; the trigger's level arrives as ButtonChanged or
        // Axis::LeftZ/RightZ (module docs).
        assert_eq!(button_down_event(Button::LeftTrigger2), None);
        assert_eq!(button_down_event(Button::RightTrigger2), None);
        assert_eq!(button_down_event(Button::Mode), None);
        assert_eq!(button_down_event(Button::Unknown), None);
    }

    #[test]
    fn a_mapping_is_readable_when_it_holds_a_forwardable_name() {
        assert!(!readable(|_| false, |_| false));
        assert!(!readable(|b| b == Button::Mode, |_| false));
        assert!(readable(|b| b == Button::South, |_| false));
        assert!(readable(|b| b == Button::RightTrigger2, |_| false));
        assert!(readable(|_| false, |a| a == Axis::DPadX));
    }

    #[test]
    fn every_listed_name_but_the_dpad_axes_produces_a_sample() {
        for button in BUTTONS {
            let pressed = sample(&EventType::ButtonPressed(button, code()));
            let level = sample(&trigger(button, 0.5));
            assert!(pressed.or(level).is_some(), "{button:?}");
        }
        for a in AXES {
            let dpad = matches!(a, Axis::DPadX | Axis::DPadY);
            assert_eq!(sample(&axis(a, 0.5)).is_none(), dpad, "{a:?}");
        }
    }
}
