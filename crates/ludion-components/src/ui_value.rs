//! [`UiValue`], a number a UI control adjusts in steps, and the arithmetic on it that every input
//! path shares.
//!
//! The legal values are `min`, then `min + k * step` up to `max`, then `max`. Where `min` and `step`
//! are short decimals the positions are counted in integers and divided once, so ten steps of `0.1`
//! read exactly `0.0, 0.1, .. 1.0` on every platform, never an accumulated sum.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::number::engine_number;
use ludion_ecs::SemanticValidate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A number a UI control adjusts: a volume, a count, a ratio. It sits beside a `UiGroup`; without
/// one it has no effect (`L1617`).
///
/// The legal values are `min`, `min + step`, `min + 2 * step`, and so on up to `max`, which is legal
/// even when the last step is shorter; a grid point within a thousandth of a step of `max` is `max`.
/// The control is locked while `min >= max`: stepping leaves `value` alone. A `value` off the grid
/// but inside the range is kept as written until a step moves it. One outside the range is not kept:
/// both UI steps (`ui_focus_step`, `ui_pointer_step`) clamp it on their next call. A step method
/// returns the new value and writes nothing; the caller decides to store it. In a range of more than
/// 2^53 steps, one press may jump to an end.
///
/// ```yaml
/// components:
///   UiGroup:
///     anchor: top_left
///     offset:
///       - 24.0
///       - 24.0
///     size:
///       - 320.0
///       - 40.0
///   UiValue:
///     min: 0.0
///     max: 1.0
///     step: 0.1
///     big_step: 0.5
///     value: 0.7
/// ```
///
/// ```
/// use ludion_components::UiValue;
///
/// let mut volume = UiValue { max: 1.0, step: 0.1, ..UiValue::default() };
/// for _ in 0..3 {
///     volume.value = volume.stepped(1);
/// }
/// assert_eq!(volume.value, 0.3); // not 0.30000000000000004
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct UiValue {
    /// The lowest legal value, finite (default `0`).
    #[serde(default)]
    pub min: f64,
    /// The highest legal value, finite; at or below `min` the control is locked (default `100`).
    #[serde(default = "default_max")]
    pub max: f64,
    /// Distance between legal values, finite and above 0 (default `1`).
    #[serde(default = "default_step")]
    pub step: f64,
    /// Distance of a big step, above 0 and a whole multiple of `step` (default: 10 steps).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub big_step: Option<f64>,
    /// The current value, finite; it may be off the grid or outside the range (default `0`).
    #[serde(default)]
    pub value: f64,
    /// `false` asks the callers that take input to leave the value alone; the arithmetic ignores it
    /// (default `true`).
    #[serde(default = "default_enabled", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Steps one mouse wheel notch moves the value while the pointer is over the control, unless a
    /// scroller is under it; `0` leaves the wheel alone (default `0`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub wheel_steps: u32,
}

fn default_max() -> f64 {
    100.0
}

fn default_step() -> f64 {
    1.0
}

fn default_enabled() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

impl Default for UiValue {
    fn default() -> Self {
        UiValue {
            min: 0.0,
            max: default_max(),
            step: default_step(),
            big_step: None,
            value: 0.0,
            enabled: default_enabled(),
            wheel_steps: 0,
        }
    }
}

impl UiValue {
    /// Whether no step can move the value: `min`, `max` or `step` is not finite, `step` is not above
    /// 0, or `min >= max`.
    pub fn is_locked(&self) -> bool {
        !(self.min.is_finite()
            && self.max.is_finite()
            && self.step.is_finite()
            && self.step > 0.0
            && self.min < self.max)
    }

    /// `v` held inside the range, never snapped to the grid. `min > max` gives `min`, as does a NaN
    /// `v`; bounds that leave no finite result give `0`. A zero result is `+0.0`.
    pub fn clamped(&self, v: f64) -> f64 {
        let v = if v.is_nan() { self.min } else { v };
        // Not `f64::clamp`, which panics on crossed or NaN bounds.
        let held = v.min(self.max).max(self.min);
        // The sign of a zero from `min`/`max` differs between platforms; `+ 0.0` makes it positive.
        if held.is_finite() { held + 0.0 } else { 0.0 }
    }

    /// The value `steps` legal positions above `value` (below, when negative), stopping at the ends.
    /// A `value` within a thousandth of a step of a legal one counts as standing on it. A locked
    /// control or `0` steps returns `value`; a NaN `value` returns `min`.
    pub fn stepped(&self, steps: i64) -> f64 {
        let Some(grid) = Grid::of(self) else {
            return self.value;
        };
        if steps == 0 {
            return self.value;
        }
        if self.value.is_nan() {
            return grid.min;
        }
        grid.step_from(grid.standing(self.value), steps)
    }

    /// [`stepped`](Self::stepped) by big steps: `big_step` in whole steps (at least one), or 10
    /// steps when absent.
    pub fn big_stepped(&self, steps: i64) -> f64 {
        if self.is_locked() {
            return self.value;
        }
        let per = match self.big_step {
            None => DEFAULT_BIG_STEPS,
            Some(big) => {
                let count = (big / self.step).round();
                if count.is_finite() && count >= 1.0 {
                    count as i64
                } else {
                    1
                }
            }
        };
        self.stepped(steps.saturating_mul(per))
    }

    /// The legal value nearest to the fraction `t` of the way from `min` to `max`, the upper one on
    /// a tie. `t <= 0` or NaN gives `min`, `t >= 1` gives `max`. A locked control returns its
    /// clamped `value`.
    pub fn at_fraction(&self, t: f64) -> f64 {
        let Some(grid) = Grid::of(self) else {
            return self.clamped(self.value);
        };
        if t.is_nan() || t <= 0.0 {
            return grid.min;
        }
        if t >= 1.0 {
            return grid.max;
        }
        // Weighted ends, not `min + t * (max - min)`: the difference can overflow.
        grid.nearest(self.clamped(self.min * (1.0 - t) + self.max * t))
    }

