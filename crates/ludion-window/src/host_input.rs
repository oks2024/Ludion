//! The one device-event → `input.inject` path both native window hosts share: this crate's attach
//! viewer and the `ludion` facade's in-process window. Routing keyboard, mouse, raw motion, focus and
//! cursor presence events through the same code is what makes a session recorded through either
//! window carry the same events.

use std::time::Instant;

use serde_json::Value;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

use crate::keymap::KeyMapper;
use crate::mouse::{self, MouseButtons};

/// Host-side facts that travel beside one emitted event and never enter its payload.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HostStamp {
    /// Arrival of the event's first device count.
    pub at: Option<Instant>,
    /// Cumulative raw mouse counts since the host began, including this event; set only on a
    /// flushed motion. The late latch's cut between consumed and pending look.
    pub motion_total: Option<[f64; 2]>,
}

impl HostStamp {
    fn arrived(at: Option<Instant>) -> Self {
        HostStamp {
            at,
            motion_total: None,
        }
    }
}

/// Maps winit window events to `input.inject` event `Value`s, remembering what is held so a focus
/// loss can release it. Both focus edges are events themselves, and so is the cursor leaving or
/// entering the window.
#[derive(Default)]
pub struct HostInput {
    keys: KeyMapper,
    mouse: MouseButtons,
    /// Raw device counts not yet emitted; summed in `f64` and narrowed once at emit.
    motion: [f64; 2],
    /// Arrival of the first count in `motion`: a coalesced event keeps the oldest arrival.
    motion_at: Option<Instant>,
    /// Every raw count ever added, in `f64`: the one counter the late latch cuts against.
    total: [f64; 2],
    /// The last `cursor_inside` sent; `None` before the first.
    reported: Option<bool>,
    /// An enter, a leave or a move has placed the cursor.
    confirmed: bool,
}

impl HostInput {
    /// Adds raw device motion to the pending total; `at` is its host-side arrival, kept only for
    /// the first count of a pending total.
    pub fn motion(&mut self, dx: f64, dy: f64, at: Option<Instant>) {
        self.motion[0] += dx;
        self.motion[1] += dy;
        self.total[0] += dx;
        self.total[1] += dy;
        if self.motion_at.is_none() {
            self.motion_at = at;
        }
    }

    /// Every raw count added so far, flushed or not.
    pub fn motion_total(&self) -> [f64; 2] {
        self.total
    }

    /// Emits the pending motion as one event (nothing when it is zero) with its first arrival and
    /// the running total including it, and clears the pending counts.
    pub fn flush_motion(&mut self, mut emit: impl FnMut(Value, HostStamp)) {
        let [dx, dy] = std::mem::take(&mut self.motion);
        let at = self.motion_at.take();
        if dx != 0.0 || dy != 0.0 {
            let stamp = HostStamp {
                at,
                motion_total: Some(self.total),
            };
            emit(mouse::mouse_motion_event([dx as f32, dy as f32]), stamp);
        }
    }

    /// The event for a key transition, or `None` when nothing should be sent (see
    /// [`KeyMapper::map`]).
    pub fn key(&mut self, code: KeyCode, state: ElementState, repeat: bool) -> Option<Value> {
        self.keys
            .map(code, state, repeat)
            .map(|wire| wire.to_value())
    }

    /// The event for a mouse button transition, or `None` for an unmapped button.
    pub fn button(&mut self, button: MouseButton, state: ElementState) -> Option<Value> {
        self.mouse.map(button, state)
    }

    /// A release for everything held: keys (modifiers first), then mouse buttons.
    pub fn focus_lost(&mut self) -> Vec<Value> {
        let mut out: Vec<Value> = self
            .keys
            .release_held()
            .into_iter()
            .map(|wire| wire.to_value())
            .collect();
        out.extend(self.mouse.release_held());
        out
    }

