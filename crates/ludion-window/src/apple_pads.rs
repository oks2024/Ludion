//! Pads on Apple, polled through GameController from the pad thread: some USB pads expose only
//! vendor-page HID elements there, which gilrs cannot read.
//!
//! One pad has one source. gilrs keeps the pads GameController does not own ([`owns`]); an owned one
//! is held back ([`HeldBack`]) and only admitted as a gilrs pad while GameController lists nothing.
//!
//! GameController delivers nothing in the background, so a [`Reader`] starts over after a focus loss
//! and trusts a button or trigger again only once it has seen it released.
//!
//! Every `Retained` here is `!Send`: [`ApplePads`] is built and used on the pad thread only, and each
//! entry point runs in its own autorelease pool because a background thread has none.
// The objc2 FFI is unsafe; the rest of the crate stays `deny(unsafe_code)`.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::time::Duration;

use gilrs::GamepadId;
use objc2::rc::{Retained, autoreleasepool};
use objc2::{ClassType, msg_send};
use objc2_core_foundation::{CFNumber, CFString};
use objc2_game_controller::{GCController, GCDevice, GCExtendedGamepad};
use objc2_io_kit::{IOHIDDevice, IOHIDManager};

use crate::PadId;
use crate::gamepad::{PadInfo, PadSample};

/// GameController is read at most this often.
const POLL: Duration = Duration::from_millis(4);
/// How long a new [`Reader`] only takes its baseline: after focus returns GameController shows a
/// neutral pad for some milliseconds before the held state arrives.
const SETTLE: Duration = Duration::from_millis(100);
/// How long GameController must list no pad before a held-back one is admitted.
const ADMIT_AFTER: Duration = Duration::from_secs(5);
/// gilrs's default dead zone, applied to the raw readings so both sources feel the same.
const DEAD_ZONE: f32 = 0.1;

/// In [`Reading::sticks`] order.
const STICKS: [&str; 4] = [
    "left_stick_x",
    "left_stick_y",
    "right_stick_x",
    "right_stick_y",
];
/// In [`Reading::triggers`] order.
const TRIGGERS: [&str; 2] = ["left_trigger", "right_trigger"];
/// In [`Reading::buttons`] order.
const BUTTONS: [&str; 14] = [
    "south",
    "east",
    "west",
    "north",
    "left_shoulder",
    "right_shoulder",
    "start",
    "select",
    "left_stick",
    "right_stick",
    "dpad_up",
    "dpad_down",
    "dpad_left",
    "dpad_right",
];

/// One raw look at a pad; +Y is up.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Reading {
    sticks: [f32; 4],
    triggers: [f32; 2],
    buttons: [bool; 14],
}

/// Scales a stick (or, with `y` zero, a trigger) from the edge of the dead zone, never to `-0.0`.
fn dead_zone(x: f32, y: f32) -> (f32, f32) {
    let magnitude = x.hypot(y).min(1.0);
    if magnitude <= DEAD_ZONE {
        return (0.0, 0.0);
    }
    let scale = (magnitude - DEAD_ZONE) / (1.0 - DEAD_ZONE) / magnitude;
    (x * scale + 0.0, y * scale + 0.0)
}

/// Records `value` and returns it when it is news. A control with a `rest` position stays unknown
/// until it is seen there, so one held since before the baseline says nothing.
fn news<T: Copy + PartialEq>(last: &mut Option<T>, value: T, rest: Option<T>) -> Option<T> {
    if last.is_none() && rest.is_some_and(|rest| rest != value) {
        return None;
    }
    let before = last.replace(value);
    before.filter(|&before| before != value).map(|_| value)
}

/// Turns successive readings into samples: dead zone, change detection, the baseline rule. A new one
/// takes the readings of its first [`SETTLE`] as the baseline, each replacing the one before.
#[derive(Default)]
struct Reader {
    /// When the first reading was taken.
    since: Option<Duration>,
    sticks: [Option<f32>; 4],
    triggers: [Option<f32>; 2],
    buttons: [Option<bool>; 14],
}

