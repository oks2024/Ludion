//! Input helpers for the `pan` camera rig: they turn this tick's input into the rig's intents.
//! The rig never reads input; a game calls these from its own system and feeds the result to
//! [`add_pan`](ludion_camera::add_pan) and [`add_zoom`](ludion_camera::add_zoom)
//! (`ludion docs camera-pan`).

use ludion_camera::{CameraRig, add_zoom, set_pan_cursor};
use ludion_sim::InputState;

use crate::ui::CANVAS_HEIGHT;

/// The `[right, forward]` stick a cursor near the window's edge asks for, for
/// [`add_pan`](ludion_camera::add_pan).
///
/// `margin` is in canvas units (the UI's reference canvas, 1080 tall at any resolution), so it is
/// the same physical width on all four edges. The stick ramps from 0 at the margin's inner line to
/// 1 on the edge, and a corner is capped at length 1. Scale it for a speed before `add_pan`.
///
/// It is zero until a cursor position has been recorded ([`position_seen`](ludion_sim::MouseState::position_seen)),
/// so a headless run stays still; also while the cursor is outside the window or the window is
/// unfocused, for a zero viewport side, and for a `margin` that is not finite or not above 0.
///
/// # Example
///
/// ```
/// use ludion_engine::edge_pan_stick;
/// use ludion_sim::{InputEvent, InputState};
///
/// let mut input = InputState::default();
/// input.begin_tick();
/// assert_eq!(edge_pan_stick(&input, (1920, 1080), 100.0), [0.0, 0.0]); // never moved
/// input.apply(InputEvent::MouseMove { position: [0.0, 540.0] });
/// assert_eq!(edge_pan_stick(&input, (1920, 1080), 100.0), [-1.0, 0.0]);
/// ```
#[must_use]
pub fn edge_pan_stick(input: &InputState, viewport: (u32, u32), margin: f32) -> [f32; 2] {
    let mouse = input.mouse();
    let (w, h) = (viewport.0 as f32, viewport.1 as f32);
    if !mouse.position_seen()
        || !mouse.inside()
        || !input.focused()
        || viewport.0 == 0
        || viewport.1 == 0
        || !margin.is_finite()
        || margin <= 0.0
    {
        return [0.0, 0.0];
    }
    let m = margin * h / CANVAS_HEIGHT;
    let [x, y] = mouse.position();
    let (x, y) = (x.clamp(0.0, w), y.clamp(0.0, h));
    let ramp = |d: f32| ((m - d) / m).clamp(0.0, 1.0);
    let stick = [ramp(w - x) - ramp(x), ramp(y) - ramp(h - y)];
    let length = ludion_core::math::hypot(stick[0], stick[1]);
    if length > 1.0 {
        [stick[0] / length, stick[1] / length]
    } else {
        stick
    }
}

