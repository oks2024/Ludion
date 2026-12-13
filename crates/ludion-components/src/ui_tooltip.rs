//! Tooltips: [`UiTooltip`], the text or panel of one element, [`UiTooltipView`], the timing,
//! placement and look of every tooltip of one cursor, and [`UiTooltipState`], which tooltip is up
//! or awaited.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::SemanticValidate;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::as_stored_f32;
use crate::ui_shape::UiStroke;

/// What to show beside a UI element: a `text`, or a `panel` the game owns. Never both (`L1637`).
/// Neither is legal and shows nothing: a game may fill the text live, or use an empty tooltip to mute
/// a panel's tooltip for one child.
///
/// ```yaml
/// components:
///   UiRect:
///     size:
///       - 40.0
///       - 40.0
///   UiTooltip:
///     text: Open the map
/// ```
///
/// A panel is a top-level `UiGroup` authored `visible: false`: an item card, a tech description, a
/// key picture. The engine times it like a text and draws it beside the element, and never writes
/// it. The game fills it when `ui_tooltip_step` reports `changed`.
///
/// ```yaml
/// components:
///   UiRect:
///     size:
///       - 40.0
///       - 40.0
///   UiTooltip:
///     panel:
///       index: 1 # the scene entity holding the card's `UiGroup`
///       generation: 0
/// ```
///
/// ```
/// use ludion_components::UiTooltip;
///
/// let tooltip: UiTooltip = serde_json::from_value(serde_json::json!({
///     "text": "Open the map",
/// }))
/// .unwrap();
/// assert_eq!(tooltip.shown(), "Open the map");
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq)]
pub struct UiTooltip {
    /// The text to show (default `""` — an empty tooltip shows nothing).
    #[serde(default)]
    pub text: String,
    /// The string-table key (`kind: strings`) the shown text comes from, resolved in the active locale
    /// (default none). The engine never writes `text`, which shows only without a key or without
    /// `.localization()`: a key in no locale shows nothing (`L5133`). The resolved string is the
    /// runtime-only `resolved` (read it through `shown`). See `ludion docs localization`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Values for the `{name}` placeholders of the keyed string (default none). Game code sets it
    /// through `localization::set_text_args`; it is hashed and snapshotted.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub args: std::collections::BTreeMap<String, String>,
    /// The resolved string, written by the engine's `localize_text` and `ui_tooltip_step` while `key`
    /// is set; empty when no locale has the key. Never serialized, hashed or snapshotted — a pure function of `key`,
    /// `args`, the locale and the docs.
    #[serde(skip)]
    #[schemars(skip)]
    pub resolved: Option<String>,
    /// A top-level `UiGroup` shown beside the element instead of a text (default none). It is authored
    /// `visible: false` and the engine never writes it. Set this or `text`/`key`, not both (`L1637`);
    /// a panel the engine cannot show draws nothing (`L1638`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub panel: Option<EntityId>,
}

impl SemanticValidate for UiTooltip {
    /// Rejects (`L1637`, `/panel`) a `panel` beside a `key` or a non-empty `text`.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let set = |field: &str| value.get(field).is_some_and(|v| !v.is_null());
        let text = value
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty());
        if !set("panel") || !(text || set("key")) {
            return Vec::new();
        }
        vec![
            Diagnostic::new(
                code::UI_TOOLTIP_INVALID,
                "a `UiTooltip` with a `panel` takes no `text` or `key`",
            )
            .with_path("/panel")
            .with_help("keep the panel or the text, not both; `ludion explain L1637`"),
        ]
    }
}

impl UiTooltip {
    /// The text to show: the engine-resolved string of a keyed tooltip, else the authored `text`.
    ///
    /// ```
    /// use ludion_components::UiTooltip;
    ///
    /// let mut tooltip = UiTooltip { text: "Map".into(), ..Default::default() };
    /// assert_eq!(tooltip.shown(), "Map");
    /// tooltip.resolved = Some("Carte".into());
    /// assert_eq!(tooltip.shown(), "Carte");
    /// ```
    #[must_use]
    pub fn shown(&self) -> &str {
        self.resolved.as_deref().unwrap_or(&self.text)
    }
}