impl Reader {
    /// Sticks, then triggers, then buttons.
    fn step(&mut self, now: Duration, reading: &Reading) -> Vec<PadSample> {
        let since = *self.since.get_or_insert(now);
        if now.saturating_sub(since) < SETTLE {
            // With nothing recorded, the loops below only take the baseline.
            self.sticks = [None; 4];
            self.triggers = [None; 2];
            self.buttons = [None; 14];
        }
        let mut out = Vec::new();
        let [left_x, left_y, right_x, right_y] = reading.sticks;
        let (left_x, left_y) = dead_zone(left_x, left_y);
        let (right_x, right_y) = dead_zone(right_x, right_y);
        let sticks = [left_x, left_y, right_x, right_y];
        for ((last, value), name) in self.sticks.iter_mut().zip(sticks).zip(STICKS) {
            out.extend(news(last, value, None).map(|value| PadSample::Axis(name, value)));
        }
        let triggers = reading.triggers.map(|value| dead_zone(value, 0.0).0);
        for ((last, value), name) in self.triggers.iter_mut().zip(triggers).zip(TRIGGERS) {
            out.extend(news(last, value, Some(0.0)).map(|value| PadSample::Axis(name, value)));
        }
        for ((last, down), name) in self.buttons.iter_mut().zip(reading.buttons).zip(BUTTONS) {
            out.extend(news(last, down, Some(false)).map(|down| PadSample::Button(name, down)));
        }
        out
    }
}

struct Held<Id> {
    id: Id,
    info: PadInfo,
    arrived: Duration,
    admitted: bool,
}

/// The gilrs pads GameController owns. Generic over the id so tests need no real one.
struct HeldBack<Id> {
    pads: Vec<Held<Id>>,
    /// Since when GameController has listed no pad.
    empty_since: Option<Duration>,
}

impl<Id> Default for HeldBack<Id> {
    fn default() -> Self {
        HeldBack {
            pads: Vec::new(),
            empty_since: None,
        }
    }
}

impl<Id: Copy + PartialEq> HeldBack<Id> {
    fn hold(&mut self, id: Id, info: PadInfo, now: Duration) {
        match self.pads.iter_mut().find(|pad| pad.id == id) {
            Some(pad) => pad.info = info,
            None => self.pads.push(Held {
                id,
                info,
                arrived: now,
                admitted: false,
            }),
        }
    }

    fn forget(&mut self, id: Id) {
        self.pads.retain(|pad| pad.id != id);
    }

    /// The pads to admit and the admitted ones to withdraw, given whether GameController lists any.
    fn step(&mut self, now: Duration, listed: bool) -> (Vec<(Id, PadInfo)>, Vec<Id>) {
        let (mut admit, mut withdraw) = (Vec::new(), Vec::new());
        if listed {
            self.empty_since = None;
            for pad in self.pads.iter_mut().filter(|pad| pad.admitted) {
                pad.admitted = false;
                withdraw.push(pad.id);
            }
        } else {
            let empty_since = *self.empty_since.get_or_insert(now);
            for pad in self.pads.iter_mut().filter(|pad| !pad.admitted) {
                if now.saturating_sub(pad.arrived.max(empty_since)) >= ADMIT_AFTER {
                    pad.admitted = true;
                    admit.push((pad.id, pad.info.clone()));
                }
            }
        }
        (admit, withdraw)
    }
}

/// The engine's pad family name for a `productCategory`.
fn family(category: &str) -> &'static str {
    let has = |part| category.contains(part);
    if has("Xbox") {
        "xbox"
    } else if has("DualShock") || has("DualSense") {
        "playstation"
    } else if has("Switch") || has("Joy-Con") {
        "nintendo"
    } else {
        "generic"
    }
}

fn int_property(device: &IOHIDDevice, key: &str) -> Option<i64> {
    let value = device.property(&CFString::from_str(key))?;
    value.downcast_ref::<CFNumber>()?.as_i64()
}