    /// How far the clamped `value` lies from `min` to `max`, in `[0, 1]`; `0` when locked.
    pub fn fraction(&self) -> f64 {
        if self.is_locked() {
            return 0.0;
        }
        let at = self.clamped(self.value);
        let span = self.max - self.min;
        if span.is_finite() {
            (at - self.min) / span
        } else {
            (at / 2.0 - self.min / 2.0) / (self.max / 2.0 - self.min / 2.0)
        }
    }
}

/// Every integer up to here is an exact f64 (2^53).
const EXACT: f64 = 9_007_199_254_740_992.0;
/// The highest grid index, 2^53: past it `k as f64` skips integers.
const MAX_INDEX_BIT: u32 = 53;
/// A value this fraction of a step from a legal one stands on it: games keep settings as f32.
const TOLERANCE: f64 = 1e-3;
const DEFAULT_BIG_STEPS: i64 = 10;
const SCALES: [f64; 13] = [
    1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12,
];

/// `x` as `n / scale` with an exact integer `n`, when it is one.
fn decimal(x: f64, scale: f64) -> Option<i64> {
    let n = (x * scale).round();
    // `==` is the proof that x is n / scale.
    (n.abs() <= EXACT && n / scale == x).then_some(n as i64)
}

/// `count * step` as the decimal it reads as, for the validator's suggestion.
fn multiple(step: f64, count: f64) -> f64 {
    SCALES
        .iter()
        .find_map(|&scale| Some(count * decimal(step, scale)? as f64 / scale))
        .unwrap_or(count * step)
}

#[derive(Clone, Copy)]
enum Spacing {
    /// `min = m / scale` and `step = s / scale`: positions are exact integers divided once.
    Decimal {
        m: i64,
        s: i64,
        scale: f64,
    },
    Float,
}

/// The legal values of an unlocked [`UiValue`]. Positions are `0..=top`; `0` is `min` and `top` is
/// `max`, whether or not `max` is a whole number of steps away. A grid point within the tolerance of
/// `max` is `max`, not a stop of its own. `min` and `max` are kept with a zero as `+0.0`.
struct Grid {
    spacing: Spacing,
    min: f64,
    max: f64,
    step: f64,
    top: u64,
}

impl Grid {
    fn of(value: &UiValue) -> Option<Grid> {
        if value.is_locked() {
            return None;
        }
        let &UiValue { min, max, step, .. } = value;
        let spacing = SCALES
            .iter()
            .find_map(|&scale| {
                let m = decimal(min, scale)?;
                let s = decimal(step, scale)?;
                (max.abs() * scale <= EXACT).then_some(Spacing::Decimal { m, s, scale })
            })
            .unwrap_or(Spacing::Float);
        let mut grid = Grid {
            spacing,
            min: min + 0.0,
            max: max + 0.0,
            step,
            top: 0,
        };
        let last = grid.floor_index(max);
        // Position 0 is `min`, so a range no longer than the tolerance still has two stops.
        grid.top = if last == 0 || max - grid.at(last) > TOLERANCE * step {
            last + 1
        } else {
            last
        };
        Some(grid)
    }

    /// Grid point `k`. It never decreases with `k`.
    fn at(&self, k: u64) -> f64 {
        if k == 0 {
            return self.min;
        }
        match self.spacing {
            Spacing::Decimal { m, s, scale } => {
                (i128::from(m) + i128::from(k) * i128::from(s)) as f64 / scale
            }
            Spacing::Float => self.min + k as f64 * self.step,
        }
    }

    /// The greatest `k` up to 2^53 whose grid point satisfies `holds`, which must be true at `0`
    /// and stay false once false. A fixed number of rounds, whatever the range and step.
    fn last_index(&self, holds: impl Fn(f64) -> bool) -> u64 {
        let mut k = 0;
        for bit in (0..=MAX_INDEX_BIT).rev() {
            let next = k | (1u64 << bit);
            if next <= 1u64 << MAX_INDEX_BIT && holds(self.at(next)) {
                k = next;
            }
        }
        k
    }

    /// The greatest `k` with `at(k) <= v`, for `v >= min`.
    fn floor_index(&self, v: f64) -> u64 {
        self.last_index(|x| x <= v)
    }

    fn position_value(&self, position: u64) -> f64 {
        if position == 0 {
            self.min
        } else if position >= self.top {
            self.max
        } else {
            self.at(position)
        }
    }

    /// The legal values on either side of `v`: the same end twice outside the range.
    fn around(&self, v: f64) -> (f64, f64) {
        if v <= self.min {
            (self.min, self.min)
        } else if v >= self.max {
            (self.max, self.max)
        } else {
            let p = self.floor_index(v);
            (self.position_value(p), self.position_value(p + 1))
        }
    }

    /// The legal value `v` stands on within the tolerance, else `v`.
    fn standing(&self, v: f64) -> f64 {
        let (below, above) = self.around(v);
        if v == below || v == above {
            return v;
        }
        let near = if (v - below).abs() <= (above - v).abs() {
            below
        } else {
            above
        };
        if (v - near).abs() <= TOLERANCE * self.step {
            near
        } else {
            v
        }
    }

    fn step_from(&self, v: f64, steps: i64) -> f64 {
        let further = steps.unsigned_abs() - 1;
        let position = if steps > 0 {
            let first = if v < self.min {
                0
            } else if v >= self.max {
                self.top
            } else {
                self.floor_index(v) + 1
            };
            first.saturating_add(further).min(self.top)
        } else {
            let first = if v > self.max {
                self.top
            } else if v <= self.min {
                0
            } else {
                // Counted with `<`, not `floor_index(v) - 1`: where `step` is below the spacing of
                // f64 at `v`, several `k` share one value and index arithmetic would not move.
                // Capped: the grid point at `top` may lie below `max`, its value.
                self.last_index(|x| x < v).min(self.top - 1)
            };
            first.saturating_sub(further)
        };
        self.position_value(position)
    }