/// The side of its element a tooltip prefers.
///
/// ```yaml
/// components:
///   UiTooltipView:
///     side: left
/// ```
///
/// ```
/// use ludion_components::UiTooltipSide;
///
/// let side: UiTooltipSide = serde_json::from_value(serde_json::json!("below")).unwrap();
/// assert_eq!(side, UiTooltipSide::Below);
/// assert_eq!(UiTooltipSide::default(), UiTooltipSide::Above);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiTooltipSide {
    /// Above the element.
    #[default]
    Above,
    /// Below the element.
    Below,
    /// Left of the element.
    Left,
    /// Right of the element.
    Right,
}

/// The timing, placement and look of every [`UiTooltip`] of one cursor. It sits on the cursor
/// entity: the one with [`UiFocus`](crate::ui::UiFocus), or a pointer-only cursor. Lengths are
/// canvas units, delays are seconds and colours are linear RGBA.
///
/// ```yaml
/// components:
///   UiFocus: {}
///   UiTooltipView:
///     delay: 0.4
///     side: below
///     stroke:
///       width: 1.0
///       color:
///         - 1.0
///         - 1.0
///         - 1.0
///         - 0.4
/// ```
///
/// ```
/// use ludion_components::{UiTooltipSide, UiTooltipView};
///
/// let view: UiTooltipView = serde_json::from_value(serde_json::json!({ "gap": 4.0 })).unwrap();
/// assert_eq!(view, UiTooltipView { gap: 4.0, ..UiTooltipView::default() });
/// assert_eq!(view.side, UiTooltipSide::Above);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct UiTooltipView {
    /// Seconds the pointer rests on an element before its tooltip shows (default `0.5`).
    pub delay: f32,
    /// The same for an element focused by keys or pad (default `0.5`).
    pub focus_delay: f32,
    /// The delay used instead when another tooltip was showing just before (default `0.1`).
    pub next_delay: f32,
    /// The preferred side of the element (default `above`).
    pub side: UiTooltipSide,
    /// The distance between the element and the box (default `8`).
    pub gap: f32,
    /// The widest text row; `0` is no wrap (default `420`).
    pub wrap_width: f32,
    /// Logical face name, resolved through the content root's `fonts.yaml`; absent → the table's
    /// `default` entry, else the built-in 8×8 face.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// The glyph cell height, above 0 (default `20`).
    pub size: f32,
    /// The colour of the text (default opaque white).
    pub color: [f32; 4],
    /// The colour of the box; alpha `0` draws none (default `[0.02, 0.02, 0.03, 0.95]`).
    pub background: [f32; 4],
    /// How far the box reaches beyond the text on every side (default `10`).
    pub padding: f32,
    /// The corner radius of the box (default `4`).
    pub corner_radius: f32,
    /// The outline of the box (default none).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stroke: Option<UiStroke>,
}

impl Default for UiTooltipView {
    fn default() -> Self {
        UiTooltipView {
            delay: 0.5,
            focus_delay: 0.5,
            next_delay: 0.1,
            side: UiTooltipSide::default(),
            gap: 8.0,
            wrap_width: 420.0,
            font: None,
            size: 20.0,
            color: [1.0; 4],
            background: [0.02, 0.02, 0.03, 0.95],
            padding: 10.0,
            corner_radius: 4.0,
            stroke: None,
        }
    }
}

impl SemanticValidate for UiTooltipView {
    /// Rejects (`L1637`) a `delay`, `focus_delay`, `next_delay`, `gap`, `wrap_width`, `padding` or
    /// `corner_radius` that is non-finite or negative, a `size` that is not finite and above 0, a
    /// non-finite `color` or `background` channel, and a `stroke` whose numbers are non-finite or
    /// whose `width` is not above 0.
    fn validate_semantics(value: &Value) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut reject = |pointer: String, what: String| {
            out.push(
                Diagnostic::new(code::UI_TOOLTIP_INVALID, what)
                    .with_path(pointer)
                    .with_help("fix the field; `ludion explain L1637`"),
            );
        };
        let rule = |field: &str, rule: &str| format!("the `UiTooltipView` {field} must {rule}");
        let number = |field: &str| value.get(field).and_then(as_stored_f32);
        for field in [
            "delay",
            "focus_delay",
            "next_delay",
            "gap",
            "wrap_width",
            "padding",
            "corner_radius",
        ] {
            if number(field).is_some_and(|n| !(n.is_finite() && n >= 0.0)) {
                reject(format!("/{field}"), rule(field, "be finite and at least 0"));
            }
        }
        if number("size").is_some_and(|n| !ludion_core::number::positive_f32(n)) {
            reject("/size".into(), rule("size", "be finite and above 0"));
        }
        for field in ["color", "background"] {
            let channels = value.get(field).and_then(Value::as_array);
            if channels
                .into_iter()
                .flatten()
                .filter_map(as_stored_f32)
                .any(|c| !c.is_finite())
            {
                reject(format!("/{field}"), rule(field, "have finite channels"));
            }
        }
        if let Some(stroke) = value.get("stroke") {
            let (_, problems) = crate::ui_shape::stroke_problems(stroke, "UiTooltipView");
            for (pointer, what) in problems {
                reject(pointer, what);
            }
        }
        out
    }
}