fn supports(device: &IOHIDDevice) -> bool {
    // SAFETY: `+[GCController supportsHIDDevice:]` takes an IOHIDDeviceRef and returns BOOL;
    // objc2-game-controller does not bind it. macOS has the selector, iOS does not, and only a gilrs
    // pad's arrival gets here, which iOS never has.
    unsafe { msg_send![GCController::class(), supportsHIDDevice: device] }
}

/// Whether GameController handles the pads of this model. gilrs gives ids and no HID device,
/// GameController gives no ids, so ownership is asked per model. A device that is not found is not
/// owned, so a working pad is never lost.
pub(crate) fn owns(vendor: Option<u16>, product: Option<u16>) -> bool {
    let (Some(vendor), Some(product)) = (vendor, product) else {
        return false;
    };
    autoreleasepool(|_| {
        // Listing needs no open manager.
        let manager = IOHIDManager::new(None, 0);
        // SAFETY: no matching dictionary, so no key or value types to get wrong: every device.
        unsafe { manager.set_device_matching(None) };
        let Some(devices) = manager.devices() else {
            return false;
        };
        let mut pointers = vec![std::ptr::null::<c_void>(); devices.count() as usize];
        // SAFETY: the buffer holds exactly as many pointers as the set.
        unsafe { devices.values(pointers.as_mut_ptr()) };
        pointers.into_iter().any(|pointer| {
            // SAFETY: the set of `IOHIDManagerCopyDevices` holds live `IOHIDDeviceRef`s, and
            // `devices` outlives the borrow.
            let device: &IOHIDDevice = unsafe { &*pointer.cast() };
            int_property(device, "VendorID") == Some(i64::from(vendor))
                && int_property(device, "ProductID") == Some(i64::from(product))
                && supports(device)
        })
    })
}

fn describe(controller: &GCController) -> PadInfo {
    // SAFETY: plain getters on a live controller.
    let (category, vendor_name) =
        unsafe { (controller.productCategory(), controller.vendorName()) };
    PadInfo {
        family: family(&category.to_string()),
        name: vendor_name.unwrap_or(category).to_string(),
        vendor: None,
        product: None,
        readable: true,
    }
}

/// Home is not mapped; a missing optional element reads as released.
fn read(pad: &GCExtendedGamepad) -> Reading {
    // SAFETY: plain getters on a live profile and its elements.
    unsafe {
        let (left, right, dpad) = (pad.leftThumbstick(), pad.rightThumbstick(), pad.dpad());
        Reading {
            sticks: [
                left.xAxis().value(),
                left.yAxis().value(),
                right.xAxis().value(),
                right.yAxis().value(),
            ],
            triggers: [pad.leftTrigger().value(), pad.rightTrigger().value()],
            buttons: [
                pad.buttonA().isPressed(),
                pad.buttonB().isPressed(),
                pad.buttonX().isPressed(),
                pad.buttonY().isPressed(),
                pad.leftShoulder().isPressed(),
                pad.rightShoulder().isPressed(),
                pad.buttonMenu().isPressed(),
                pad.buttonOptions().is_some_and(|b| b.isPressed()),
                pad.leftThumbstickButton().is_some_and(|b| b.isPressed()),
                pad.rightThumbstickButton().is_some_and(|b| b.isPressed()),
                dpad.up().isPressed(),
                dpad.down().isPressed(),
                dpad.left().isPressed(),
                dpad.right().isPressed(),
            ],
        }
    }
}

/// What a poll found, for the pad thread to apply in order.
pub(crate) enum Change {
    Join(PadId, PadInfo),
    Leave(PadId),
    /// From player one.
    Sample(PadSample),
}

/// GameController's side of the pad thread.
#[derive(Default)]
pub(crate) struct ApplePads {
    /// The listed controllers with their numbers. Retained, so an address is never reused.
    known: Vec<(u32, Retained<GCController>)>,
    next: u32,
    held: HeldBack<GamepadId>,
    reader: Reader,
    /// The player one `reader` follows.
    read_of: Option<PadId>,
    polled: Option<Duration>,
}

