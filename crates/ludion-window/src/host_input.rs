//! The one device-event → `input.inject` path both native window hosts share: this crate's attach
//! viewer and the `ludion` facade's in-process window. Routing keyboard, mouse, raw motion, focus and
//! cursor presence events through the same code is what makes a session recorded through either
//! window carry the same events.

use std::time::{Duration, Instant};

use ludion_core::cursor::CursorGrab;
use serde_json::Value;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

use crate::keymap::KeyMapper;
use crate::mouse::{self, MouseButtons};

/// How often a host retries a cursor position that had nowhere to land: nothing wakes its loop when
/// the first frame is presented.
const CURSOR_RETRY: Duration = Duration::from_millis(16);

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
    /// An enter, a leave or a routed move has placed the cursor.
    confirmed: bool,
    /// A `mouse_move` has been routed, so the sim knows where the cursor is.
    positioned: bool,
    /// The host places the pointer itself, so the OS's cursor positions are stale.
    soft: bool,
    /// The last enter or leave swallowed under a soft confine was a leave.
    soft_left: bool,
    /// A host-chosen position that had nowhere to land yet.
    pending: Option<[f64; 2]>,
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

    /// While `active`, [`route`](Self::route) ignores the OS's `CursorMoved`, `CursorEntered` and
    /// `CursorLeft`: a confined pointer is inside by definition, and only
    /// [`host_cursor`](Self::host_cursor) places it.
    pub fn soft_cursor(&mut self, active: bool) {
        self.soft = active;
        if active {
            self.soft_left = false;
        } else {
            self.pending = None;
        }
    }

    /// Routes a cursor position the host chose, in window-surface physical pixels, exactly as
    /// [`route`](Self::route) does a `CursorMoved`. A position `map_cursor` cannot place yet is
    /// kept for [`retry_host_cursor`](Self::retry_host_cursor); a newer one replaces it.
    pub fn host_cursor(
        &mut self,
        position: [f64; 2],
        at: Option<Instant>,
        map_cursor: impl FnOnce(f32, f32) -> Option<[f32; 2]>,
        emit: impl FnMut(Value, HostStamp),
    ) {
        let [x, y] = position.map(|v| v as f32);
        let landed = self.cursor_moved([x, y], at, map_cursor, emit);
        self.pending = (!landed).then_some(position);
    }

    /// Routes the position still waiting to land, if any.
    pub fn retry_host_cursor(
        &mut self,
        at: Option<Instant>,
        map_cursor: impl FnOnce(f32, f32) -> Option<[f32; 2]>,
        emit: impl FnMut(Value, HostStamp),
    ) {
        if let Some(position) = self.pending {
            self.host_cursor(position, at, map_cursor, emit);
        }
    }

    /// When to wake for [`retry_host_cursor`](Self::retry_host_cursor); `None` when nothing waits.
    pub fn retry_deadline(&self, now: Instant) -> Option<Instant> {
        self.pending.map(|_| now + CURSOR_RETRY)
    }

    fn cursor_moved(
        &mut self,
        [x, y]: [f32; 2],
        at: Option<Instant>,
        map_cursor: impl FnOnce(f32, f32) -> Option<[f32; 2]>,
        mut emit: impl FnMut(Value, HostStamp),
    ) -> bool {
        self.flush_motion(&mut emit);
        // A move with nowhere to land says nothing: the sim would read a cursor inside at [0, 0].
        let Some(pos) = map_cursor(x, y) else {
            return false;
        };
        self.positioned = true;
        let stamp = HostStamp::arrived(at);
        // A move places the cursor only once: a captured drag keeps moving outside the window.
        if !self.confirmed {
            self.confirmed = true;
            self.report(true, stamp, &mut emit);
        }
        emit(mouse::mouse_move_event(pos), stamp);
        true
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
        if let WindowEvent::CursorMoved { position, .. } = event {
            if !self.soft {
                let spot = [position.x as f32, position.y as f32];
                self.cursor_moved(spot, at, map_cursor, emit);
            }
            return;
        }
        self.flush_motion(&mut emit);
        if self.soft {
            match event {
                WindowEvent::CursorEntered { .. } => {
                    self.soft_left = false;
                    return;
                }
                WindowEvent::CursorLeft { .. } => {
                    self.soft_left = true;
                    return;
                }
                _ => {}
            }
        }
        let stamp = HostStamp::arrived(at);
        // The position cannot be queried, so the cursor is outside until something places it.
        match event {
            WindowEvent::CursorEntered { .. } => {
                self.confirmed = true;
                self.report(true, stamp, &mut emit);
            }
            WindowEvent::CursorLeft { .. } => {
                self.confirmed = true;
                self.report(false, stamp, &mut emit);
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
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(value) = self.button(*button, *state) {
                    emit(value, stamp);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => emit(mouse::mouse_wheel_event(*delta), stamp),
            _ => {}
        }
    }

    /// The host applied `grab`: reports the cursor inside, after any pending motion, like
    /// [`route`](Self::route), when the grab says where it is. A lock centres it and a
    /// [soft](Self::soft_cursor) confine places it. An OS confine does neither, so it says nothing
    /// until a position has arrived. A release straight from a soft confine reports the cursor
    /// outside if it had left.
    pub fn grabbed(
        &mut self,
        grab: CursorGrab,
        at: Option<Instant>,
        mut emit: impl FnMut(Value, HostStamp),
    ) {
        let placed = match grab {
            CursorGrab::Released => false,
            CursorGrab::Locked => true,
            CursorGrab::Confined => self.soft || self.positioned,
        };
        if placed {
            self.flush_motion(&mut emit);
            self.confirmed = true;
            self.report(true, HostStamp::arrived(at), &mut emit);
        }
        // Any other grab places the cursor, so a leave from before it is stale.
        if std::mem::take(&mut self.soft_left) && grab == CursorGrab::Released {
            self.report(false, HostStamp::arrived(at), &mut emit);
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
    use crate::chrome::{HostOp, PointerGrab, SoftConfine};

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
    fn a_grab_proves_the_cursor_inside_once() {
        let mut input = HostInput::default();
        let mut out = routed(&mut input, WindowEvent::Focused(true));
        input.grabbed(CursorGrab::Locked, None, |v, _| out.push(v));
        assert_eq!(
            out,
            vec![
                cursor_inside_event(false),
                focus_event(true),
                cursor_inside_event(true)
            ]
        );
        out.clear();
        input.grabbed(CursorGrab::Locked, None, |v, _| out.push(v));
        assert!(out.is_empty());
    }

    #[test]
    fn a_soft_confined_flick_ends_where_the_pointer_does() {
        let mut input = HostInput::default();
        let mut out = Vec::new();
        let mut soft = soft_confined(&mut input, &mut out);
        out.clear();
        let map = |x, y| Some([x, y]);
        os_move(&mut input, &mut soft, [70.0, 40.0], &mut out);
        os_move(&mut input, &mut soft, [90.0, 40.0], &mut out);
        // The pointer leaves the view, so only device motion reports the rest of the flick.
        input.motion(60.0, 0.0, None);
        soft.motion([60.0, 0.0]);
        input.flush_motion(|v, _| out.push(v));
        if let Some(at) = soft.take_warp() {
            input.host_cursor(at.map(f64::from), None, map, |v, _| out.push(v));
        }
        let moves: Vec<&Value> = out.iter().filter(|v| v["kind"] == "mouse_move").collect();
        assert_eq!(
            moves,
            [[70.0, 40.0], [90.0, 40.0], [99.0, 40.0]]
                .map(mouse::mouse_move_event)
                .iter()
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn an_armed_soft_confine_adds_no_move_on_other_events() {
        let mut input = HostInput::default();
        let mut out = Vec::new();
        let mut soft = soft_confined(&mut input, &mut out);
        out.clear();
        soft.motion([80.0, 0.0]);
        for _ in 0..3 {
            if let Some(at) = soft.take_warp() {
                input.host_cursor(
                    at.map(f64::from),
                    None,
                    |x, y| Some([x, y]),
                    |v, _| out.push(v),
                );
            }
            input.route(&pressed(), None, |_, _| None, |v, _| out.push(v));
        }
        let moves = out.iter().filter(|v| v["kind"] == "mouse_move").count();
        assert_eq!(moves, 1);
    }

    #[test]
    fn a_seed_with_nowhere_to_land_is_routed_once_the_mapping_exists() {
        let mut input = HostInput::default();
        let now = Instant::now();
        let mut out = Vec::new();
        input.soft_cursor(true);
        input.host_cursor([50.0, 40.0], None, |_, _| None, |v, _| out.push(v));
        input.grabbed(CursorGrab::Confined, None, |v, _| out.push(v));
        input.retry_host_cursor(None, |_, _| None, |v, _| out.push(v));
        assert_eq!(out, vec![cursor_inside_event(true)]);
        assert_eq!(input.retry_deadline(now), Some(now + CURSOR_RETRY));

        out.clear();
        input.retry_host_cursor(None, |x, y| Some([x, y]), |v, _| out.push(v));
        assert_eq!(out, vec![mouse::mouse_move_event([50.0, 40.0])]);
        assert_eq!(input.retry_deadline(now), None);
        input.retry_host_cursor(None, |x, y| Some([x, y]), |v, _| out.push(v));
        assert_eq!(out.len(), 1);
    }

    /// A soft confine seeded from nothing in a 100×80 window, as the host applies it.
    fn soft_confined(input: &mut HostInput, out: &mut Vec<Value>) -> SoftConfine {
        let soft = SoftConfine::seeded(None, (100, 80));
        input.soft_cursor(true);
        input.host_cursor(
            soft.position().map(f64::from),
            None,
            |x, y| Some([x, y]),
            |v, _| out.push(v),
        );
        input.grabbed(CursorGrab::Confined, None, |v, _| out.push(v));
        soft
    }

    /// An OS move to `spot` as the host handles it under a soft confine.
    fn os_move(
        input: &mut HostInput,
        soft: &mut SoftConfine,
        spot: [f64; 2],
        out: &mut Vec<Value>,
    ) {
        let map = |x, y| Some([x, y]);
        if let Some(at) = soft.os_moved(spot) {
            input.host_cursor(at, None, map, |v, _| out.push(v));
        }
        let event = WindowEvent::CursorMoved {
            device_id: winit::event::DeviceId::dummy(),
            position: spot.into(),
        };
        input.route(&event, None, map, |v, _| out.push(v));
    }

    #[test]
    fn the_first_os_move_after_a_soft_confine_places_the_next_press() {
        let mut input = HostInput::default();
        let mut out = Vec::new();
        let mut soft = soft_confined(&mut input, &mut out);
        out.clear();
        os_move(&mut input, &mut soft, [10.0, 20.0], &mut out);
        input.route(&pressed(), None, |_, _| None, |v, _| out.push(v));
        assert_eq!(
            out,
            vec![
                mouse::mouse_move_event([10.0, 20.0]),
                serde_json::json!({"kind": "mouse_down", "button": "left"}),
            ]
        );
        assert_eq!(soft.position(), [10, 20]);
        assert_eq!(soft.take_warp(), None);
    }

    #[test]
    fn device_motion_inside_leaves_the_position_to_the_os() {
        let mut input = HostInput::default();
        let mut out = Vec::new();
        let mut soft = soft_confined(&mut input, &mut out);
        soft.motion([1.0, 0.0]);
        assert_eq!(soft.take_warp(), None);
        out.clear();
        os_move(&mut input, &mut soft, [10.0, 20.0], &mut out);
        assert_eq!(out, vec![mouse::mouse_move_event([10.0, 20.0])]);
    }

    #[test]
    fn a_soft_confined_cursor_never_leaves() {
        let mut input = HostInput::default();
        let mut out = Vec::new();
        soft_confined(&mut input, &mut out);
        assert!(routed(&mut input, left()).is_empty());
        assert!(routed(&mut input, entered()).is_empty());
    }

    #[test]
    fn releasing_a_soft_confine_reports_a_pointer_that_had_left() {
        let mut input = HostInput::default();
        let mut out = Vec::new();
        for (events, expected) in [
            (vec![left()], vec![cursor_inside_event(false)]),
            (vec![left(), entered()], vec![]),
        ] {
            soft_confined(&mut input, &mut out);
            for event in events {
                assert!(routed(&mut input, event).is_empty());
            }
            input.soft_cursor(false);
            out.clear();
            input.grabbed(CursorGrab::Released, None, |v, _| out.push(v));
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn a_leave_under_a_soft_confine_does_not_outlive_a_lock() {
        let mut input = HostInput::default();
        let mut out = Vec::new();
        soft_confined(&mut input, &mut out);
        assert!(routed(&mut input, left()).is_empty());
        input.soft_cursor(false);
        input.grabbed(CursorGrab::Locked, None, |v, _| out.push(v));
        out.clear();
        input.grabbed(CursorGrab::Released, None, |v, _| out.push(v));
        assert!(out.is_empty());
    }

    #[test]
    fn a_soft_confined_position_stays_fractional() {
        let mut input = HostInput::default();
        let mut out = Vec::new();
        let mut soft = soft_confined(&mut input, &mut out);
        out.clear();
        os_move(&mut input, &mut soft, [10.25, 20.5], &mut out);
        assert_eq!(out, vec![mouse::mouse_move_event([10.25, 20.5])]);
    }

    #[test]
    fn an_os_confine_reports_nothing_until_a_position_is_known() {
        let mut input = HostInput::default();
        let mut grab = PointerGrab::new(CursorGrab::Confined);
        let mut out = routed(&mut input, WindowEvent::Focused(true));
        grab.start(true);
        input.grabbed(grab.applied(), None, |v, _| out.push(v));
        assert_eq!(out, vec![cursor_inside_event(false), focus_event(true)]);
        // Before the first frame a move has nowhere to land, so the position stays unknown.
        out.clear();
        input.route(&moved(), None, |_, _| None, |v, _| out.push(v));
        input.grabbed(grab.applied(), None, |v, _| out.push(v));
        assert!(out.is_empty());
        assert_eq!(
            routed(&mut input, moved()),
            vec![
                cursor_inside_event(true),
                mouse::mouse_move_event([1.0, 2.0])
            ]
        );

        routed(&mut input, left());
        routed(&mut input, WindowEvent::Focused(false));
        grab.focus(false);
        let mut out = routed(&mut input, WindowEvent::Focused(true));
        let actions = grab.focus(true);
        input.grabbed(grab.applied(), None, |v, _| out.push(v));
        assert_eq!(out, vec![focus_event(true), cursor_inside_event(true)]);
        assert!(
            actions
                .iter()
                .flat_map(|action| action.ops())
                .all(|op| *op != HostOp::Recentre)
        );
    }

    #[test]
    fn a_failed_confine_reports_no_cursor_inside() {
        let mut input = HostInput::default();
        let mut grab = PointerGrab::new(CursorGrab::Confined);
        routed(&mut input, moved());
        routed(&mut input, left());
        grab.start(true);
        grab.confine_failed();
        let mut out = Vec::new();
        input.grabbed(grab.applied(), None, |v, _| out.push(v));
        assert!(out.is_empty());
    }

    #[test]
    fn releasing_the_soft_cursor_drops_a_waiting_position() {
        let mut input = HostInput::default();
        input.soft_cursor(true);
        input.host_cursor([50.0, 40.0], None, |_, _| None, |_, _| {});
        input.soft_cursor(false);
        assert_eq!(input.retry_deadline(Instant::now()), None);
    }

    #[test]
    fn a_host_cursor_routes_like_an_os_move_and_the_os_returns_after_soft() {
        let (mut os, mut host) = (HostInput::default(), HostInput::default());
        let mut placed = Vec::new();
        host.host_cursor(
            [10.0, 20.0],
            None,
            |_, _| Some([1.0, 2.0]),
            |v, _| placed.push(v),
        );
        assert_eq!(placed, routed(&mut os, moved()));
        host.soft_cursor(true);
        assert!(routed(&mut host, moved()).is_empty());
        host.soft_cursor(false);
        assert_eq!(
            routed(&mut host, moved()),
            vec![mouse::mouse_move_event([1.0, 2.0])]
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
