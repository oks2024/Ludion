//! A ground-marker wedge's per-bearing outer radius, `GroundMarkerShape::Wedge::outer_profile`.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The most entries an [`OuterProfile`] holds.
pub const MAX_OUTER_PROFILE: usize = 64;

/// Outer radii over bins spaced evenly across a wedge's arc, the first and last on its two edges,
/// linearly interpolated between them. Bin `0` is the `-half_angle` edge (local `z < 0`). Empty
/// (the default) is a plain wedge.
///
/// # Example
/// ```
/// use ludion_components::OuterProfile;
///
/// let profile = OuterProfile::new(&[4.0, 8.0, 4.0]).unwrap();
/// let half = 0.5;
/// assert_eq!(profile.radius_at(-half, half), 4.0);
/// assert_eq!(profile.radius_at(0.0, half), 8.0);
/// assert_eq!(profile.radius_at(half / 2.0, half), 6.0);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OuterProfile {
    len: u8,
    /// Unused slots are always `0.0`, so the derived equality is exact.
    radii: [f32; MAX_OUTER_PROFILE],
}

impl Default for OuterProfile {
    fn default() -> Self {
        OuterProfile {
            len: 0,
            radii: [0.0; MAX_OUTER_PROFILE],
        }
    }
}

impl OuterProfile {
    /// The profile holding `radii`, or `None` past [`MAX_OUTER_PROFILE`] entries.
    pub fn new(radii: &[f32]) -> Option<Self> {
        let mut profile = Self::default();
        profile.radii.get_mut(..radii.len())?.copy_from_slice(radii);
        profile.len = radii.len() as u8;
        Some(profile)
    }

    /// The entries, in bin order.
    pub fn as_slice(&self) -> &[f32] {
        &self.radii[..usize::from(self.len)]
    }

    /// Whether there are no entries: a plain wedge.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The outer radius on the bearing `angle_rad` (`atan2(z, x)` in the marker's local XZ plane,
    /// clamped to the arc) of a wedge of half-angle `half_angle_rad`. One entry is a constant; an
    /// empty profile has no radius and answers `0.0`.
    pub fn radius_at(&self, angle_rad: f32, half_angle_rad: f32) -> f32 {
        let n = usize::from(self.len);
        if n < 2 {
            return self.radii[0];
        }
        let a = angle_rad.clamp(-half_angle_rad, half_angle_rad);
        let t = (a + half_angle_rad) / (2.0 * half_angle_rad) * (n - 1) as f32;
        let i0 = (t.floor() as usize).min(n - 2);
        let f = t - i0 as f32;
        // Not `mix`: equal entries must give exactly that radius.
        self.radii[i0] + (self.radii[i0 + 1] - self.radii[i0]) * f
    }
}

impl Serialize for OuterProfile {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.as_slice())
    }
}

impl<'de> Deserialize<'de> for OuterProfile {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;
        impl<'de> Visitor<'de> for Entries {
            type Value = OuterProfile;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                write!(f, "a list of at most {MAX_OUTER_PROFILE} radii")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<OuterProfile, A::Error> {
                let mut profile = OuterProfile::default();
                while let Some(radius) = seq.next_element::<f32>()? {
                    let slot =
                        profile
                            .radii
                            .get_mut(usize::from(profile.len))
                            .ok_or_else(|| {
                                de::Error::custom(format_args!(
                                    "outer_profile holds at most {MAX_OUTER_PROFILE} entries"
                                ))
                            })?;
                    *slot = radius;
                    profile.len += 1;
                }
                Ok(profile)
            }
        }
        deserializer.deserialize_seq(Entries)
    }
}

/// A list of numbers with no `maxItems`: the length bound is a semantic diagnostic (`L2113`), which
/// only runs on a schema-clean value.
impl JsonSchema for OuterProfile {
    fn schema_name() -> Cow<'static, str> {
        "OuterProfile".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        schemars::json_schema!({
            "type": "array",
            "items": { "type": "number", "format": "float" }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_between_edge_anchored_bins() {
        let p = OuterProfile::new(&[2.0, 6.0, 4.0, 8.0, 3.0]).unwrap();
        let half = 1.0_f32;
        for (i, &r) in p.as_slice().iter().enumerate() {
            let a = -half + i as f32 * 2.0 * half / 4.0;
            assert_eq!(p.radius_at(a, half), r, "bin {i}");
        }
        assert_eq!(p.radius_at(-0.75, half), 4.0);
        assert_eq!(p.radius_at(0.75, half), 5.5);
        // Bearings outside the arc take the edge's radius.
        assert_eq!(p.radius_at(-3.0, half), 2.0);
        assert_eq!(p.radius_at(3.0, half), 3.0);
    }

    #[test]
    fn one_entry_is_a_constant_and_equal_entries_are_exact() {
        let one = OuterProfile::new(&[5.5]).unwrap();
        for a in [-1.0, 0.0, 0.37, 1.0] {
            assert_eq!(one.radius_at(a, 1.0), 5.5);
        }
        let equal = OuterProfile::new(&[7.3; 11]).unwrap();
        for i in 0..100 {
            let a = -0.6 + i as f32 * 0.012;
            assert_eq!(equal.radius_at(a, 0.6).to_bits(), 7.3_f32.to_bits());
        }
    }

    #[test]
    fn holds_at_most_the_maximum() {
        assert!(OuterProfile::new(&[1.0; MAX_OUTER_PROFILE]).is_some());
        assert!(OuterProfile::new(&[1.0; MAX_OUTER_PROFILE + 1]).is_none());
        assert!(OuterProfile::new(&[]).unwrap().is_empty());
        let too_long = serde_json::json!(vec![1.0; MAX_OUTER_PROFILE + 1]);
        let err = serde_json::from_value::<OuterProfile>(too_long).unwrap_err();
        assert!(err.to_string().contains("at most 64 entries"), "{err}");
    }

    #[test]
    fn serializes_as_a_list_of_the_used_entries() {
        let p = OuterProfile::new(&[1.5, 2.5]).unwrap();
        let json = serde_json::to_value(p).unwrap();
        assert_eq!(json, serde_json::json!([1.5, 2.5]));
        assert_eq!(serde_json::from_value::<OuterProfile>(json).unwrap(), p);
    }
}