impl ApplePads {
    /// Holds back a gilrs pad that GameController owns.
    pub(crate) fn hold(&mut self, id: GamepadId, info: PadInfo, now: Duration) {
        self.held.hold(id, info, now);
    }

    /// Drops a held-back pad that gilrs lost.
    pub(crate) fn forget(&mut self, id: GamepadId) {
        self.held.forget(id);
    }

    /// The listed controller with this number.
    #[cfg(feature = "apple-rumble")]
    pub(crate) fn controller(&self, number: u32) -> Option<&GCController> {
        let (_, controller) = self.known.iter().find(|(n, _)| *n == number)?;
        Some(controller)
    }

    /// Leaves, withdrawals, joins, admissions, then the samples of an Apple `primary` when `focused`.
    pub(crate) fn poll(
        &mut self,
        now: Duration,
        focused: bool,
        primary: Option<PadId>,
    ) -> Vec<Change> {
        if !focused || primary != self.read_of {
            self.reader = Reader::default();
            self.read_of = primary;
        }
        if self.polled.is_some_and(|at| now.saturating_sub(at) < POLL) {
            return Vec::new();
        }
        self.polled = Some(now);
        autoreleasepool(|_| {
            // SAFETY: a snapshot of the connected controllers.
            let mut listed = unsafe { GCController::controllers() }.to_vec();
            // SAFETY: a plain getter.
            listed.retain(|controller| unsafe { controller.extendedGamepad() }.is_some());
            let mut changes = Vec::new();
            self.known.retain(|(number, known)| {
                let here = listed.iter().any(|c| std::ptr::eq(&**c, &**known));
                if !here {
                    changes.push(Change::Leave(PadId::Apple(*number)));
                }
                here
            });
            let mut joins = Vec::new();
            for controller in listed {
                let known = self
                    .known
                    .iter()
                    .any(|(_, c)| std::ptr::eq(&**c, &*controller));
                if !known {
                    joins.push(Change::Join(PadId::Apple(self.next), describe(&controller)));
                    self.known.push((self.next, controller));
                    self.next = self.next.wrapping_add(1);
                }
            }
            let (admit, withdraw) = self.held.step(now, !self.known.is_empty());
            changes.extend(
                withdraw
                    .into_iter()
                    .map(|id| Change::Leave(PadId::Gilrs(id))),
            );
            changes.extend(joins);
            changes.extend(
                admit
                    .into_iter()
                    .map(|(id, info)| Change::Join(PadId::Gilrs(id), info)),
            );
            if focused
                && let Some(PadId::Apple(primary)) = primary
                && let Some((_, controller)) = self.known.iter().find(|(n, _)| *n == primary)
                // SAFETY: a plain getter.
                && let Some(pad) = unsafe { controller.extendedGamepad() }
            {
                let samples = self.reader.step(now, &read(&pad));
                changes.extend(samples.into_iter().map(Change::Sample));
            }
            changes
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn rest() -> Reading {
        Reading::default()
    }

    /// A reader whose baseline was a pad at rest.
    fn reader() -> Reader {
        let mut reader = Reader::default();
        assert!(reader.step(at(0), &rest()).is_empty());
        reader
    }

    fn button(index: usize) -> Reading {
        let mut reading = rest();
        reading.buttons[index] = true;
        reading
    }

    fn stick(index: usize, value: f32) -> Reading {
        let mut reading = rest();
        reading.sticks[index] = value;
        reading
    }

    fn trigger(index: usize, value: f32) -> Reading {
        let mut reading = rest();
        reading.triggers[index] = value;
        reading
    }

    #[test]
    fn each_button_sends_its_name_down_then_up() {
        for (index, name) in [
            "south",
            "east",
            "west",
            "north",
            "left_shoulder",
            "right_shoulder",
            "start",
            "select",
            "left_stick",
            "right_stick",
            "dpad_up",
            "dpad_down",
            "dpad_left",
            "dpad_right",
        ]
        .into_iter()
        .enumerate()
        {
            let mut reader = reader();
            assert_eq!(
                reader.step(SETTLE, &button(index)),
                vec![PadSample::Button(name, true)]
            );
            assert_eq!(
                reader.step(SETTLE, &rest()),
                vec![PadSample::Button(name, false)]
            );
        }
    }

    #[test]
    fn each_axis_sends_its_name_and_sign() {
        for (index, name) in [
            "left_stick_x",
            "left_stick_y",
            "right_stick_x",
            "right_stick_y",
        ]
        .into_iter()
        .enumerate()
        {
            for value in [1.0, -1.0] {
                assert_eq!(
                    reader().step(SETTLE, &stick(index, value)),
                    vec![PadSample::Axis(name, value)]
                );
            }
        }
        for (index, name) in ["left_trigger", "right_trigger"].into_iter().enumerate() {
            assert_eq!(
                reader().step(SETTLE, &trigger(index, 1.0)),
                vec![PadSample::Axis(name, 1.0)]
            );
        }
    }

    #[test]
    fn the_dead_zone_is_radial_rescaled_and_never_negative_zero() {
        assert_eq!(dead_zone(0.1, 0.0), (0.0, 0.0));
        assert_eq!(dead_zone(0.07, -0.07), (0.0, 0.0));
        let (x, y) = dead_zone(0.55, -0.0);
        assert!((x - 0.5).abs() < 1e-6, "{x}");
        assert_eq!(y.to_bits(), 0.0_f32.to_bits());
        let (x, y) = dead_zone(-0.0, -0.0);
        assert_eq!((x.to_bits(), y.to_bits()), (0, 0));
        // Each half is under the zone, the stick as a whole is not.
        let (x, y) = dead_zone(0.08, 0.08);
        assert!(x > 0.0 && y > 0.0);
        assert_eq!(reader().step(SETTLE, &stick(0, 0.09)), Vec::new());
        assert_eq!(reader().step(SETTLE, &trigger(0, 0.1)), Vec::new());
    }

    #[test]
    fn an_unchanged_reading_sends_nothing() {
        let mut reader = reader();
        let mut reading = button(0);
        reading.sticks[1] = 0.6;
        reading.triggers[1] = 0.4;
        assert_eq!(reader.step(SETTLE, &reading).len(), 3);
        assert!(reader.step(SETTLE, &reading).is_empty());
    }

    #[test]
    fn a_control_held_at_the_baseline_waits_for_its_release() {
        let mut held = button(0);
        held.triggers[0] = 0.8;
        held.sticks[0] = 1.0;
        let mut reader = Reader::default();
        assert!(reader.step(at(0), &held).is_empty());
        assert!(reader.step(SETTLE, &held).is_empty());
        let mut moved = held;
        moved.triggers[0] = 0.5;
        assert!(reader.step(SETTLE, &moved).is_empty());
        // The stick is unchanged, so its release is its first news.
        assert_eq!(
            reader.step(SETTLE, &rest()),
            vec![PadSample::Axis("left_stick_x", 0.0)]
        );
        assert_eq!(
            reader.step(SETTLE, &held),
            vec![
                PadSample::Axis("left_stick_x", 1.0),
                PadSample::Axis("left_trigger", dead_zone(0.8, 0.0).0),
                PadSample::Button("south", true),
            ]
        );
    }

    #[test]
    fn a_press_within_the_settle_time_waits_for_its_release() {
        let mut held = button(0);
        held.triggers[0] = 0.8;
        let mut reader = reader();
        assert!(reader.step(at(17), &held).is_empty());
        assert!(reader.step(SETTLE, &held).is_empty());
        assert!(reader.step(SETTLE, &rest()).is_empty());
        assert_eq!(
            reader.step(SETTLE, &held),
            vec![
                PadSample::Axis("left_trigger", dead_zone(0.8, 0.0).0),
                PadSample::Button("south", true),
            ]
        );
    }

    #[test]
    fn a_stick_deflected_within_the_settle_time_sends_its_next_change() {
        let mut reader = reader();
        assert!(reader.step(at(17), &stick(0, 1.0)).is_empty());
        assert!(reader.step(SETTLE, &stick(0, 1.0)).is_empty());
        assert_eq!(
            reader.step(SETTLE, &rest()),
            vec![PadSample::Axis("left_stick_x", 0.0)]
        );
    }

    #[test]
    fn a_press_after_a_release_within_the_settle_time_counts() {
        let mut reader = Reader::default();
        assert!(reader.step(at(0), &button(0)).is_empty());
        assert!(reader.step(at(50), &rest()).is_empty());
        assert_eq!(
            reader.step(SETTLE, &button(0)),
            vec![PadSample::Button("south", true)]
        );
    }

    #[test]
    fn the_settle_time_ends_at_exactly_its_length() {
        assert_eq!(
            reader().step(SETTLE, &button(0)),
            vec![PadSample::Button("south", true)]
        );
    }

    #[test]
    fn a_replaced_reader_settles_again() {
        let mut reader = reader();
        assert_eq!(reader.step(SETTLE, &button(0)).len(), 1);
        reader = Reader::default();
        // The settle time runs from the first reading, whenever that is.
        assert!(reader.step(at(1_000), &rest()).is_empty());
        assert!(reader.step(at(1_099), &button(0)).is_empty());
        assert!(reader.step(at(1_100), &button(0)).is_empty());
    }

    fn info() -> PadInfo {
        PadInfo {
            name: "Some Pad".to_string(),
            family: "generic",
            vendor: Some(1),
            product: Some(2),
            readable: true,
        }
    }

    /// The ids admitted and withdrawn at `ms`.
    fn step(held: &mut HeldBack<i32>, ms: u64, listed: bool) -> (Vec<i32>, Vec<i32>) {
        let (admit, withdraw) = held.step(at(ms), listed);
        (admit.into_iter().map(|(id, _)| id).collect(), withdraw)
    }

    const NOTHING: (Vec<i32>, Vec<i32>) = (Vec::new(), Vec::new());

    #[test]
    fn a_held_pad_waits_and_is_never_admitted_while_one_is_listed() {
        let mut held = HeldBack::default();
        held.hold(1, info(), at(0));
        assert_eq!(step(&mut held, 0, false), NOTHING);
        for ms in [100, 6_000, 60_000] {
            assert_eq!(step(&mut held, ms, true), NOTHING);
        }
    }

    #[test]
    fn a_held_pad_is_admitted_at_five_seconds_and_withdrawn_when_one_is_listed() {
        let mut held = HeldBack::default();
        assert_eq!(step(&mut held, 0, false), NOTHING);
        held.hold(1, info(), at(2_000));
        assert_eq!(step(&mut held, 6_999, false), NOTHING);
        assert_eq!(step(&mut held, 7_000, false), (vec![1], Vec::new()));
        assert_eq!(step(&mut held, 8_000, false), NOTHING);
        assert_eq!(step(&mut held, 9_000, true), (Vec::new(), vec![1]));
        assert_eq!(step(&mut held, 9_100, true), NOTHING);
    }

    #[test]
    fn the_wait_restarts_when_the_list_empties() {
        let mut held = HeldBack::default();
        held.hold(1, info(), at(0));
        assert_eq!(step(&mut held, 0, false), NOTHING);
        assert_eq!(step(&mut held, 3_000, true), NOTHING);
        assert_eq!(step(&mut held, 4_000, false), NOTHING);
        assert_eq!(step(&mut held, 8_999, false), NOTHING);
        assert_eq!(step(&mut held, 9_000, false), (vec![1], Vec::new()));
    }

    #[test]
    fn a_forgotten_pad_never_comes_back() {
        let mut held = HeldBack::default();
        held.hold(1, info(), at(0));
        assert_eq!(step(&mut held, 0, false), NOTHING);
        held.forget(1);
        assert_eq!(step(&mut held, 10_000, false), NOTHING);
        assert_eq!(step(&mut held, 11_000, true), NOTHING);
    }

    /// A controller object with no hardware behind it, whose elements can be set.
    fn detached() -> Retained<GCController> {
        // SAFETY: a class factory with no arguments.
        unsafe { GCController::controllerWithExtendedGamepad() }
    }

    #[test]
    fn a_controller_is_described_as_a_readable_pad() {
        autoreleasepool(|_| {
            let info = describe(&detached());
            assert!(info.readable);
            assert!(!info.name.is_empty());
        });
    }

    /// `set` moves an element to the given level; only `expected` may show it, and 0 undoes it.
    fn moves(pad: &GCExtendedGamepad, set: impl Fn(f32), level: f32, expected: Reading) {
        set(level);
        assert_eq!(read(pad), expected);
        set(0.0);
        assert_eq!(read(pad), rest());
    }

    #[test]
    fn each_element_is_read_into_its_own_entry() {
        autoreleasepool(|_| {
            let controller = detached();
            // SAFETY: plain getters on a live controller and its profile.
            let (pad, buttons, triggers, sticks, dpad) = unsafe {
                let pad = controller.extendedGamepad().expect("an extended gamepad");
                // In `BUTTONS` order, up to the d-pad.
                let buttons = [
                    Some(pad.buttonA()),
                    Some(pad.buttonB()),
                    Some(pad.buttonX()),
                    Some(pad.buttonY()),
                    Some(pad.leftShoulder()),
                    Some(pad.rightShoulder()),
                    Some(pad.buttonMenu()),
                    pad.buttonOptions(),
                    pad.leftThumbstickButton(),
                    pad.rightThumbstickButton(),
                ];
                let triggers = [pad.leftTrigger(), pad.rightTrigger()];
                let sticks = [pad.leftThumbstick(), pad.rightThumbstick()];
                let dpad = pad.dpad();
                (pad, buttons, triggers, sticks, dpad)
            };
            assert_eq!(read(&pad), rest());
            for (index, element) in buttons.iter().enumerate() {
                let Some(element) = element else {
                    eprintln!("no `{}` on a detached controller", BUTTONS[index]);
                    continue;
                };
                // SAFETY: a plain setter on a live element.
                let set = |value| unsafe { element.setValue(value) };
                moves(&pad, set, 1.0, button(index));
            }
            for (index, element) in triggers.iter().enumerate() {
                // SAFETY: a plain setter on a live element.
                let set = |value| unsafe { element.setValue(value) };
                moves(&pad, set, 1.0, trigger(index, 1.0));
            }
            for (index, element) in sticks.iter().enumerate() {
                for level in [1.0, -1.0] {
                    // SAFETY: a plain setter on a live element, here and below.
                    let x = |value| unsafe { element.setValueForXAxis_yAxis(value, 0.0) };
                    moves(&pad, x, level, stick(2 * index, level));
                    let y = |value| unsafe { element.setValueForXAxis_yAxis(0.0, value) };
                    moves(&pad, y, level, stick(2 * index + 1, level));
                }
            }
            // Up, down, left, right: the last four of `BUTTONS`.
            for (index, (x, y)) in [(0.0, 1.0), (0.0, -1.0), (-1.0, 0.0), (1.0, 0.0)]
                .into_iter()
                .enumerate()
            {
                // SAFETY: a plain setter on a live element.
                let set = |value| unsafe { dpad.setValueForXAxis_yAxis(x * value, y * value) };
                moves(&pad, set, 1.0, button(10 + index));
            }
        });
    }

    #[test]
    fn the_system_calls_run_without_a_pad() {
        assert!(!owns(Some(0xffff), Some(0xffff)));
        // A pad may be plugged into the machine, so the changes are not looked at.
        ApplePads::default().poll(Duration::ZERO, false, None);
    }

    #[test]
    fn the_product_category_names_the_family() {
        for (category, expected) in [
            ("Xbox One", "xbox"),
            ("DualShock 4", "playstation"),
            ("DualSense", "playstation"),
            ("Switch Pro Controller", "nintendo"),
            ("Nintendo Joy-Con (L/R)", "nintendo"),
            ("MFi", "generic"),
        ] {
            assert_eq!(family(category), expected, "{category}");
        }
    }
}
