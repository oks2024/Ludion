//! The CPU twin of the physical atmosphere's sunlight (`snippets/atmosphere.wgsl`): the planet's air
//! and what of the sun gets through it. Extract dims the scene's sun with [`sunlight`];
//! `air_matches_the_wgsl` pins the values to the shader. Edit this file and the WGSL together.
//! Lengths are in km and `r` is the distance from the planet's centre.
//!
//! The sim may call this module, so it obeys the sim determinism rules as
//! [`light_model`](crate::light_model) does: every transcendental goes through `ludion_core::math`.
//! It works in `f64`: at the planet's radius an `f32` steps by half a metre.

use ludion_core::math::f64::{cos, exp, sin};
use ludion_core::math::glam::Vec3;

/// The sun's angular half-width in radians, over which it sets.
pub const SUN_RADIUS: f64 = 0.0047;

/// The midpoint steps of [`transmittance`]'s integral, `atmosphere_lut.wgsl`'s count.
const TRANSMITTANCE_STEPS: u32 = 40;

/// How many fixed directions the atmosphere's ambient light is summed over.
pub const SKY_DIRECTIONS: u32 = 256;

/// Direction `i` of [`SKY_DIRECTIONS`], unit length, spread evenly over the sphere (a golden-angle
/// spiral from `+y` to `-y`). The GPU bake takes its directions from here, so a CPU sum of the
/// ambient light over them sums the same ones.
///
/// ```
/// use ludion_renderer::air::{SKY_DIRECTIONS, sky_direction};
///
/// assert!(sky_direction(0).y > 0.99);
/// assert!(sky_direction(SKY_DIRECTIONS - 1).y < -0.99);
/// ```
#[must_use]
pub fn sky_direction(i: u32) -> Vec3 {
    let y = 1.0 - 2.0 * (f64::from(i) + 0.5) / f64::from(SKY_DIRECTIONS);
    let r = (1.0 - y * y).max(0.0).sqrt();
    let phi = f64::from(i) * 2.399_963_229_728_653;
    Vec3::new((r * cos(phi)) as f32, y as f32, (r * sin(phi)) as f32)
}

/// The air around a planet.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Air {
    /// The planet's radius.
    pub bottom: f64,
    /// The radius the air ends at.
    pub top: f64,
    /// Rayleigh scattering per km at the ground, linear RGB.
    pub rayleigh_scattering: [f64; 3],
    /// The altitude over which the Rayleigh density falls by `e`.
    pub rayleigh_height: f64,
    /// Mie scattering per km at the ground.
    pub mie_scattering: f64,
    /// Mie extinction per km at the ground.
    pub mie_extinction: f64,
    /// The altitude over which the Mie density falls by `e`.
    pub mie_height: f64,
    /// The asymmetry of the Mie phase function.
    pub mie_g: f64,
    /// Ozone absorption per km at the layer's centre, linear RGB.
    pub ozone_absorption: [f64; 3],
    /// The ozone layer's centre altitude.
    pub ozone_centre: f64,
    /// The ozone layer's full width; its density is a tent over it.
    pub ozone_width: f64,
    /// The share of light the planet's ground reflects.
    pub ground_albedo: f64,
}

impl Air {
    /// The Earth's air (the Bruneton values).
    pub const EARTH: Air = Air {
        bottom: 6360.0,
        top: 6460.0,
        rayleigh_scattering: [5.802e-3, 13.558e-3, 33.1e-3],
        rayleigh_height: 8.0,
        mie_scattering: 3.996e-3,
        mie_extinction: 4.40e-3,
        mie_height: 1.2,
        mie_g: 0.8,
        ozone_absorption: [0.650e-3, 1.881e-3, 0.085e-3],
        ozone_centre: 25.0,
        ozone_width: 30.0,
        ground_albedo: 0.3,
    };
}

/// The air's coefficients at one radius, per km.
struct Medium {
    extinction: [f64; 3],
}

fn atmosphere_medium(air: &Air, r: f64) -> Medium {
    let h = (r - air.bottom).max(0.0);
    let rayleigh = exp(-h / air.rayleigh_height);
    let mie = exp(-h / air.mie_height);
    let ozone = (1.0 - (h - air.ozone_centre).abs() / (0.5 * air.ozone_width)).max(0.0);
    Medium {
        extinction: std::array::from_fn(|c| {
            air.rayleigh_scattering[c] * rayleigh
                + air.mie_extinction * mie
                + air.ozone_absorption[c] * ozone
        }),
    }
}

fn distance_to_top(air: &Air, r: f64, mu: f64) -> f64 {
    let discriminant = r * r * mu * mu - (r - air.top) * (r + air.top);
    (-r * mu + discriminant.max(0.0).sqrt()).max(0.0)
}