    fn nearest(&self, target: f64) -> f64 {
        let p = self.floor_index(target);
        let (below, above) = (self.position_value(p), self.position_value(p + 1));
        if target - below < above - target {
            below
        } else {
            above
        }
    }
}

impl SemanticValidate for UiValue {
    /// Rejects a non-finite `min`, `max` or `value`, a `step` that is not finite and above 0, and a
    /// `big_step` that is not a positive whole multiple of `step` (`L1699`, `/min`, `/max`,
    /// `/step`, `/big_step`, `/value`). `min >= max` and an off-grid `value` are legal.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut reject = |pointer: &str, what: String| {
            out.push(
                Diagnostic::new(code::UI_VALUE_INVALID, what)
                    .with_path(pointer)
                    .with_help("fix the field; `ludion explain L1699`"),
            );
        };
        let number = |field: &str| value.get(field).and_then(Value::as_f64);
        for field in ["min", "max", "value"] {
            if number(field).is_some_and(|n| !n.is_finite()) {
                reject(
                    &format!("/{field}"),
                    format!("the `UiValue` {field} must be finite"),
                );
            }
        }
        let step = number("step").unwrap_or_else(default_step);
        let step_ok = step.is_finite() && step > 0.0;
        if !step_ok {
            reject(
                "/step",
                "the `UiValue` step must be finite and above 0".to_string(),
            );
        }
        if let Some(big) = number("big_step") {
            if !(big.is_finite() && big > 0.0) {
                reject(
                    "/big_step",
                    "the `UiValue` big_step must be finite and above 0".to_string(),
                );
            } else if step_ok {
                let q = big / step;
                let whole = q.round();
                if !(whole >= 1.0 && (q - whole).abs() <= 1e-9 * q) {
                    let nearest = multiple(step, whole.max(1.0));
                    reject(
                        "/big_step",
                        format!(
                            "the `UiValue` big_step {big} is not a whole multiple of step {step}; \
                             the nearest is {nearest}"
                        ),
                    );
                }
            }
        }
        out
    }
}

/// The axis a [`UiSlider`] runs along.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiSliderDirection {
    /// The minimum is at the left.
    #[default]
    Horizontal,
    /// The minimum is at the bottom.
    Vertical,
}

/// The drawn track, fill and thumb of the [`UiValue`] beside it, along the box of the `UiGroup` on
/// the same entity. Without either one it draws and hits nothing (`L1617`). Lengths are canvas units.
/// The arrows and the pad move the value through `ui_focus_step`, and a drag through
/// `ui_pointer_step`.
///
/// Everything stays inside the box: the thumb travels `box length - thumb length`, the track covers
/// that travel, inset by half a thumb at each end, and the fill's share of the track is
/// [`UiValue::fraction`]. The slider sorts among the group's other elements by `(order, entity id)`,
/// so a backdrop in the same group needs a lower `order`. The whole group box is hit, through its
/// scale, rotation, clip and visibility. While the value is disabled or locked, every part's alpha
/// is multiplied by `disabled_opacity`; the slider is still hit.
///
/// ```yaml
/// components:
///   UiGroup:
///     anchor: top_left
///     offset:
///       - 24.0
///       - 80.0
///     size:
///       - 24.0
///       - 200.0
///   UiValue:
///     value: 60.0
///   UiSlider:
///     direction: vertical
///     thumb_size:
///       - 8.0
///       - 24.0
/// ```
///
/// ```
/// use ludion_components::{UiSlider, UiSliderDirection};
///
/// let slider: UiSlider = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(slider, UiSlider::default());
/// assert_eq!(slider.direction, UiSliderDirection::Horizontal);
/// assert_eq!(slider.track_width, 8.0);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct UiSlider {
    /// The axis the value runs along (default `horizontal`).
    #[serde(default, skip_serializing_if = "is_default_direction")]
    pub direction: UiSliderDirection,
    /// Track and fill extent across the axis, finite and `>= 0` (default `8`); `0` draws the thumb
    /// alone. Capped at the box.
    #[serde(default = "default_track_width")]
    pub track_width: f32,
    /// Thumb `[along, across]` the axis, finite and `>= 0` (default `[16, 16]`); `[0, 0]` leaves a
    /// plain gauge. Capped at the box.
    #[serde(default = "default_thumb_size")]
    pub thumb_size: [f32; 2],
    /// Canvas units rounding every part, finite and `>= 0` (default `8`); at most half of each
    /// part's shorter side.
    #[serde(default = "default_corner_radius")]
    pub corner_radius: f32,
    /// Linear straight RGBA of the track (default `[0, 0, 0, 0.4]`).
    #[serde(default = "default_track_color")]
    pub track_color: [f32; 4],
    /// Linear straight RGBA of the filled part (default `[1, 1, 1, 0.4]`).
    #[serde(default = "default_fill_color")]
    pub fill_color: [f32; 4],
    /// Linear straight RGBA of the thumb (default `[1, 1, 1, 1]`).
    #[serde(default = "default_thumb_color")]
    pub thumb_color: [f32; 4],
    /// Alpha multiplier while the value is disabled or locked, in `[0, 1]` (default `0.4`).
    #[serde(default = "default_disabled_opacity")]
    pub disabled_opacity: f32,
    /// Draw order among the UI elements (default `0`).
    #[serde(default)]
    pub order: i32,
}

fn is_default_direction(direction: &UiSliderDirection) -> bool {
    *direction == UiSliderDirection::default()
}

fn default_track_width() -> f32 {
    8.0
}

fn default_thumb_size() -> [f32; 2] {
    [16.0, 16.0]
}

fn default_corner_radius() -> f32 {
    8.0
}

fn default_track_color() -> [f32; 4] {
    [0.0, 0.0, 0.0, 0.4]
}

