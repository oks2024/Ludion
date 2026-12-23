//! The frame data of the sky bodies, the discs at infinity drawn by `shaders/snippets/sky_body.wgsl`,
//! and the lanes the sky uniform takes them in. Colours are resolved here, so the shader needs no
//! light colour.
//!
//! ```
//! use ludion_core::math::glam::Vec3;
//! use ludion_renderer::{SkyBodyData, sky_body_lanes};
//!
//! let moon = SkyBodyData {
//!     direction: Vec3::Y,
//!     half_angle: 0.02,
//!     lit: true,
//!     colors: [[0.5; 3], [0.1; 3]],
//!     rim_color: [0.0; 3],
//!     rim_width: 0.0,
//!     on_sun: false,
//! };
//! let lanes = sky_body_lanes(&[moon], Some(Vec3::splat(2.0)), false, |_| Vec3::ONE);
//! assert_eq!(lanes[0], [0.0, 1.0, 0.0, 0.02]);
//! assert_eq!(lanes[1], [1.0, 1.0, 1.0, 1.0]);
//! ```

use ludion_core::math::glam::Vec3;

/// The most bodies one sky draws.
pub const MAX_SKY_BODIES: usize = 8;
const _: () = assert!(crate::shader_gen::MAX_SKY_BODIES as usize == MAX_SKY_BODIES);

/// One frame's sky body.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SkyBodyData {
    /// Unit direction toward its centre.
    pub direction: Vec3,
    /// Half the angle it covers, in radians.
    pub half_angle: f32,
    /// Lit by the sun, so it shows a phase.
    pub lit: bool,
    /// Emissive: the centre's and the limb's radiance. Lit: the albedo and the unlit side's radiance.
    pub colors: [[f32; 3]; 2],
    /// The glow's radiance at the edge.
    pub rim_color: [f32; 3],
    /// How far the glow reaches, in body radii; `0` has none.
    pub rim_width: f32,
    /// It takes the light's place: the authored disc is not drawn.
    pub on_sun: bool,
}

/// Packs the first [`MAX_SKY_BODIES`] bodies, four lanes each: `(direction, half angle)`,
/// `(colors[0], lit)`, `(colors[1], rim width)` and `(rim colour, 0)`.
///
/// `above` is the sun's colour above the air, `None` without a sun. A lit body's albedo and rim take
/// it; a body on the sun takes it on every colour, once, when `under_air`. `through` is what the air
/// lets through toward a direction's `y`, for a machine that does not apply the air per pixel.
pub fn sky_body_lanes(
    bodies: &[SkyBodyData],
    above: Option<Vec3>,
    under_air: bool,
    through: impl Fn(f32) -> Vec3,
) -> [[f32; 4]; MAX_SKY_BODIES * 4] {
    let mut lanes = [[0.0; 4]; MAX_SKY_BODIES * 4];
    let sun = above.unwrap_or(Vec3::ZERO);
    for (body, lane) in bodies.iter().zip(lanes.chunks_exact_mut(4)) {
        let followed = body.on_sun && under_air;
        let air = through(body.direction.y);
        let lit_by = if body.lit || followed { sun } else { Vec3::ONE };
        let own = if followed { sun } else { Vec3::ONE };
        let front = Vec3::from(body.colors[0]) * lit_by * air;
        let back = Vec3::from(body.colors[1]) * own * air;
        let rim = Vec3::from(body.rim_color) * lit_by * air;
        lane[0] = body.direction.extend(body.half_angle).to_array();
        lane[1] = front.extend(f32::from(u8::from(body.lit))).to_array();
        lane[2] = back.extend(body.rim_width).to_array();
        lane[3] = rim.extend(0.0).to_array();
    }
    lanes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(lit: bool, on_sun: bool) -> SkyBodyData {
        SkyBodyData {
            direction: Vec3::X,
            half_angle: 0.1,
            lit,
            colors: [[1.0; 3], [0.5; 3]],
            rim_color: [0.25; 3],
            rim_width: 0.2,
            on_sun,
        }
    }

    /// The three colours' first channel: `colors[0]`, `colors[1]`, the rim.
    fn colours(body: SkyBodyData, above: Option<f32>, under_air: bool, through: f32) -> [f32; 3] {
        let above = above.map(Vec3::splat);
        let lanes = sky_body_lanes(&[body], above, under_air, |_| Vec3::splat(through));
        [lanes[1][0], lanes[2][0], lanes[3][0]]
    }

    #[test]
    fn colours_follow_the_body_and_the_sky() {
        // A plain body is its authored colours, whatever the sun.
        assert_eq!(
            colours(body(false, false), Some(4.0), true, 1.0),
            [1.0, 0.5, 0.25]
        );
        // A lit one takes the sun on its albedo and rim, and keeps only the unlit side without one.
        assert_eq!(
            colours(body(true, false), Some(4.0), false, 1.0),
            [4.0, 0.5, 1.0]
        );
        assert_eq!(
            colours(body(true, false), None, false, 1.0),
            [0.0, 0.5, 0.0]
        );
        // On the sun: as authored under a gradient, the sun's under the air, once when also lit.
        assert_eq!(
            colours(body(false, true), Some(4.0), false, 1.0),
            [1.0, 0.5, 0.25]
        );
        assert_eq!(
            colours(body(false, true), Some(4.0), true, 1.0),
            [4.0, 2.0, 1.0]
        );
        assert_eq!(
            colours(body(true, true), Some(4.0), true, 1.0),
            [4.0, 2.0, 1.0]
        );
        // The air multiplies all three.
        assert_eq!(
            colours(body(false, false), None, false, 0.5),
            [0.5, 0.25, 0.125]
        );
    }

    #[test]
    fn a_ninth_body_takes_no_lane_and_an_empty_list_is_zero() {
        let lanes = sky_body_lanes(&[body(false, false); 9], None, false, |_| Vec3::ONE);
        assert_eq!(lanes[28][3], 0.1);
        let none = sky_body_lanes(&[], None, false, |_| Vec3::ONE);
        assert_eq!(none, [[0.0; 4]; 32]);
    }
}