/// The zenith cosine of the geometric horizon seen from radius `r`.
fn horizon(air: &Air, r: f64) -> f64 {
    -((r - air.bottom) * (r + air.bottom)).max(0.0).sqrt() / r
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The share of light that crosses the air from the top to radius `r`, from a direction of zenith
/// cosine `mu`, linear RGB. The planet is not in the way: `mu` is at or above the horizon.
#[must_use]
pub fn transmittance(air: &Air, r: f64, mu: f64) -> [f64; 3] {
    let dt = distance_to_top(air, r, mu) / f64::from(TRANSMITTANCE_STEPS);
    let mut depth = [0.0; 3];
    for i in 0..TRANSMITTANCE_STEPS {
        let t = (f64::from(i) + 0.5) * dt;
        let here = (r * r + t * t + 2.0 * r * mu * t).max(0.0).sqrt();
        let medium = atmosphere_medium(air, here);
        for (sum, extinction) in depth.iter_mut().zip(medium.extinction) {
            *sum += extinction * dt;
        }
    }
    depth.map(|d| exp(-d))
}

/// What of the sun above the air reaches the ground, linear RGB, for a direction toward the sun
/// whose `y` is `to_sun_y`: exactly zero once the whole disc is under the horizon, and for a
/// non-finite input.
///
/// ```
/// use ludion_core::math::glam::Vec3;
/// use ludion_renderer::air::{Air, sunlight};
///
/// let noon = sunlight(&Air::EARTH, 1.0);
/// let dusk = sunlight(&Air::EARTH, 0.05);
/// assert!(dusk.x / dusk.z > noon.x / noon.z);
/// assert_eq!(sunlight(&Air::EARTH, -0.1), Vec3::ZERO);
/// ```
#[must_use]
pub fn sunlight(air: &Air, to_sun_y: f32) -> Vec3 {
    if !to_sun_y.is_finite() {
        return Vec3::ZERO;
    }
    let mu = f64::from(to_sun_y);
    let r = air.bottom + 0.001;
    let horizon = horizon(air, r);
    let lit = smoothstep(-SUN_RADIUS, SUN_RADIUS, mu - horizon);
    let through = transmittance(air, r, mu.max(horizon + 1e-4));
    let [x, y, z] = through.map(|t| (t * lit) as f32);
    Vec3::new(x, y, z)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sun's light with its centre `degrees` above the horizontal.
    fn at(degrees: f64) -> Vec3 {
        let y = ludion_core::math::f64::sin(degrees * std::f64::consts::PI / 180.0);
        sunlight(&Air::EARTH, y as f32)
    }

    fn numbers(value: &str) -> Vec<f64> {
        let value = value.trim().trim_end_matches('u');
        let inside = value
            .strip_prefix("vec3<f32>(")
            .and_then(|v| v.strip_suffix(')'))
            .unwrap_or(value);
        inside
            .split(',')
            .map(|n| n.trim().parse().unwrap_or_else(|_| panic!("number: {n}")))
            .collect()
    }

    #[test]
    fn air_matches_the_wgsl() {
        const NOT_AIR: [&str; 3] = [
            "ATMOSPHERE_STEPS",
            "ATMOSPHERE_PI",
            "ATMOSPHERE_GROUND_BLEND",
        ];
        let air = Air::EARTH;
        let mut want: Vec<(&str, Vec<f64>)> = vec![
            ("BOTTOM", vec![air.bottom]),
            ("TOP", vec![air.top]),
            ("RAYLEIGH_SCATTERING", air.rayleigh_scattering.to_vec()),
            ("RAYLEIGH_HEIGHT", vec![air.rayleigh_height]),
            ("MIE_SCATTERING", vec![air.mie_scattering]),
            ("MIE_EXTINCTION", vec![air.mie_extinction]),
            ("MIE_HEIGHT", vec![air.mie_height]),
            ("MIE_G", vec![air.mie_g]),
            ("OZONE_ABSORPTION", air.ozone_absorption.to_vec()),
            ("OZONE_CENTRE", vec![air.ozone_centre]),
            ("OZONE_WIDTH", vec![air.ozone_width]),
            ("GROUND_ALBEDO", vec![air.ground_albedo]),
            ("SUN_RADIUS", vec![SUN_RADIUS]),
        ];
        let snippet = include_str!("shaders/snippets/atmosphere.wgsl");
        for line in snippet.lines() {
            let Some(rest) = line.strip_prefix("const ATMOSPHERE_") else {
                continue;
            };
            let (name, rest) = rest.split_once(':').expect("a typed constant");
            if NOT_AIR.contains(&format!("ATMOSPHERE_{name}").as_str()) {
                continue;
            }
            let value = rest.split_once('=').expect("a value").1;
            let index = want
                .iter()
                .position(|(n, _)| *n == name)
                .unwrap_or_else(|| panic!("ATMOSPHERE_{name} is not compared"));
            assert_eq!(
                numbers(value.trim().trim_end_matches(';')),
                want.remove(index).1,
                "ATMOSPHERE_{name}"
            );
        }
        assert!(want.is_empty(), "missing from the shader: {want:?}");
    }

    #[test]
    fn noon_is_near_white() {
        let noon = at(90.0);
        let want = Vec3::new(0.94, 0.87, 0.76);
        assert!((noon - want).abs().max_element() < 0.03, "{noon}");
    }

    #[test]
    fn a_low_sun_is_orange() {
        let low = at(3.0);
        assert!(low.x > low.y && low.y > low.z, "{low}");
    }

    #[test]
    fn the_light_only_falls_as_the_sun_does() {
        let mut above = at(90.0);
        for step in 1..=1820 {
            let degrees = 90.0 - f64::from(step) * 0.05;
            let here = at(degrees);
            assert!(here.cmple(above).all(), "{degrees}: {here} over {above}");
            above = here;
        }
    }

    #[test]
    fn nothing_gets_through_below_the_horizon() {
        for degrees in [-0.5, -1.0, -8.0, -45.0, -90.0] {
            assert_eq!(at(degrees), Vec3::ZERO, "{degrees}");
        }
        assert_eq!(sunlight(&Air::EARTH, f32::NAN), Vec3::ZERO);
        assert_eq!(sunlight(&Air::EARTH, f32::INFINITY), Vec3::ZERO);
    }

    #[test]
    fn another_air_gives_another_light() {
        let thick = Air {
            mie_extinction: 2.0 * Air::EARTH.mie_extinction,
            ..Air::EARTH
        };
        assert_ne!(sunlight(&thick, 0.5), sunlight(&Air::EARTH, 0.5));
    }
}