fn default_fill_color() -> [f32; 4] {
    [1.0, 1.0, 1.0, 0.4]
}

fn default_thumb_color() -> [f32; 4] {
    [1.0, 1.0, 1.0, 1.0]
}

fn default_disabled_opacity() -> f32 {
    0.4
}

impl Default for UiSlider {
    fn default() -> Self {
        UiSlider {
            direction: UiSliderDirection::default(),
            track_width: default_track_width(),
            thumb_size: default_thumb_size(),
            corner_radius: default_corner_radius(),
            track_color: default_track_color(),
            fill_color: default_fill_color(),
            thumb_color: default_thumb_color(),
            disabled_opacity: default_disabled_opacity(),
            order: 0,
        }
    }
}

impl SemanticValidate for UiSlider {
    /// Rejects a `track_width`, `corner_radius` or `thumb_size` entry that is non-finite or
    /// negative, a non-finite colour channel and a `disabled_opacity` outside `[0, 1]` (`L1699`,
    /// `/track_width`, `/corner_radius`, `/thumb_size`, `/track_color`, `/fill_color`,
    /// `/thumb_color`, `/disabled_opacity`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut reject = |field: &str, rule: &str| {
            out.push(
                Diagnostic::new(
                    code::UI_VALUE_INVALID,
                    format!("the `UiSlider` {field} must {rule}"),
                )
                .with_path(format!("/{field}"))
                .with_help("fix the field; `ludion explain L1699`"),
            );
        };
        let number = |field: &str| value.get(field).and_then(Value::as_f64).map(engine_number);
        let entries = |field: &str| {
            value
                .get(field)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_f64)
                .map(engine_number)
        };
        let extent = |n: f64| n.is_finite() && n >= 0.0;
        for field in ["track_width", "corner_radius"] {
            if number(field).is_some_and(|n| !extent(n)) {
                reject(field, "be finite and at least 0");
            }
        }
        if !entries("thumb_size").all(extent) {
            reject("thumb_size", "have finite entries of at least 0");
        }
        for field in ["track_color", "fill_color", "thumb_color"] {
            if !entries(field).all(f64::is_finite) {
                reject(field, "have finite channels");
            }
        }
        if number("disabled_opacity").is_some_and(|n| !(0.0..=1.0).contains(&n)) {
            reject("disabled_opacity", "be in [0, 1]");
        }
        out
    }
}

/// Makes a UI element a button that steps the [`UiValue`] on `target`: a minus, a plus, a "+10".
/// `ui_pointer_step` steps on the press and repeats while the button is held, at the cursor's
/// [`UiFocus`](crate::ui::UiFocus) repeat times, committing once; `activate` on a focused button
/// makes one step through `ui_focus_step`. Neither returns an activation. It draws nothing: put it
/// beside a `UiRect`, `UiText`, `UiList`, `UiShape`, `UiRadial` or `UiGroup` (`L1617`). A button has
/// no `enabled` of its own: that is the target's.
///
/// ```yaml
/// components:
///   UiRect:
///     size:
///       - 40.0
///       - 40.0
///     # The control's group.
///     group:
///       index: 3
///       generation: 0
///   UiValueStep:
///     target:
///       index: 3
///       generation: 0
///     steps: -1
/// ```
///
/// ```
/// use ludion_components::{UiValue, UiValueStep};
///
/// let volume = UiValue { max: 1.0, step: 0.1, value: 0.5, ..UiValue::default() };
/// let minus: UiValueStep = serde_json::from_value(serde_json::json!({
///     "target": { "index": 3, "generation": 0 },
///     "steps": -1,
/// }))
/// .unwrap();
/// assert_eq!(minus.next(&volume, false), 0.4);
/// assert_eq!(minus.next(&volume, true), 0.0); // a big step is ten of them
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiValueStep {
    /// The entity whose [`UiValue`] the button steps.
    #[schemars(with = "ludion_ecs::EntityRefSchema")]
    pub target: EntityId,
    /// Steps per press; negative goes down, `0` is refused (`L1699`) (default `1`).
    #[serde(default = "default_steps")]
    pub steps: i32,
    /// `true` counts `steps` in big steps (default `false`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub big: bool,
}

fn default_steps() -> i32 {
    1
}

fn is_false(value: &bool) -> bool {
    !value
}

impl UiValueStep {
    /// Where one step of this button takes `value`, written nowhere. `coarse`, the held big-step
    /// modifier, makes any button big and adds nothing to one that already is.
    pub fn next(&self, value: &UiValue, coarse: bool) -> f64 {
        let steps = i64::from(self.steps);
        if self.big || coarse {
            value.big_stepped(steps)
        } else {
            value.stepped(steps)
        }
    }
}