    /// Routes one window event to `emit`, stamped with its host-side arrival `at`; events that
    /// carry no input emit nothing.
    /// `map_cursor` turns a window-surface position into render-target pixels (`None` when it has
    /// nowhere to land yet).
    pub fn route(
        &mut self,
        event: &WindowEvent,
        at: Option<Instant>,
        map_cursor: impl FnOnce(f32, f32) -> Option<[f32; 2]>,
        mut emit: impl FnMut(Value, HostStamp),
    ) {
        self.flush_motion(&mut emit);
        let stamp = HostStamp::arrived(at);
        // The position cannot be queried, so the cursor is outside until something places it. A
        // move places it only once: a captured drag keeps moving outside the window.
        match event {
            WindowEvent::CursorEntered { .. } => {
                self.confirmed = true;
                self.report(true, stamp, &mut emit);
            }
            WindowEvent::CursorLeft { .. } => {
                self.confirmed = true;
                self.report(false, stamp, &mut emit);
            }
            WindowEvent::CursorMoved { .. } if !self.confirmed => {
                self.confirmed = true;
                self.report(true, stamp, &mut emit);
            }
            _ if self.reported.is_none() => self.report(false, stamp, &mut emit),
            _ => {}
        }
        match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                if let PhysicalKey::Code(code) = event.physical_key
                    && let Some(value) = self.key(code, event.state, event.repeat)
                {
                    emit(value, stamp);
                }
            }
            // A key or button let go while another window had focus never gets a release, and the
            // releases go first so they land with the loss.
            WindowEvent::Focused(gained) => {
                if !gained {
                    for value in self.focus_lost() {
                        emit(value, stamp);
                    }
                }
                emit(focus_event(*gained), stamp);
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(pos) = map_cursor(position.x as f32, position.y as f32) {
                    emit(mouse::mouse_move_event(pos), stamp);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(value) = self.button(*button, *state) {
                    emit(value, stamp);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => emit(mouse::mouse_wheel_event(*delta), stamp),
            _ => {}
        }
    }

    /// Sends the cursor presence if it changed.
    fn report(&mut self, inside: bool, stamp: HostStamp, emit: &mut impl FnMut(Value, HostStamp)) {
        if self.reported.replace(inside) != Some(inside) {
            emit(cursor_inside_event(inside), stamp);
        }
    }
}

/// The `input.inject` event `Value` for the window gaining or losing focus.
fn focus_event(gained: bool) -> Value {
    serde_json::json!({"kind": "focus", "gained": gained})
}

/// The `input.inject` event `Value` for the cursor entering or leaving the window.
fn cursor_inside_event(inside: bool) -> Value {
    serde_json::json!({"kind": "cursor_inside", "inside": inside})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held_input() -> HostInput {
        let mut input = HostInput::default();
        input.key(KeyCode::KeyW, ElementState::Pressed, false);
        input.key(KeyCode::ShiftLeft, ElementState::Pressed, false);
        input.button(MouseButton::Left, ElementState::Pressed);
        input
    }

    fn expected_release() -> Vec<Value> {
        vec![
            serde_json::json!({"kind": "key_up", "key": "Shift"}),
            serde_json::json!({"kind": "key_up", "key": "W"}),
            serde_json::json!({"kind": "mouse_up", "button": "left"}),
        ]
    }

    #[test]
    fn focus_lost_releases_modifiers_then_keys_then_buttons_once() {
        let mut input = held_input();
        assert_eq!(input.focus_lost(), expected_release());
        assert!(input.focus_lost().is_empty());
    }

    fn motion_json(x: f32, y: f32) -> Value {
        mouse::mouse_motion_event([x, y])
    }

    #[test]
    fn motion_calls_coalesce_into_one_event_then_nothing() {
        let mut input = HostInput::default();
        input.motion(1.0, 2.0, None);
        input.motion(0.5, -1.0, None);
        input.motion(1.0, 0.0, None);
        let mut out = Vec::new();
        input.flush_motion(|v, _| out.push(v));
        assert_eq!(out, vec![motion_json(2.5, 1.0)]);
        input.flush_motion(|v, _| out.push(v));
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn a_coalesced_motion_event_keeps_its_first_arrival() {
        let (t0, t1) = (
            Instant::now(),
            Instant::now() + std::time::Duration::from_millis(5),
        );
        let mut input = HostInput::default();
        input.motion(1.0, 0.0, Some(t0));
        input.motion(1.0, 0.0, Some(t1));
        let mut out = Vec::new();
        input.flush_motion(|v, stamp| out.push((v, stamp)));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1.at, Some(t0));
        input.flush_motion(|v, stamp| out.push((v, stamp)));
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn a_flushed_motion_carries_the_running_total_and_other_events_none() {
        let mut input = HostInput::default();
        input.motion(1.5, 0.0, None);
        input.motion(2.0, -1.0, None);
        assert_eq!(input.motion_total(), [3.5, -1.0], "unflushed counts count");
        let event = WindowEvent::MouseInput {
            device_id: winit::event::DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Left,
        };
        let mut out = Vec::new();
        input.route(&event, None, |_, _| None, |v, s| out.push((v, s)));
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].1.motion_total, Some([3.5, -1.0]));
        assert_eq!(out[1].0, cursor_inside_event(false));
        assert_eq!(out[1].1.motion_total, None);
        assert_eq!(out[2].1.motion_total, None);
        input.motion(0.5, 0.0, None);
        input.flush_motion(|_, s| out.push((Value::Null, s)));
        assert_eq!(out[3].1.motion_total, Some([4.0, -1.0]));
    }

    #[test]
    fn flush_without_motion_emits_nothing() {
        let mut out = Vec::new();
        HostInput::default().flush_motion(|v, _| out.push(v));
        assert!(out.is_empty());
    }

