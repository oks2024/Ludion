//! The pad rules, whatever reads the pads: who is player one, what it holds, promotion, and the
//! `input.inject` events, mirroring `keymap.rs`/`mouse.rs`: hand-built event `Value`s, no dependency
//! on `ludion_sim`. A source (`gilrs_pads.rs`, `apple_pads.rs`) describes pads and turns their input
//! into samples in the engine's names.
//!
//! Only the first connected pad with readable input is forwarded (multi-pad is a settled
//! out-of-scope, `Plan/phase-13-input.md`), and it is announced with `gamepad_connected` and its
//! [`family_name`]. A connected pad with no button or axis the engine can read is reported and never
//! becomes player one: announcing it would switch a keyboard player's prompts to pad glyphs. When
//! player one unplugs, the pad rules release whatever it held (the OS reports no release for an
//! unplugged pad), say `gamepad_disconnected` and promote the next connected, readable pad.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use serde_json::Value;

/// One change on a pad, in the engine's names (`gamepad_axis` / `gamepad_button_*`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PadSample {
    /// An axis level, not yet clamped.
    Axis(&'static str, f32),
    /// A button edge; `true` is down.
    Button(&'static str, bool),
}

/// What the pad rules need to know about a connected pad.
#[derive(Clone)]
pub(crate) struct PadInfo {
    pub name: String,
    /// The engine's pad family name (see [`family_name`]).
    pub family: &'static str,
    pub vendor: Option<u16>,
    pub product: Option<u16>,
    /// Whether any of its buttons or axes can reach the engine.
    pub readable: bool,
}

/// The `input.inject` event `Value` for an axis level, in the Wave 1 pinned shape.
pub(crate) fn axis_value(name: &str, value: f32) -> Value {
    serde_json::json!({
        "kind": "gamepad_axis",
        "axis": name,
        "value_bits": value.to_bits(),
    })
}

/// The `input.inject` event `Value` for a button edge (`kind` is `gamepad_button_down`/`_up`).
fn button_value(kind: &str, name: &str) -> Value {
    serde_json::json!({"kind": kind, "button": name})
}

/// The engine's pad family name for a USB vendor id.
pub fn family_name(vendor: Option<u16>) -> &'static str {
    match vendor {
        Some(0x045E) => "xbox",
        Some(0x054C) => "playstation",
        Some(0x057E) => "nintendo",
        _ => "generic",
    }
}

/// The `input.inject` event `Value` announcing the primary pad.
pub fn connected_value(family: &str) -> Value {
    serde_json::json!({"kind": "gamepad_connected", "family": family})
}

/// The `input.inject` event `Value` for the primary pad leaving.
pub fn disconnected_value() -> Value {
    serde_json::json!({"kind": "gamepad_disconnected"})
}

/// The axes and buttons the primary pad last forwarded as non-neutral, so an unplug (the OS reports
/// no release for what the pad was holding) can neutralise them. Trigger buttons are not tracked: the
/// sim synthesises them from the trigger axis, so zeroing the axis releases them.
#[derive(Default)]
pub(crate) struct PadHeld {
    /// The last forwarded (clamped) value per engine axis name.
    pub(crate) axes: Vec<(&'static str, f32)>,
    /// The buttons forwarded as down, in press order.
    buttons: Vec<&'static str>,
}

impl PadHeld {
    /// The event `Value` for a primary-pad sample, recording what it leaves held.
    pub(crate) fn forward(&mut self, sample: PadSample) -> Value {
        match sample {
            // Driver and platform normalization is not guaranteed exact at the extremes.
            PadSample::Axis(name @ ("left_trigger" | "right_trigger"), value) => {
                self.record_axis(name, value.clamp(0.0, 1.0))
            }
            PadSample::Axis(name, value) => self.record_axis(name, value.clamp(-1.0, 1.0)),
            PadSample::Button(name, true) => {
                if !self.buttons.contains(&name) {
                    self.buttons.push(name);
                }
                button_value("gamepad_button_down", name)
            }
            PadSample::Button(name, false) => {
                self.buttons.retain(|&held| held != name);
                button_value("gamepad_button_up", name)
            }
        }
    }

