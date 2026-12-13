//! The rest state of a body that can move and gives cover while it does not.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Where `cover_update` has a kinematic or rigid body on a cover layer: counting its rest, or
/// settled and giving places at its settled pose. Engine-written and hashed, so a restore resumes
/// exactly. Poses are read from the physics world.
///
/// ```yaml
/// components:
///   CoverRest: {}
/// ```
///
/// # Example
/// ```
/// use ludion_components::CoverRest;
///
/// let fresh = CoverRest::default();
/// assert!(!fresh.settled);
/// assert_eq!(fresh.rotation, [0.0, 0.0, 0.0, 1.0]);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct CoverRest {
    /// The settled translation, or where the count started.
    pub translation: [f32; 3],
    /// The settled rotation, or where the count started, a quaternion `[x, y, z, w]`.
    pub rotation: [f32; 4],
    /// The translation read last tick.
    pub last_translation: [f32; 3],
    /// The rotation read last tick.
    pub last_rotation: [f32; 4],
    /// The time counted so far, in 1/65536 of a tick.
    pub rest: u32,
    /// Whether the body rests, and so gives places.
    pub settled: bool,
}

const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

impl Default for CoverRest {
    fn default() -> Self {
        Self {
            translation: [0.0; 3],
            rotation: IDENTITY,
            last_translation: [0.0; 3],
            last_rotation: IDENTITY,
            rest: 0,
            settled: false,
        }
    }
}