    #[test]
    fn motion_precedes_a_routed_click() {
        let mut input = HostInput::default();
        input.motion(3.0, 0.0, None);
        let event = WindowEvent::MouseInput {
            device_id: winit::event::DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Left,
        };
        let mut out = Vec::new();
        input.route(&event, None, |_, _| None, |v, _| out.push(v));
        assert_eq!(
            out,
            vec![
                motion_json(3.0, 0.0),
                cursor_inside_event(false),
                serde_json::json!({"kind": "mouse_down", "button": "left"}),
            ]
        );
    }

    #[test]
    fn route_emits_both_focus_edges_with_releases_before_the_loss() {
        let mut input = held_input();
        let mut out = Vec::new();
        input.route(
            &WindowEvent::Focused(true),
            None,
            |_, _| None,
            |v, _| out.push(v),
        );
        assert_eq!(
            out,
            vec![
                cursor_inside_event(false),
                serde_json::json!({"kind": "focus", "gained": true}),
            ]
        );
        out.clear();
        input.route(
            &WindowEvent::Focused(false),
            None,
            |_, _| None,
            |v, _| out.push(v),
        );
        let mut expected = expected_release();
        expected.push(serde_json::json!({"kind": "focus", "gained": false}));
        assert_eq!(out, expected);
    }

    /// Routes `event` with a cursor that always maps to (1, 2) and returns what it emitted.
    fn routed(input: &mut HostInput, event: WindowEvent) -> Vec<Value> {
        let mut out = Vec::new();
        input.route(&event, None, |_, _| Some([1.0, 2.0]), |v, _| out.push(v));
        out
    }

    fn entered() -> WindowEvent {
        WindowEvent::CursorEntered {
            device_id: winit::event::DeviceId::dummy(),
        }
    }

    fn left() -> WindowEvent {
        WindowEvent::CursorLeft {
            device_id: winit::event::DeviceId::dummy(),
        }
    }

    fn moved() -> WindowEvent {
        WindowEvent::CursorMoved {
            device_id: winit::event::DeviceId::dummy(),
            position: winit::dpi::PhysicalPosition::new(10.0, 20.0),
        }
    }

    // A `KeyEvent` cannot be built outside winit, so a mouse button stands in for "any other
    // event".
    fn pressed() -> WindowEvent {
        WindowEvent::MouseInput {
            device_id: winit::event::DeviceId::dummy(),
            state: ElementState::Pressed,
            button: MouseButton::Left,
        }
    }

    #[test]
    fn the_first_routed_event_reports_the_cursor_outside_once() {
        let mut input = HostInput::default();
        let down = serde_json::json!({"kind": "mouse_down", "button": "left"});
        assert_eq!(
            routed(&mut input, pressed()),
            vec![cursor_inside_event(false), down]
        );
        let released = WindowEvent::MouseInput {
            device_id: winit::event::DeviceId::dummy(),
            state: ElementState::Released,
            button: MouseButton::Left,
        };
        assert_eq!(
            routed(&mut input, released),
            vec![serde_json::json!({"kind": "mouse_up", "button": "left"})]
        );
    }

    #[test]
    fn a_first_move_proves_the_cursor_inside() {
        let mut input = HostInput::default();
        assert_eq!(
            routed(&mut input, WindowEvent::Focused(true)),
            vec![cursor_inside_event(false), focus_event(true)]
        );
        let at = mouse::mouse_move_event([1.0, 2.0]);
        assert_eq!(
            routed(&mut input, moved()),
            vec![cursor_inside_event(true), at.clone()]
        );
        assert_eq!(routed(&mut input, left()), vec![cursor_inside_event(false)]);
        assert_eq!(routed(&mut input, moved()), vec![at]);
    }

    #[test]
    fn route_emits_a_leave_and_an_enter_once_each() {
        let mut input = HostInput::default();
        assert_eq!(
            routed(&mut input, entered()),
            vec![cursor_inside_event(true)]
        );
        assert!(routed(&mut input, entered()).is_empty());
        assert_eq!(routed(&mut input, left()), vec![cursor_inside_event(false)]);
        assert!(routed(&mut input, left()).is_empty());
        assert_eq!(
            routed(&mut input, entered()),
            vec![cursor_inside_event(true)]
        );
    }

    #[test]
    fn focus_changes_never_send_presence() {
        let mut input = held_input();
        routed(&mut input, entered());
        routed(&mut input, left());
        let mut expected = expected_release();
        expected.push(focus_event(false));
        assert_eq!(routed(&mut input, WindowEvent::Focused(false)), expected);
        assert_eq!(
            routed(&mut input, WindowEvent::Focused(true)),
            vec![focus_event(true)]
        );
        assert_eq!(
            routed(&mut input, entered()),
            vec![cursor_inside_event(true)]
        );
    }

    #[test]
    fn motion_precedes_a_routed_leave() {
        let mut input = HostInput::default();
        routed(&mut input, entered());
        input.motion(3.0, 0.0, None);
        assert_eq!(
            routed(&mut input, left()),
            vec![motion_json(3.0, 0.0), cursor_inside_event(false)]
        );
    }
}