/// What the player did that a tooltip gives way to. Written by `ui_pointer_step`, read once by
/// `ui_tooltip_step`.
///
/// ```
/// use ludion_components::UiTooltipInterrupt;
///
/// let interrupt: UiTooltipInterrupt = serde_json::from_value(serde_json::json!("press")).unwrap();
/// assert_eq!(interrupt, UiTooltipInterrupt::Press);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiTooltipInterrupt {
    /// The button was pressed, held or released.
    Press,
    /// The wheel was taken by a scroller or a control.
    Scroll,
}

/// What the engine writes beside a [`UiTooltipView`]: the tooltip that is up or awaited. Hashed sim
/// state, so a rerun and a snapshot restore continue identically. Engine-written; a game reads
/// `source` and `shown`, and may write `by_focus: true` to have the first tooltip of a menu it opens
/// follow the focus.
///
/// ```
/// use ludion_components::UiTooltipState;
///
/// let state: UiTooltipState = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(state, UiTooltipState::default());
/// assert_eq!(serde_json::to_value(state).unwrap(), serde_json::json!({}));
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiTooltipState {
    /// The element whose tooltip is up or awaited (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub source: Option<EntityId>,
    /// The tick the wait for `source` ends, or the later tick its tooltip came up when the text or
    /// panel arrived after the wait, or it took a panel; none with a `source` after a press, or after
    /// another cursor took its panel (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<u64>,
    /// The tooltip of `source` is up (default `false`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shown: bool,
    /// The panel the tooltip that is up shows; none for a text, and while none is up (default none).
    /// Of two cursors on one panel the one that came up last keeps it: the other's `due` is cleared,
    /// so it is down from its next step until its own tooltip comes up again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
    pub panel: Option<EntityId>,
    /// The tick the last tooltip went away; none while one is up (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hid: Option<u64>,
    /// The last input was the keys or pad, so the focused item is followed rather than the hovered
    /// element (default `false`). `ui_focus_step` sets it when a direction fires, a group edge
    /// arrives or `activate` is pressed and it ends with a focused item; `ui_pointer_step` clears it
    /// when the hovered element changes, the button is used or the wheel is taken. A game writing
    /// `UiFocusState.focused` leaves it alone: a pad player gets the new item's tooltip after
    /// `focus_delay`, a mouse player keeps the hovered one. A game may write `true`, for the first
    /// tooltip of a menu it opens to follow the focus.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_focus: bool,
    /// The press or wheel of the last `ui_pointer_step`, which the next `ui_tooltip_step` takes
    /// (default none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupt: Option<UiTooltipInterrupt>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_empty_document_is_the_default() {
        let tooltip: UiTooltip = serde_json::from_value(json!({})).unwrap();
        assert_eq!(tooltip, UiTooltip::default());
        let view: UiTooltipView = serde_json::from_value(json!({})).unwrap();
        assert_eq!(view, UiTooltipView::default());
    }

    #[test]
    fn a_full_value_round_trips() {
        let tooltip = UiTooltip {
            text: "a".into(),
            key: Some("k".into()),
            args: [("n".to_string(), "1".to_string())].into(),
            resolved: None,
            panel: Some(EntityId {
                index: 4,
                generation: 2,
            }),
        };
        let value = serde_json::to_value(&tooltip).unwrap();
        assert_eq!(serde_json::from_value::<UiTooltip>(value).unwrap(), tooltip);
        let view = UiTooltipView {
            delay: 1.0,
            focus_delay: 2.0,
            next_delay: 0.0,
            side: UiTooltipSide::Right,
            gap: 1.0,
            wrap_width: 0.0,
            font: Some("body".into()),
            size: 12.0,
            color: [0.5, 0.25, 0.0, 1.0],
            background: [0.0; 4],
            padding: 0.0,
            corner_radius: 0.0,
            stroke: Some(UiStroke {
                width: 2.0,
                color: [1.0; 4],
            }),
        };
        let value = serde_json::to_value(&view).unwrap();
        assert_eq!(
            serde_json::from_value::<UiTooltipView>(value).unwrap(),
            view
        );
    }

    #[test]
    fn none_and_empty_fields_are_not_serialized_and_resolved_never_is() {
        let tooltip = UiTooltip {
            resolved: Some("x".into()),
            ..UiTooltip::default()
        };
        assert_eq!(
            serde_json::to_value(&tooltip).unwrap(),
            json!({ "text": "" })
        );
        let view = serde_json::to_value(UiTooltipView::default()).unwrap();
        assert!(view.get("font").is_none() && view.get("stroke").is_none());
    }

    #[test]
    fn a_panel_is_absent_when_none_and_is_one_content() {
        let panel = json!({ "index": 1, "generation": 0 });
        assert!(
            serde_json::to_value(UiTooltip::default())
                .unwrap()
                .get("panel")
                .is_none()
        );
        let found = |value: Value| {
            UiTooltip::validate_semantics(&value)
                .into_iter()
                .inspect(|d| assert_eq!(d.code.as_str(), "L1637"))
                .map(|d| d.path.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(found(json!({ "panel": panel, "text": "a" })), ["/panel"]);
        assert_eq!(found(json!({ "panel": panel, "key": "k" })), ["/panel"]);
        for clean in [
            json!({}),
            json!({ "text": "a", "key": "k" }),
            json!({ "panel": panel }),
            json!({ "panel": panel, "text": "" }),
        ] {
            assert!(found(clean.clone()).is_empty(), "{clean}");
        }
    }

    #[test]
    fn a_state_round_trips_and_serializes_nothing_at_default() {
        assert_eq!(
            serde_json::from_value::<UiTooltipState>(json!({})).unwrap(),
            UiTooltipState::default()
        );
        assert_eq!(
            serde_json::to_value(UiTooltipState::default()).unwrap(),
            json!({})
        );
        let state = UiTooltipState {
            source: Some(EntityId {
                index: 3,
                generation: 1,
            }),
            due: Some(40),
            shown: true,
            panel: Some(EntityId {
                index: 4,
                generation: 0,
            }),
            hid: Some(2),
            by_focus: true,
            interrupt: Some(UiTooltipInterrupt::Scroll),
        };
        let value = serde_json::to_value(state).unwrap();
        assert_eq!(value["interrupt"], "scroll");
        assert_eq!(
            serde_json::from_value::<UiTooltipState>(value).unwrap(),
            state
        );
    }

    #[test]
    fn shown_prefers_the_resolved_string_even_when_empty() {
        let mut tooltip = UiTooltip {
            text: "authored".into(),
            ..UiTooltip::default()
        };
        assert_eq!(tooltip.shown(), "authored");
        tooltip.resolved = Some("x".into());
        assert_eq!(tooltip.shown(), "x");
        tooltip.resolved = Some(String::new());
        assert_eq!(tooltip.shown(), "");
    }

    fn pointers(value: Value) -> Vec<String> {
        UiTooltipView::validate_semantics(&value)
            .into_iter()
            .inspect(|d| assert_eq!(d.code.as_str(), "L1637"))
            .map(|d| d.path.unwrap())
            .collect()
    }

    #[test]
    fn each_l1637_case_names_its_pointer() {
        for field in [
            "delay",
            "focus_delay",
            "next_delay",
            "gap",
            "wrap_width",
            "padding",
            "corner_radius",
            "size",
        ] {
            for bad in [-1.0, 1e300] {
                assert_eq!(pointers(json!({ field: bad })), [format!("/{field}")]);
            }
            let zero = pointers(json!({ field: 0.0 }));
            if field == "size" {
                assert_eq!(zero, ["/size"]);
            } else {
                assert!(zero.is_empty(), "{field}: {zero:?}");
            }
        }
        for field in ["color", "background"] {
            assert_eq!(
                pointers(json!({ field: [0.0, 1e300, 0.0, 1.0] })),
                [format!("/{field}")]
            );
        }
        let white = [1.0; 4];
        for width in [-1.0, 0.0, 1e300] {
            assert_eq!(
                pointers(json!({ "stroke": { "width": width, "color": white } })),
                ["/stroke/width"]
            );
        }
        assert_eq!(
            pointers(json!({ "stroke": { "width": 1.0, "color": [1.0, 1e300, 1.0, 1.0] } })),
            ["/stroke/color/1"]
        );
        assert!(pointers(json!({ "stroke": null })).is_empty());
        assert!(pointers(json!({})).is_empty());
    }
}