    /// Records `value` as the axis's last level and returns its event.
    fn record_axis(&mut self, name: &'static str, value: f32) -> Value {
        match self.axes.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = value,
            None => self.axes.push((name, value)),
        }
        axis_value(name, value)
    }

    /// A zero for every axis last forwarded non-zero (fixed vocabulary order), then a `button_up` per
    /// held button in press order; forgets them all.
    pub(crate) fn release(&mut self) -> Vec<Value> {
        const ORDER: [&str; 6] = [
            "left_stick_x",
            "left_stick_y",
            "right_stick_x",
            "right_stick_y",
            "left_trigger",
            "right_trigger",
        ];
        let mut out = Vec::new();
        for name in ORDER {
            if self
                .axes
                .iter()
                .any(|&(axis, value)| axis == name && value != 0.0)
            {
                out.push(axis_value(name, 0.0));
            }
        }
        self.axes.clear();
        out.extend(
            self.buttons
                .drain(..)
                .map(|name| button_value("gamepad_button_up", name)),
        );
        out
    }
}

/// A pad seen since the thread started. A slot is kept for good and updated in place, so promotion
/// follows first-seen order even when a replug reuses an id.
struct Slot<Id> {
    id: Id,
    family: &'static str,
    readable: bool,
    connected: bool,
}

/// The pads and player one among them. Generic over the pad id so tests need no real one.
pub(crate) struct Pads<Id> {
    slots: Vec<Slot<Id>>,
    primary: Option<Id>,
    held: PadHeld,
}

impl<Id> Default for Pads<Id> {
    fn default() -> Self {
        Pads {
            slots: Vec::new(),
            primary: None,
            held: PadHeld::default(),
        }
    }
}

impl<Id: Copy + PartialEq> Pads<Id> {
    /// Player one, if any.
    pub fn primary(&self) -> Option<Id> {
        self.primary
    }

    /// The `gamepad_connected` to send if the pad becomes primary, and the report if it has no input.
    pub fn connect(&mut self, id: Id, info: PadInfo) -> (Option<Value>, Option<Diagnostic>) {
        let slot = Slot {
            id,
            family: info.family,
            readable: info.readable,
            connected: true,
        };
        // A backend may repeat the connection of a pad that never left.
        let was_connected = match self.slots.iter_mut().find(|s| s.id == id) {
            Some(old) => std::mem::replace(old, slot).connected,
            None => {
                self.slots.push(slot);
                false
            }
        };
        let event = (self.primary.is_none() && info.readable).then(|| {
            self.primary = Some(id);
            connected_value(info.family)
        });
        let report = (!info.readable && !was_connected).then(|| no_input_report(&info));
        (event, report)
    }

    /// Empty unless `id` was primary: releases, `gamepad_disconnected`, the promoted pad's
    /// `gamepad_connected`.
    pub fn disconnect(&mut self, id: Id) -> Vec<Value> {
        if let Some(slot) = self.slots.iter_mut().find(|s| s.id == id) {
            slot.connected = false;
        }
        if self.primary != Some(id) {
            return Vec::new();
        }
        let mut events = self.held.release();
        events.push(disconnected_value());
        let next = self.slots.iter().find(|s| s.connected && s.readable);
        self.primary = next.map(|s| s.id);
        events.extend(next.map(|s| connected_value(s.family)));
        events
    }

    /// `None` unless `id` is primary.
    pub fn sample(&mut self, id: Id, sample: PadSample) -> Option<Value> {
        (self.primary == Some(id)).then(|| self.held.forward(sample))
    }

    /// The releases for everything player one holds; it stays player one.
    pub fn release_held(&mut self) -> Vec<Value> {
        self.held.release()
    }
}