impl SemanticValidate for UiValueStep {
    /// Rejects `steps: 0`, which could never step (`L1699`, `/steps`).
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        if value.get("steps").and_then(Value::as_i64) != Some(0) {
            return Vec::new();
        }
        vec![
            Diagnostic::new(
                code::UI_VALUE_INVALID,
                "the `UiValueStep` steps must not be 0",
            )
            .with_path("/steps")
            .with_help("give a positive or negative count; `ludion explain L1699`"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn range(min: f64, max: f64, step: f64) -> UiValue {
        UiValue {
            min,
            max,
            step,
            value: min,
            ..UiValue::default()
        }
    }

    fn with(ui: &UiValue, value: f64) -> UiValue {
        UiValue {
            value,
            ..ui.clone()
        }
    }

    fn bits(values: &[f64]) -> Vec<u64> {
        values.iter().map(|v| v.to_bits()).collect()
    }

    /// The values visited by `count` single steps from `from`, `from` included.
    fn walk(ui: &UiValue, from: f64, direction: i64, count: usize) -> Vec<f64> {
        let mut ui = with(ui, from);
        let mut seen = vec![ui.value];
        for _ in 0..count {
            ui.value = ui.stepped(direction);
            seen.push(ui.value);
        }
        seen
    }

    fn assert_walks(ui: &UiValue, stops: &[f64]) {
        let count = stops.len() - 1;
        let up = walk(ui, ui.min, 1, count);
        assert_eq!(bits(&up), bits(stops), "up: {up:?}");
        let mut reversed = stops.to_vec();
        reversed.reverse();
        let down = walk(ui, ui.max, -1, count);
        assert_eq!(bits(&down), bits(&reversed), "down: {down:?}");
    }

    fn down_up(ui: &UiValue, value: f64) -> (u64, u64) {
        let ui = with(ui, value);
        (ui.stepped(-1).to_bits(), ui.stepped(1).to_bits())
    }

    fn expect(down: f64, up: f64) -> (u64, u64) {
        (down.to_bits(), up.to_bits())
    }

    const TENTHS: [f64; 11] = [0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0];

    #[test]
    fn empty_is_the_default_and_round_trips_without_its_defaults() {
        let empty: UiValue = serde_json::from_value(json!({})).unwrap();
        assert_eq!(empty, UiValue::default());
        assert!(UiValue::validate_semantics(&json!({})).is_empty());
        let written = json!({ "min": 0.0, "max": 100.0, "step": 1.0, "value": 0.0 });
        assert_eq!(serde_json::to_value(&empty).unwrap(), written);
        let full = json!({
            "min": -1.0, "max": 1.0, "step": 0.1, "big_step": 0.5, "value": 0.3, "enabled": false,
            "wheel_steps": 5
        });
        let parsed: UiValue = serde_json::from_value(full.clone()).unwrap();
        assert_eq!(serde_json::to_value(&parsed).unwrap(), full);
        assert!(UiValue::validate_semantics(&full).is_empty());
    }

    #[test]
    fn wheel_steps_is_a_count() {
        for bad in [json!(-1), json!(1.5)] {
            let value = json!({ "wheel_steps": bad });
            assert!(serde_json::from_value::<UiValue>(value).is_err(), "{bad}");
        }
        let schema = serde_json::to_value(schemars::schema_for!(UiValue)).unwrap();
        let field = &schema["properties"]["wheel_steps"];
        assert_eq!(field["type"], "integer", "{field}");
        assert_eq!(field["minimum"].as_f64(), Some(0.0), "{field}");
    }

    #[test]
    fn decimal_steps_land_on_the_literals() {
        assert_walks(&range(0.0, 1.0, 0.1), &TENTHS);
        assert_walks(
            &range(-1.0, 1.0, 0.1),
            &[
                -1.0, -0.9, -0.8, -0.7, -0.6, -0.5, -0.4, -0.3, -0.2, -0.1, 0.0, 0.1, 0.2, 0.3,
                0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1.0,
            ],
        );
        assert_walks(
            &range(0.05, 0.95, 0.15),
            &[0.05, 0.2, 0.35, 0.5, 0.65, 0.8, 0.95],
        );
        assert_walks(
            &range(-500.0, -100.0, 50.0),
            &[
                -500.0, -450.0, -400.0, -350.0, -300.0, -250.0, -200.0, -150.0, -100.0,
            ],
        );
    }

    #[test]
    fn both_ends_stop() {
        let ui = range(0.0, 1.0, 0.1);
        for n in [1, 7, i64::MAX] {
            assert_eq!(with(&ui, 1.0).stepped(n).to_bits(), 1.0f64.to_bits());
            assert_eq!(with(&ui, 0.0).stepped(-n).to_bits(), 0.0f64.to_bits());
        }
        assert_eq!(with(&ui, 1.0).stepped(i64::MIN).to_bits(), 0.0f64.to_bits());
        assert_eq!(with(&ui, 0.0).stepped(i64::MIN).to_bits(), 0.0f64.to_bits());
        assert_eq!(with(&ui, 0.0).stepped(i64::MAX).to_bits(), 1.0f64.to_bits());
    }

    #[test]
    fn a_short_last_step_reaches_max() {
        let ui = range(0.0, 250.0, 100.0);
        assert_walks_between(
            &ui,
            &[0.0, 100.0, 200.0, 250.0],
            &[250.0, 200.0, 100.0, 0.0],
        );
        assert_eq!(ui.at_fraction(0.99).to_bits(), 250.0f64.to_bits());
    }

    fn assert_walks_between(ui: &UiValue, up: &[f64], down: &[f64]) {
        let seen = walk(ui, ui.min, 1, up.len() - 1);
        assert_eq!(bits(&seen), bits(up), "up: {seen:?}");
        let seen = walk(ui, ui.max, -1, down.len() - 1);
        assert_eq!(bits(&seen), bits(down), "down: {seen:?}");
    }

    #[test]
    fn huge_ranges_and_tiny_steps_stay_in_range() {
        let ui = range(0.0, 1e9, 1.0);
        assert_eq!(with(&ui, 41.0).stepped(1).to_bits(), 42.0f64.to_bits());
        assert_eq!(with(&ui, 41.0).stepped(-1).to_bits(), 40.0f64.to_bits());
        assert_eq!(with(&ui, 41.0).big_stepped(1).to_bits(), 51.0f64.to_bits());
        assert_eq!(with(&ui, 41.0).big_stepped(-1).to_bits(), 31.0f64.to_bits());
        assert_eq!(ui.at_fraction(0.5).to_bits(), 5e8f64.to_bits());

        for ui in [range(-f64::MAX, f64::MAX, 1.0), range(0.0, 1.0, 1e-300)] {
            for value in [ui.min, 0.0, 0.5, ui.max] {
                let ui = with(&ui, value);
                let results = [
                    ui.stepped(1),
                    ui.stepped(-1),
                    ui.stepped(i64::MAX),
                    ui.big_stepped(i64::MIN),
                    ui.at_fraction(0.25),
                    ui.at_fraction(0.5),
                ];
                for r in results {
                    assert!(
                        r.is_finite() && (ui.min..=ui.max).contains(&r),
                        "{r} in {ui:?}"
                    );
                }
                assert!((0.0..=1.0).contains(&ui.fraction()), "{ui:?}");
            }
        }
    }

    #[test]
    fn a_locked_control_never_moves() {
        for ui in [range(5.0, 5.0, 1.0), range(5.0, 1.0, 1.0)] {
            let ui = with(&ui, 3.0);
            assert!(ui.is_locked());
            for n in [-7, -1, 0, 1, i64::MAX, i64::MIN] {
                assert_eq!(ui.stepped(n), 3.0);
                assert_eq!(ui.big_stepped(n), 3.0);
            }
            assert_eq!(ui.fraction(), 0.0);
            assert_eq!(ui.at_fraction(0.5), ui.clamped(3.0));
        }
    }

    #[test]
    fn an_off_grid_value_steps_in_its_direction() {
        let ui = range(0.0, 1.0, 0.1);
        assert_eq!(down_up(&ui, 0.25), expect(0.2, 0.3));
        assert_eq!(
            bits(&walk(&ui, 0.25, 1, 2)),
            bits(&[0.25, 0.3, 0.4]),
            "then goes on"
        );
        assert_eq!(bits(&walk(&ui, 0.25, -1, 2)), bits(&[0.25, 0.2, 0.1]));
        assert_eq!(down_up(&ui, -3.0), expect(0.0, 0.0));
        assert_eq!(down_up(&ui, 3.0), expect(1.0, 1.0));
        let wide = range(0.0, 250.0, 100.0);
        assert_eq!(down_up(&wide, 300.0), expect(250.0, 250.0));
        assert_eq!(down_up(&wide, -40.0), expect(0.0, 0.0));
    }

    #[test]
    fn an_f32_tenth_behaves_as_its_exact_tenth() {
        let ui = range(0.0, 1.0, 0.1);
        for value in [f64::from(0.3f32), 0.30000000000000004] {
            assert_eq!(down_up(&ui, value), expect(0.2, 0.4), "{value}");
        }
        for (k, &tenth) in TENTHS.iter().enumerate() {
            let narrowed = f64::from(k as f32 / 10.0);
            assert_eq!(down_up(&ui, narrowed), down_up(&ui, tenth), "{narrowed}");
        }
        assert_eq!(with(&ui, 0.301).stepped(-1).to_bits(), 0.3f64.to_bits());
        // Only the steps use the tolerance.
        let narrowed = f64::from(0.3f32);
        assert_eq!(ui.clamped(narrowed).to_bits(), narrowed.to_bits());
        assert_eq!(with(&ui, narrowed).fraction().to_bits(), narrowed.to_bits());
        assert_eq!(with(&ui, narrowed).stepped(0).to_bits(), narrowed.to_bits());
    }

    #[test]
    fn the_tolerance_respects_a_short_last_step() {
        let wide = range(0.0, 250.0, 100.0);
        assert_eq!(down_up(&wide, 250.0 - 1e-6), expect(200.0, 250.0));
        let sliver = range(0.0, 100.00001, 100.0);
        assert_walks_between(&sliver, &[0.0, 100.00001], &[100.00001, 0.0]);
    }

    #[test]
    fn n_steps_of_one_nth_cross_the_unit_range_without_a_dead_press() {
        let mut bad = Vec::new();
        for n in 2..=999u32 {
            let steps = [1.0 / f64::from(n), f64::from(1.0f32 / n as f32)];
            for (kind, step) in ["f64", "f32"].into_iter().zip(steps) {
                let ui = range(0.0, 1.0, step);
                let up = walk(&ui, 0.0, 1, n as usize);
                let down = walk(&ui, 1.0, -1, n as usize);
                let moves =
                    |seen: &[f64]| seen.windows(2).all(|w| (w[1] - w[0]).abs() > step / 2.0);
                let ends = up.last().unwrap().to_bits() == 1.0f64.to_bits()
                    && down.last().unwrap().to_bits() == 0.0f64.to_bits();
                if !(ends && moves(&up) && moves(&down)) {
                    bad.push((n, kind));
                }
            }
        }
        assert!(
            bad.is_empty(),
            "{} fail, first {:?}",
            bad.len(),
            &bad[..bad.len().min(12)]
        );
    }

    #[test]
    fn a_zero_range_end_is_positive_zero() {
        let zero = 0.0f64.to_bits();
        for ui in [range(-0.0, 1.0, 0.5), range(-1.0, -0.0, 0.5)] {
            for value in [-1.0, -0.0, 0.0, 1.0] {
                for end in [ui.min, ui.max].into_iter().filter(|&end| end == 0.0) {
                    let held = ui.clamped(value);
                    if held == end {
                        assert_eq!(held.to_bits(), zero, "clamped({value}) in {ui:?}");
                    }
                }
            }
        }
        let low = range(-0.0, 1.0, 0.5);
        for (what, got) in [
            ("stepped down", with(&low, 0.5).stepped(-1)),
            ("stepped from below", with(&low, -1.0).stepped(1 - 2)),
            ("stepped from NaN", with(&low, f64::NAN).stepped(1)),
            ("at_fraction(0)", low.at_fraction(0.0)),
            ("at_fraction near 0", low.at_fraction(0.1)),
        ] {
            assert_eq!(got.to_bits(), zero, "{what}");
        }
        let high = range(-1.0, -0.0, 0.5);
        for (what, got) in [
            ("stepped up", with(&high, -0.5).stepped(1)),
            ("stepped from above", with(&high, 1.0).stepped(1)),
            ("at_fraction(1)", high.at_fraction(1.0)),
            ("at_fraction near 1", high.at_fraction(0.9)),
        ] {
            assert_eq!(got.to_bits(), zero, "{what}");
        }
    }

    #[test]
    fn a_step_below_the_f64_spacing_still_moves() {
        let ui = range(1e16, 1e16 + 8.0, 1.0);
        for (from, to, direction) in [(ui.min, ui.max, 1), (ui.max, ui.min, -1)] {
            let mut at = from;
            let mut moves = 0;
            while at != to {
                let next = with(&ui, at).stepped(direction);
                assert!((next - at) * direction as f64 > 0.0, "{at} -> {next}");
                at = next;
                moves += 1;
                assert!(moves <= 8, "never reached {to}");
            }
        }
    }

    #[test]
    fn a_step_that_is_not_a_decimal_multiplies_once() {
        let third = 1.0 / 3.0;
        let ui = range(0.0, 1.0, third);
        assert_walks(&ui, &[0.0, third, 2.0 * third, 1.0]);
    }

    #[test]
    fn a_fraction_picks_the_nearest_value() {
        let ui = range(0.0, 1.0, 0.1);
        assert_eq!(ui.at_fraction(0.0).to_bits(), 0.0f64.to_bits());
        assert_eq!(ui.at_fraction(1.0).to_bits(), 1.0f64.to_bits());
        assert_eq!(ui.at_fraction(f64::NAN).to_bits(), 0.0f64.to_bits());
        assert_eq!(ui.at_fraction(-1.0).to_bits(), 0.0f64.to_bits());
        assert_eq!(ui.at_fraction(2.0).to_bits(), 1.0f64.to_bits());
        let units = range(0.0, 10.0, 1.0);
        assert_eq!(units.at_fraction(0.25).to_bits(), 3.0f64.to_bits(), "a tie");
        assert_eq!(units.at_fraction(0.24).to_bits(), 2.0f64.to_bits());
        for ui in [ui, range(-1.0, 1.0, 0.1), range(0.0, 250.0, 100.0)] {
            let count = if ui.step == 100.0 { 3 } else { 20 };
            for value in walk(&ui, ui.min, 1, count) {
                let back = ui.at_fraction(with(&ui, value).fraction());
                assert_eq!(back.to_bits(), value.to_bits(), "{value} in {ui:?}");
            }
        }
    }

    #[test]
    fn non_finite_fields_never_panic() {
        let valid = range(0.0, 1.0, 0.1);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let broken = [
                UiValue {
                    min: bad,
                    ..valid.clone()
                },
                UiValue {
                    max: bad,
                    ..valid.clone()
                },
                UiValue {
                    step: bad,
                    ..valid.clone()
                },
            ];
            let usable = [
                with(&valid, bad),
                UiValue {
                    big_step: Some(bad),
                    ..valid.clone()
                },
            ];
            for ui in broken.iter().chain(&usable) {
                for n in [-1, 0, 1, i64::MIN] {
                    ui.stepped(n);
                    ui.big_stepped(n);
                }
                for t in [bad, 0.0, 0.5, 1.0] {
                    ui.at_fraction(t);
                }
                assert!(ui.clamped(bad).is_finite());
                assert!((0.0..=1.0).contains(&ui.fraction()), "{ui:?}");
            }
            for ui in &usable {
                for r in [
                    ui.stepped(1),
                    ui.stepped(-1),
                    ui.big_stepped(1),
                    ui.at_fraction(0.5),
                    ui.clamped(ui.value),
                ] {
                    assert!((0.0..=1.0).contains(&r), "{r} in {ui:?}");
                }
            }
        }
    }

    #[test]
    fn big_steps_are_whole_steps() {
        let ui = range(0.0, 2.0, 0.1);
        let big = |big_step| UiValue {
            big_step,
            ..ui.clone()
        };
        assert_eq!(big(None).big_stepped(1).to_bits(), 1.0f64.to_bits());
        assert_eq!(big(Some(0.5)).big_stepped(1).to_bits(), 0.5f64.to_bits());
        assert_eq!(big(Some(0.25)).big_stepped(1).to_bits(), 0.3f64.to_bits());
        assert_eq!(big(Some(0.01)).big_stepped(1).to_bits(), 0.1f64.to_bits());
        assert_eq!(big(Some(-1.0)).big_stepped(1).to_bits(), 0.1f64.to_bits());
    }

    #[test]
    fn bad_fields_are_l1699_with_their_pointer() {
        for (value, pointer) in [
            (json!({ "step": 0.0 }), "/step"),
            (json!({ "step": -1.0 }), "/step"),
            (json!({ "big_step": 0.0 }), "/big_step"),
            (json!({ "big_step": -5.0 }), "/big_step"),
            (json!({ "step": 0.1, "big_step": 0.25 }), "/big_step"),
            (json!({ "big_step": 0.5 }), "/big_step"),
        ] {
            let out = UiValue::validate_semantics(&value);
            let found: Vec<_> = out
                .iter()
                .map(|d| (d.code.as_str(), d.path.as_deref()))
                .collect();
            assert_eq!(found, [("L1699", Some(pointer))], "{value}");
        }
        let out = UiValue::validate_semantics(&json!({ "step": 0.1, "big_step": 0.25 }));
        assert!(out[0].message.ends_with("the nearest is 0.3"), "{out:?}");
        // One mistake, one diagnostic: a bad step silences the multiple check.
        let out = UiValue::validate_semantics(&json!({ "step": 0.0, "big_step": 0.25 }));
        assert_eq!(out.len(), 1, "{out:?}");
        for clean in [
            json!({ "min": 5.0, "max": 1.0 }),
            json!({ "value": 0.5 }),
            json!({ "value": -30.0 }),
            json!({ "step": 0.1, "big_step": 0.3 }),
            json!({ "big_step": null }),
        ] {
            assert!(UiValue::validate_semantics(&clean).is_empty(), "{clean}");
        }
    }

    fn slider_pointers(fields: Value) -> Vec<(String, String)> {
        UiSlider::validate_semantics(&fields)
            .into_iter()
            .map(|d| (d.code.as_str().to_string(), d.path.unwrap_or_default()))
            .collect()
    }

    #[test]
    fn an_empty_slider_is_the_default() {
        let slider: UiSlider = serde_json::from_value(json!({})).unwrap();
        assert_eq!(slider, UiSlider::default());
        assert_eq!(slider.direction, UiSliderDirection::Horizontal);
        assert_eq!(slider.thumb_size, [16.0, 16.0]);
        assert_eq!([slider.track_width, slider.corner_radius], [8.0, 8.0]);
        assert_eq!(slider.track_color, [0.0, 0.0, 0.0, 0.4]);
        assert_eq!(slider.fill_color, [1.0, 1.0, 1.0, 0.4]);
        assert_eq!(slider.thumb_color, [1.0; 4]);
        assert_eq!(slider.disabled_opacity, 0.4);
        assert_eq!(slider.order, 0);
        assert!(slider_pointers(json!({})).is_empty());
    }

    #[test]
    fn a_slider_round_trips_and_skips_only_a_default_direction() {
        let written = serde_json::to_value(UiSlider::default()).unwrap();
        assert!(written.get("direction").is_none(), "{written}");
        let slider = UiSlider {
            direction: UiSliderDirection::Vertical,
            thumb_size: [4.0, 24.0],
            order: -3,
            ..UiSlider::default()
        };
        let written = serde_json::to_value(&slider).unwrap();
        assert_eq!(written["direction"], "vertical");
        assert_eq!(serde_json::from_value::<UiSlider>(written).unwrap(), slider);
    }

    #[test]
    fn every_bad_slider_field_is_named() {
        for (field, value) in [
            ("track_width", json!(-1.0)),
            ("track_width", json!(1e39)),
            ("corner_radius", json!(-1.0)),
            ("thumb_size", json!([-1.0, 4.0])),
            ("thumb_size", json!([4.0, 1e39])),
            ("track_color", json!([0.0, 0.0, 1e39, 1.0])),
            ("fill_color", json!([1e39, 0.0, 0.0, 1.0])),
            ("thumb_color", json!([0.0, 1e39, 0.0, 1.0])),
            ("disabled_opacity", json!(-0.1)),
            ("disabled_opacity", json!(1.1)),
        ] {
            let mut fields = serde_json::Map::new();
            fields.insert(field.to_string(), value.clone());
            assert_eq!(
                slider_pointers(Value::Object(fields)),
                [("L1699".to_string(), format!("/{field}"))],
                "{field}: {value}"
            );
        }
        let edges = json!({
            "track_width": 0.0,
            "corner_radius": 0.0,
            "thumb_size": [0.0, 0.0],
            "disabled_opacity": 1.0,
        });
        assert!(slider_pointers(edges).is_empty());
    }

    fn button(steps: i32, big: bool) -> UiValueStep {
        UiValueStep {
            target: EntityId::new(3, 0),
            steps,
            big,
        }
    }

    #[test]
    fn a_step_button_round_trips_and_defaults_to_one_small_step_up() {
        let target = json!({ "index": 3, "generation": 0 });
        let short: UiValueStep = serde_json::from_value(json!({ "target": target })).unwrap();
        assert_eq!(short, button(1, false));
        assert_eq!(
            serde_json::to_value(short).unwrap(),
            json!({ "target": target, "steps": 1 })
        );
        let full = json!({ "target": target, "steps": -5, "big": true });
        let parsed: UiValueStep = serde_json::from_value(full.clone()).unwrap();
        assert_eq!(parsed, button(-5, true));
        assert_eq!(serde_json::to_value(parsed).unwrap(), full);
        assert!(serde_json::from_value::<UiValueStep>(json!({ "steps": 1 })).is_err());
    }

    #[test]
    fn zero_steps_is_l1699() {
        let out = UiValueStep::validate_semantics(&json!({ "steps": 0 }));
        let found: Vec<_> = out
            .iter()
            .map(|d| (d.code.as_str(), d.path.as_deref()))
            .collect();
        assert_eq!(found, [("L1699", Some("/steps"))]);
        for clean in [json!({}), json!({ "steps": 1 }), json!({ "steps": -1 })] {
            assert!(
                UiValueStep::validate_semantics(&clean).is_empty(),
                "{clean}"
            );
        }
    }

    #[test]
    fn coarse_or_big_takes_big_steps_and_the_two_do_not_add() {
        let ui = UiValue {
            big_step: Some(10.0),
            value: 50.0,
            ..UiValue::default()
        };
        for (big, coarse, up, down) in [
            (false, false, 52.0, 48.0),
            (false, true, 70.0, 30.0),
            (true, false, 70.0, 30.0),
            (true, true, 70.0, 30.0),
        ] {
            let case = format!("big {big} coarse {coarse}");
            assert_eq!(button(2, big).next(&ui, coarse), up, "{case}");
            assert_eq!(button(-2, big).next(&ui, coarse), down, "{case}");
        }
    }

    #[test]
    fn a_button_stops_at_the_ends_and_leaves_a_locked_value() {
        let top = with(&range(0.0, 250.0, 100.0), 250.0);
        assert_eq!(button(1, false).next(&top, false), 250.0);
        assert_eq!(button(-1, false).next(&top, false), 200.0);
        let bottom = with(&top, 0.0);
        assert_eq!(button(-1, false).next(&bottom, false), 0.0);
        assert_eq!(button(9, false).next(&bottom, false), 250.0);
        let off_grid = with(&range(0.0, 1.0, 0.1), 0.25);
        assert_eq!(button(1, false).next(&off_grid, false), 0.3);
        assert_eq!(button(-1, false).next(&off_grid, false), 0.2);
        let locked = with(&range(5.0, 5.0, 1.0), 3.0);
        assert_eq!(button(1, false).next(&locked, false), 3.0);
        assert_eq!(button(1, true).next(&locked, false), 3.0);
        assert_eq!(button(0, false).next(&top, false), 250.0);
    }
}