/// Writes this tick's wheel as zoom toward the cursor: [`add_zoom`] with the wheel's notches and
/// [`set_pan_cursor`] with the cursor, when the wheel moved while the cursor is inside the window.
/// Until a cursor position has been recorded the zoom is centre-anchored. Otherwise it writes
/// nothing.
///
/// Pass `ui_pointer_step`'s `wheel_consumed` (`ludion docs ui-scroll`) so a wheel over a UI list
/// does not also zoom the view; `false` for a game without UI.
///
/// # Example
///
/// ```
/// use ludion_camera::CameraRig;
/// use ludion_engine::wheel_zoom_pan;
/// use ludion_sim::{InputEvent, InputState};
///
/// let mut input = InputState::default();
/// input.begin_tick();
/// input.apply(InputEvent::MouseMove { position: [800.0, 300.0] });
/// input.apply(InputEvent::MouseWheel { delta: [0.0, 2.0] });
/// let mut rig = CameraRig::default();
/// wheel_zoom_pan(&mut rig, &input, false);
/// assert_eq!((rig.zoom_notches, rig.cursor), (2.0, Some([800.0, 300.0])));
/// ```
pub fn wheel_zoom_pan(rig: &mut CameraRig, input: &InputState, wheel_consumed: bool) {
    let mouse = input.mouse();
    let notches = mouse.wheel()[1];
    if wheel_consumed || !mouse.inside() || notches == 0.0 {
        return;
    }
    add_zoom(rig, notches);
    if mouse.position_seen() {
        set_pan_cursor(rig, mouse.position());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_sim::InputEvent;

    const VIEW: (u32, u32) = (1920, 1080);

    fn at(position: [f32; 2]) -> InputState {
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::MouseMove { position });
        input
    }

    #[test]
    fn a_cursor_never_seen_is_still() {
        let mut input = InputState::default();
        input.begin_tick();
        assert_eq!(edge_pan_stick(&input, VIEW, 100.0), [0.0, 0.0]);
    }

    #[test]
    fn the_centre_is_still() {
        assert_eq!(edge_pan_stick(&at([960.0, 540.0]), VIEW, 100.0), [0.0, 0.0]);
    }

    #[test]
    fn an_edge_is_a_full_stick_and_the_margin_ramps() {
        assert_eq!(edge_pan_stick(&at([0.0, 540.0]), VIEW, 100.0), [-1.0, 0.0]);
        assert_eq!(
            edge_pan_stick(&at([1920.0, 540.0]), VIEW, 100.0),
            [1.0, 0.0]
        );
        assert_eq!(edge_pan_stick(&at([50.0, 540.0]), VIEW, 100.0), [-0.5, 0.0]);
        assert_eq!(
            edge_pan_stick(&at([960.0, 1080.0]), VIEW, 100.0),
            [0.0, -1.0]
        );
        assert_eq!(edge_pan_stick(&at([960.0, 0.0]), VIEW, 100.0), [0.0, 1.0]);
    }

    #[test]
    fn a_corner_is_no_faster_than_an_edge() {
        let [x, y] = edge_pan_stick(&at([0.0, 0.0]), VIEW, 100.0);
        assert!((ludion_core::math::hypot(x, y) - 1.0).abs() < 1e-6);
        assert!((x + y).abs() < 1e-6, "{x} {y}");
    }

    #[test]
    fn outside_unfocused_or_a_bad_margin_is_still() {
        let mut input = at([0.0, 540.0]);
        input.apply(InputEvent::CursorInside { inside: false });
        assert_eq!(edge_pan_stick(&input, VIEW, 100.0), [0.0, 0.0]);
        let mut input = at([0.0, 540.0]);
        input.apply(InputEvent::Focus { gained: false });
        assert_eq!(edge_pan_stick(&input, VIEW, 100.0), [0.0, 0.0]);
        let input = at([0.0, 540.0]);
        for margin in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(edge_pan_stick(&input, VIEW, margin), [0.0, 0.0]);
        }
        assert_eq!(edge_pan_stick(&input, (0, 1080), 100.0), [0.0, 0.0]);
        assert_eq!(edge_pan_stick(&input, (1920, 0), 100.0), [0.0, 0.0]);
    }

    #[test]
    fn the_margin_is_in_canvas_units() {
        // 720 tall: margin 90 canvas units is 60 px, so 30 px in is half way.
        let stick = edge_pan_stick(&at([30.0, 360.0]), (1280, 720), 90.0);
        assert!((stick[0] + 0.5).abs() < 1e-6, "{stick:?}");
    }

    fn wheel_input(position: [f32; 2], notches: f32) -> InputState {
        let mut input = at(position);
        input.apply(InputEvent::MouseWheel {
            delta: [0.0, notches],
        });
        input
    }

    #[test]
    fn the_wheel_zooms_toward_the_cursor() {
        let mut rig = CameraRig::default();
        wheel_zoom_pan(&mut rig, &wheel_input([800.0, 300.0], 3.0), false);
        assert_eq!((rig.zoom_notches, rig.cursor), (3.0, Some([800.0, 300.0])));
    }

    #[test]
    fn an_unseen_cursor_zooms_about_the_centre() {
        let mut input = InputState::default();
        input.begin_tick();
        input.apply(InputEvent::MouseWheel { delta: [0.0, 2.0] });
        let mut rig = CameraRig::default();
        wheel_zoom_pan(&mut rig, &input, false);
        assert_eq!((rig.zoom_notches, rig.cursor), (2.0, None));
    }

    #[test]
    fn a_consumed_wheel_outside_or_zero_writes_nothing() {
        let mut rig = CameraRig::default();
        wheel_zoom_pan(&mut rig, &wheel_input([800.0, 300.0], 3.0), true);
        let mut input = wheel_input([800.0, 300.0], 3.0);
        input.apply(InputEvent::CursorInside { inside: false });
        wheel_zoom_pan(&mut rig, &input, false);
        wheel_zoom_pan(&mut rig, &wheel_input([800.0, 300.0], 0.0), false);
        assert_eq!((rig.zoom_notches, rig.cursor), (0.0, None));
    }
}