fn no_input_report(info: &PadInfo) -> Diagnostic {
    let id = |id: Option<u16>| id.map_or_else(|| "unknown".to_string(), |id| format!("{id:#06x}"));
    Diagnostic::new(
        code::GAMEPAD_WITHOUT_INPUT,
        format!(
            "the gamepad `{}` (vendor {}, product {}) is connected but has no button or axis the \
             engine can read",
            info.name,
            id(info.vendor),
            id(info.product)
        ),
    )
    .with_help(
        "it does not become player one; try Bluetooth instead of USB, or the reverse, or another pad",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zero(name: &str) -> Value {
        axis_value(name, 0.0)
    }

    fn info(vendor: Option<u16>, readable: bool) -> PadInfo {
        PadInfo {
            name: "Some Pad".to_string(),
            family: family_name(vendor),
            vendor,
            product: Some(0x0B12),
            readable,
        }
    }

    /// Pad 2 is a Nintendo pad; any other is generic.
    fn pad(id: i32) -> PadInfo {
        info((id == 2).then_some(0x057E), true)
    }

    fn dead() -> PadInfo {
        info(Some(0x045E), false)
    }

    fn pads(ids: &[i32]) -> Pads<i32> {
        let mut pads = Pads::default();
        for &id in ids {
            pads.connect(id, pad(id));
        }
        pads
    }

    /// Stick X full right, the right trigger at 0.8 and South, held by player one.
    fn hold(pads: &mut Pads<i32>) {
        let primary = pads.primary().unwrap();
        for sample in [
            PadSample::Axis("left_stick_x", 1.0),
            PadSample::Axis("right_trigger", 0.8),
            PadSample::Button("south", true),
        ] {
            pads.sample(primary, sample);
        }
    }

    #[test]
    fn primary_unplug_releases_then_disconnects_then_announces_the_promoted_pad() {
        let mut pads = pads(&[1, 2]);
        hold(&mut pads);
        let out = pads.disconnect(1);
        assert_eq!(
            out,
            vec![
                zero("left_stick_x"),
                zero("right_trigger"),
                serde_json::json!({"kind": "gamepad_button_up", "button": "south"}),
                serde_json::json!({"kind": "gamepad_disconnected"}),
                serde_json::json!({"kind": "gamepad_connected", "family": "nintendo"}),
            ]
        );
        assert_eq!(pads.primary(), Some(2));
        assert!(pads.held.release().is_empty());
    }

    #[test]
    fn a_non_primary_unplug_changes_nothing() {
        let mut pads = pads(&[1, 2]);
        hold(&mut pads);
        assert!(pads.disconnect(2).is_empty());
        assert_eq!(pads.primary(), Some(1));
        assert_eq!(pads.held.release().len(), 3);
    }

    #[test]
    fn promotion_is_none_when_no_pad_is_left() {
        let mut pads = pads(&[1]);
        hold(&mut pads);
        let out = pads.disconnect(1);
        assert_eq!(pads.primary(), None);
        assert_eq!(out.len(), 4);
        assert_eq!(out.last(), Some(&disconnected_value()));
    }

    #[test]
    fn an_axis_returned_to_zero_is_not_resent() {
        let mut pads = pads(&[1]);
        pads.sample(1, PadSample::Axis("left_stick_x", 1.0));
        pads.sample(1, PadSample::Axis("left_stick_x", 0.0));
        assert_eq!(pads.disconnect(1), vec![disconnected_value()]);
    }

    #[test]
    fn the_vendor_id_names_the_family() {
        for (vendor, family) in [
            (Some(0x045E), "xbox"),
            (Some(0x054C), "playstation"),
            (Some(0x057E), "nintendo"),
            (Some(0x046D), "generic"),
            (None, "generic"),
        ] {
            assert_eq!(family_name(vendor), family, "{vendor:?}");
        }
    }

    #[test]
    fn a_released_button_is_not_released_again() {
        let mut held = PadHeld::default();
        held.forward(PadSample::Button("east", true));
        held.forward(PadSample::Button("east", false));
        assert!(held.release().is_empty());
    }

    #[test]
    fn a_trigger_pulled_by_button_change_is_zeroed_on_unplug() {
        let mut pads = pads(&[1]);
        pads.sample(1, PadSample::Axis("left_trigger", 0.6));
        assert_eq!(
            pads.disconnect(1),
            vec![zero("left_trigger"), disconnected_value()]
        );
    }

    #[test]
    fn the_first_readable_pad_is_announced_once() {
        let mut pads = Pads::default();
        let (event, report) = pads.connect(1, pad(1));
        assert_eq!(event, Some(connected_value("generic")));
        assert!(report.is_none());
        for id in [2, 1] {
            let (event, report) = pads.connect(id, pad(id));
            assert!(event.is_none() && report.is_none(), "{id}");
        }
        assert_eq!(pads.primary(), Some(1));
    }

    #[test]
    fn a_readable_pad_takes_over_from_an_unreadable_one_that_came_first() {
        let mut pads = Pads::default();
        let (event, report) = pads.connect(1, dead());
        assert!(event.is_none() && report.is_some());
        let (event, report) = pads.connect(1, dead());
        assert!(event.is_none() && report.is_none());
        let (event, report) = pads.connect(2, pad(2));
        assert_eq!(event, Some(connected_value("nintendo")));
        assert!(report.is_none());
        assert_eq!(pads.primary(), Some(2));
    }

    #[test]
    fn an_unreadable_pad_alone_is_reported_at_each_connection() {
        let mut pads = Pads::default();
        for _ in 0..2 {
            let (event, report) = pads.connect(1, dead());
            assert!(event.is_none());
            assert_eq!(report.unwrap().code, code::GAMEPAD_WITHOUT_INPUT);
            assert_eq!(pads.primary(), None);
            assert!(pads.disconnect(1).is_empty());
        }
    }

    #[test]
    fn promotion_skips_unreadable_pads() {
        let mut pads = pads(&[1]);
        pads.connect(2, dead());
        pads.connect(3, pad(3));
        assert_eq!(pads.disconnect(1).len(), 2);
        assert_eq!(pads.primary(), Some(3));
        assert_eq!(pads.disconnect(3), vec![disconnected_value()]);
        assert_eq!(pads.primary(), None);
    }

    #[test]
    fn promotion_keeps_slot_order_after_a_replug() {
        let mut pads = pads(&[0, 1, 2]);
        pads.disconnect(0);
        assert_eq!(pads.primary(), Some(1));
        pads.connect(0, pad(0));
        pads.disconnect(1);
        assert_eq!(pads.primary(), Some(0));
    }

    #[test]
    fn samples_from_another_pad_are_dropped_and_leave_nothing_held() {
        let mut pads = pads(&[1, 2]);
        assert_eq!(pads.sample(2, PadSample::Button("south", true)), None);
        assert_eq!(pads.sample(2, PadSample::Axis("left_stick_x", 1.0)), None);
        assert_eq!(pads.disconnect(1).len(), 2);
    }

    #[test]
    fn release_held_releases_once_and_keeps_player_one() {
        let mut pads = pads(&[1, 2]);
        hold(&mut pads);
        assert_eq!(pads.release_held().len(), 3);
        assert!(pads.release_held().is_empty());
        assert_eq!(pads.primary(), Some(1));
    }

    #[test]
    fn a_withdrawal_then_a_join_hands_player_one_over() {
        let mut pads = pads(&[1]);
        pads.sample(1, PadSample::Button("south", true));
        let mut out = pads.disconnect(1);
        out.extend(pads.connect(2, pad(2)).0);
        assert_eq!(
            out,
            vec![
                button_value("gamepad_button_up", "south"),
                disconnected_value(),
                connected_value("nintendo"),
            ]
        );
    }

    #[test]
    fn the_report_names_the_pad_and_its_ids() {
        let message = no_input_report(&dead()).message;
        assert!(
            message.contains("`Some Pad` (vendor 0x045e, product 0x0b12)"),
            "{message}"
        );
        let unnamed = PadInfo {
            product: None,
            ..info(None, false)
        };
        let message = no_input_report(&unnamed).message;
        assert!(
            message.contains("(vendor unknown, product unknown)"),
            "{message}"
        );
    }
}
