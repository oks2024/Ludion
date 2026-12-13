//! An agent's claim on a cover spot: what it wants and what `cover_update` made of it.

use ludion_core::ids::EntityId;
use ludion_ecs::{EntityRefCollection, EntityRefSchema};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A point of one cover place.
///
/// # Example
/// ```
/// use ludion_components::CoverSpot;
///
/// let spot = CoverSpot { place: 7, along: 0.5 };
/// let copy = spot;
/// assert_eq!(copy, spot);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CoverSpot {
    /// The place's id.
    pub place: u64,
    /// Metres from the place's `a` toward its `b`.
    pub along: f32,
}

/// Where a [`CoverHolder`] stands with its spot, written only by `cover_update`.
///
/// # Example
/// ```
/// use ludion_components::CoverHoldState;
///
/// assert_eq!(CoverHoldState::default(), CoverHoldState::Idle);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoverHoldState {
    /// No spot wanted.
    #[default]
    Idle,
    /// The spot is this holder's.
    Held,
    /// The claim was not accepted.
    Refused,
    /// The spot was held and is not any more.
    Lost,
}

/// Why a claim was refused or a hold lost.
///
/// # Example
/// ```
/// use ludion_components::CoverHoldReason;
///
/// let json = serde_json::to_string(&CoverHoldReason::UnknownPlace).unwrap();
/// assert_eq!(json, "\"unknown_place\"");
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoverHoldReason {
    /// Refused: another holder's spot is too close.
    Taken,
    /// Refused: no place has the wanted id.
    UnknownPlace,
    /// Refused: `along` is not a number.
    Invalid,
    /// Lost: a body the place came from moves.
    Moving,
    /// Lost: a body the place came from is gone.
    Removed,
    /// Lost: a body the place came from left the cover layers.
    Layers,
    /// Lost: the geometry changed, so no place is where the holder stands.
    Changed,
    /// Lost: the place went too far from where it was claimed. This is about position only: a
    /// turn past `join_angle_deg` from the claim is `changed`.
    Drift,
    /// Lost: two holds came to be too close, and the other was earlier.
    Conflict,
}

/// An agent's claim on a cover spot. Write `want` only: claim a spot, `None` to release, another
/// spot to switch. `cover_update` writes every other field, each omitted when default.
///
/// ```yaml
/// components:
///   CoverHolder: {}
/// ```
///
/// # Example
/// ```
/// use ludion_components::{CoverHoldState, CoverHolder, CoverSpot};
///
/// let holder = CoverHolder {
///     want: Some(CoverSpot { place: 1, along: 0.5 }),
///     ..CoverHolder::default()
/// };
/// assert_eq!(holder.state, CoverHoldState::Idle);
/// assert_eq!(
///     serde_json::to_value(&holder).unwrap(),
///     serde_json::json!({ "want": { "place": 1, "along": 0.5 } })
/// );
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CoverHolder {
    /// The game's intent; `None` releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub want: Option<CoverSpot>,
    /// What came of it.
    #[serde(default, skip_serializing_if = "is_idle")]
    pub state: CoverHoldState,
    /// Why, when refused or lost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<CoverHoldReason>,
    /// Held: the spot now; its place id may differ from `want`'s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot: Option<CoverSpot>,
    /// Held: where the body stands now, the anchor matched each tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<[f32; 3]>,
    /// Held: the point at the claim; drift is measured from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<[f32; 3]>,
    /// Held: the place's facing at the claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facing: Option<[f32; 2]>,
    /// Held: the place's sources at the last match, for the loss reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(with = "EntityRefCollection<Vec<EntityRefSchema>>")]
    pub sources: Vec<EntityId>,
    /// The `want` this state belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed: Option<CoverSpot>,
    /// The game tick of the claim (held), the refusal or the loss.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub since: u64,
}

fn is_idle(v: &CoverHoldState) -> bool {
    *v == CoverHoldState::Idle
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_defaults_serialize_empty_and_a_want_alone_as_itself() {
        let holder: CoverHolder = serde_json::from_value(json!({})).unwrap();
        assert_eq!(holder, CoverHolder::default());
        assert_eq!(serde_json::to_value(&holder).unwrap(), json!({}));
        let wanting = CoverHolder {
            want: Some(CoverSpot {
                place: 3,
                along: 1.5,
            }),
            ..CoverHolder::default()
        };
        assert_eq!(
            serde_json::to_value(&wanting).unwrap(),
            json!({ "want": { "place": 3, "along": 1.5 } })
        );
    }

    #[test]
    fn unknown_fields_are_refused() {
        assert!(serde_json::from_value::<CoverHolder>(json!({ "wnat": null })).is_err());
        let spot = json!({ "want": { "place": 1, "along": 0.0, "side": 1 } });
        assert!(serde_json::from_value::<CoverHolder>(spot).is_err());
    }
}
