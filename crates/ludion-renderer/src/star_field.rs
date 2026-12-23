//! The frame data of the two far-field sky layers, the star field and the nebula, drawn by
//! `shaders/snippets/star_field.wgsl`. Both are pure functions of the view direction.
//!
//! ```
//! use ludion_renderer::{StarsData, star_field_lanes};
//!
//! let stars = StarsData {
//!     seed: 7,
//!     density: 0.6,
//!     brightness: 4.0,
//!     tint_variation: 0.5,
//! };
//! let lanes = star_field_lanes(Some(&stars), None);
//! assert_eq!(lanes.stars, [0.6, 4.0, 0.5, 0.0]);
//! assert_eq!(lanes.nebula_a[3], 0.0, "no nebula draws none");
//! ```

/// One frame's star field. A field that would draw nothing is stored as no data at all.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct StarsData {
    /// Picks the field.
    pub seed: u32,
    /// How many stars there are, `(0, 1]`.
    pub density: f32,
    /// Linear HDR peak of the brightest star, `> 0`.
    pub brightness: f32,
    /// How far star colours spread from white, `[0, 1]`.
    pub tint_variation: f32,
}

/// One frame's nebula. A nebula that would draw nothing is stored as no data at all.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct NebulaData {
    /// Picks the field.
    pub seed: u32,
    /// The two linear HDR colours the field blends between.
    pub colors: [[f32; 3]; 2],
    /// How much of the sky it covers, `(0, 1]`.
    pub coverage: f32,
    /// Angular size of the largest structures, in degrees.
    pub scale: f32,
}

/// The sky uniform's far-field lanes; an absent layer's are zero.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct StarFieldLanes {
    /// `(density, brightness, tint_variation, 0)`.
    pub stars: [f32; 4],
    /// `(colors[0], coverage)`.
    pub nebula_a: [f32; 4],
    /// `(colors[1], 1 / scale in radians)`.
    pub nebula_b: [f32; 4],
    /// `(stars' seed, nebula's seed, 0, 0)`.
    pub seeds: [u32; 4],
}

/// Packs both layers for the sky uniform.
pub fn star_field_lanes(stars: Option<&StarsData>, nebula: Option<&NebulaData>) -> StarFieldLanes {
    let mut lanes = StarFieldLanes::default();
    if let Some(s) = stars {
        lanes.stars = [s.density, s.brightness, s.tint_variation, 0.0];
        lanes.seeds[0] = s.seed;
    }
    if let Some(n) = nebula {
        let [a, b] = n.colors;
        lanes.nebula_a = [a[0], a[1], a[2], n.coverage];
        lanes.nebula_b = [b[0], b[1], b[2], 1.0 / n.scale.to_radians()];
        lanes.seeds[1] = n.seed;
    }
    lanes
}
