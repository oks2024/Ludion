//! The CPU twin of the physical atmosphere (`snippets/atmosphere.wgsl`): the planet's air, what of
//! the sun gets through it and the light of the sky. Extract dims the scene's sun with [`sunlight`];
//! [`AirSky`] is the sky a machine that draws no atmosphere makes its gradient from, and, under
//! either quality, what an atmosphere scene's clouds take their colour from and its stars fade by.
//! `air_matches_the_wgsl` pins the values to the shader. Edit this file and the WGSL together.
//! Lengths are in km and `r` is the distance from the planet's centre.
//!
//! The sim may call this module, so it obeys the sim determinism rules as
//! [`light_model`](crate::light_model) does: every transcendental goes through `ludion_core::math`.
//! It works in `f64`: at the planet's radius an `f32` steps by half a metre.

use ludion_core::math::f64::{cos, exp, log2, sin};
use ludion_core::math::glam::Vec3;

/// The sun's angular half-width in radians, over which it sets.
pub const SUN_RADIUS: f64 = 0.0047;

/// The midpoint steps of [`transmittance`]'s integral, `atmosphere_lut.wgsl`'s count.
const TRANSMITTANCE_STEPS: u32 = 40;
/// The steps along each ray of the multiple-scattering integral.
const MULTISCATTER_STEPS: u32 = 20;
/// The sphere is sampled on a grid of this many azimuths by this many heights.
const MULTISCATTER_GRID: u32 = 8;
/// The quadratic steps along a view ray.
const SKY_STEPS: u32 = 32;
/// How far below the horizon the planet's own ground has fully taken over, in the ray's `y`.
const GROUND_BLEND: f64 = 0.15;
/// The sky's radiance per unit of the sun's colour: its irradiance over pi.
const SKY_GAIN: f64 = std::f64::consts::PI;

/// The sizes of the transmittance and multiple-scattering tables.
pub(crate) const TRANSMITTANCE_SIZE: [u32; 2] = [256, 64];
pub(crate) const MULTISCATTER_SIZE: [u32; 2] = [32, 32];

/// The headings, counted from the sun's over half a turn, and the heights the horizon colour is
/// fitted over.
const HEADINGS: u32 = 8;
const FIT_HEIGHTS: [f64; 2] = [0.1, 0.35];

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
    rayleigh: [f64; 3],
    mie: f64,
    extinction: [f64; 3],
}

fn atmosphere_medium(air: &Air, r: f64) -> Medium {
    let h = (r - air.bottom).max(0.0);
    let rayleigh = exp(-h / air.rayleigh_height);
    let mie = exp(-h / air.mie_height);
    let ozone = (1.0 - (h - air.ozone_centre).abs() / (0.5 * air.ozone_width)).max(0.0);
    Medium {
        rayleigh: air.rayleigh_scattering.map(|s| s * rayleigh),
        mie: air.mie_scattering * mie,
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

/// The share of a sky body's light that reaches the ground, linear RGB, for a direction toward its
/// centre whose `y` is `to_body_y`; zero for a non-finite input. Unlike [`sunlight`] it does not
/// fade out below the horizon, where it holds the horizon's value: a wide body's upper half still
/// shows after its centre has set.
///
/// ```
/// use ludion_renderer::air::{Air, body_light};
///
/// let high = body_light(&Air::EARTH, 0.9);
/// let low = body_light(&Air::EARTH, 0.05);
/// assert!(low.x / low.z > high.x / high.z);
/// ```
#[must_use]
pub fn body_light(air: &Air, to_body_y: f32) -> Vec3 {
    if !to_body_y.is_finite() {
        return Vec3::ZERO;
    }
    let r = air.bottom + 0.001;
    let mu = f64::from(to_body_y).max(horizon(air, r) + 1e-4);
    let [x, y, z] = transmittance(air, r, mu).map(|t| t as f32);
    Vec3::new(x, y, z)
}

fn hits_ground(air: &Air, r: f64, mu: f64) -> bool {
    mu < 0.0 && r * r * mu * mu - (r - air.bottom) * (r + air.bottom) >= 0.0
}

/// Distance to where the ray leaves the air: the ground or the top.
fn ray_length(air: &Air, r: f64, mu: f64) -> f64 {
    if hits_ground(air, r, mu) {
        let discriminant = r * r * mu * mu - (r - air.bottom) * (r + air.bottom);
        (-r * mu - discriminant.max(0.0).sqrt()).max(0.0)
    } else {
        distance_to_top(air, r, mu)
    }
}

/// A bilinear read at `(x, y)` in texels from the first texel's centre, clamped to the edges.
fn bilinear(table: &[[f64; 3]], size: [u32; 2], x: f64, y: f64) -> [f64; 3] {
    let [w, h] = size.map(|n| n as usize);
    let x = x.clamp(0.0, (w - 1) as f64);
    let y = y.clamp(0.0, (h - 1) as f64);
    let (i, j) = (x as usize, y as usize);
    let (i1, j1) = ((i + 1).min(w - 1), (j + 1).min(h - 1));
    let (f, g) = (x - i as f64, y - j as f64);
    std::array::from_fn(|c| {
        let low = table[j * w + i][c] * (1.0 - f) + table[j * w + i1][c] * f;
        let high = table[j1 * w + i][c] * (1.0 - f) + table[j1 * w + i1][c] * f;
        low * (1.0 - g) + high * g
    })
}

/// The transmittance table's mapping covers the rays that reach the top, from the zenith to the
/// horizon.
fn transmittance_table(air: &Air) -> Vec<[f64; 3]> {
    let [w, h] = TRANSMITTANCE_SIZE;
    let height = ((air.top - air.bottom) * (air.top + air.bottom)).sqrt();
    let mut table = Vec::with_capacity((w * h) as usize);
    for j in 0..h {
        for i in 0..w {
            let u = (f64::from(i) + 0.5) / f64::from(w);
            let rho = height * (f64::from(j) + 0.5) / f64::from(h);
            let r = (rho * rho + air.bottom * air.bottom).sqrt();
            let nearest = air.top - r;
            let d = nearest + u * (rho + height - nearest);
            let mu = if d > 0.0 {
                ((height * height - rho * rho - d * d) / (2.0 * r * d)).clamp(-1.0, 1.0)
            } else {
                1.0
            };
            table.push(transmittance(air, r, mu));
        }
    }
    table
}

/// The share of the sun's light that reaches radius `r` with the sun's centre at zenith cosine `mu`,
/// read from the transmittance table.
fn table_sunlight(air: &Air, table: &[[f64; 3]], r: f64, mu: f64) -> [f64; 3] {
    let horizon = horizon(air, r);
    let lit = smoothstep(-SUN_RADIUS, SUN_RADIUS, mu - horizon);
    if lit == 0.0 {
        return [0.0; 3];
    }
    let mu = mu.max(horizon + 1e-4);
    let height = ((air.top - air.bottom) * (air.top + air.bottom)).sqrt();
    let rho = ((r - air.bottom) * (r + air.bottom)).max(0.0).sqrt();
    let nearest = air.top - r;
    let u = (distance_to_top(air, r, mu) - nearest) / (rho + height - nearest);
    let [w, h] = TRANSMITTANCE_SIZE;
    let x = u * f64::from(w) - 0.5;
    let y = rho / height * f64::from(h) - 0.5;
    bilinear(table, TRANSMITTANCE_SIZE, x, y).map(|t| t * lit)
}

/// Hillaire's multiple scattering over radius (rows) and the sun's zenith cosine (columns), the edge
/// texels on the ends of both ranges. The medium along a ray does not depend on the sun, so each ray
/// is marched once and lit for every column; the sun is in the x-y plane, so half the azimuths stand
/// for both.
fn multiscatter_table(air: &Air, transmittance: &[[f64; 3]]) -> Vec<[f64; 3]> {
    let [w, h] = MULTISCATTER_SIZE.map(|n| n as usize);
    let pi = std::f64::consts::PI;
    let isotropic = 1.0 / (4.0 * pi);
    let grid = f64::from(MULTISCATTER_GRID);
    let azimuths: Vec<f64> = (0..MULTISCATTER_GRID / 2)
        .map(|i| cos(2.0 * pi * (f64::from(i) + 0.5) / grid))
        .collect();
    let suns: Vec<(f64, f64)> = (0..w)
        .map(|i| {
            let mu = 2.0 * (i as f64 / (w - 1) as f64) - 1.0;
            ((1.0 - mu * mu).max(0.0).sqrt(), mu)
        })
        .collect();
    let mut table = Vec::with_capacity(w * h);
    for row in 0..h {
        let r0 = air.bottom + row as f64 / (h - 1) as f64 * (air.top - air.bottom);
        let mut second = vec![[0.0; 3]; w];
        let mut kept = [0.0; 3];
        for j in 0..MULTISCATTER_GRID {
            let y = 1.0 - 2.0 * (f64::from(j) + 0.5) / grid;
            let flat = (1.0 - y * y).max(0.0).sqrt();
            let length = ray_length(air, r0, y);
            let dt = length / f64::from(MULTISCATTER_STEPS);
            let mut throughput = [1.0; 3];
            for s in 0..MULTISCATTER_STEPS {
                let t = (f64::from(s) + 0.5) * dt;
                let (px, py) = (flat * t, r0 + y * t);
                let r = (px * px + py * py).sqrt();
                let medium = atmosphere_medium(air, r);
                let step = medium.extinction.map(|e| exp(-e * dt));
                let weight: [f64; 3] = std::array::from_fn(|c| {
                    throughput[c] * (medium.rayleigh[c] + medium.mie) * (1.0 - step[c])
                        / medium.extinction[c].max(1e-9)
                });
                for c in 0..3 {
                    kept[c] += grid * weight[c];
                    throughput[c] *= step[c];
                }
                for (sum, &(sun_x, sun_y)) in second.iter_mut().zip(&suns) {
                    for &azimuth in &azimuths {
                        let mu = (px * azimuth * sun_x + py * sun_y) / r;
                        let sun = table_sunlight(air, transmittance, r, mu);
                        for c in 0..3 {
                            sum[c] += 2.0 * weight[c] * sun[c] * isotropic;
                        }
                    }
                }
            }
            if hits_ground(air, r0, y) {
                let (px, py) = (flat * length, r0 + y * length);
                let r = (px * px + py * py).sqrt();
                for (sum, &(sun_x, sun_y)) in second.iter_mut().zip(&suns) {
                    for &azimuth in &azimuths {
                        let mu = (px * azimuth * sun_x + py * sun_y) / r;
                        let sun = table_sunlight(air, transmittance, air.bottom, mu);
                        for c in 0..3 {
                            sum[c] +=
                                2.0 * throughput[c] * sun[c] * mu.max(0.0) * air.ground_albedo / pi;
                        }
                    }
                }
            }
        }
        let samples = grid * grid;
        for sum in second {
            table.push(std::array::from_fn(|c| {
                sum[c] / samples / (1.0 - kept[c] / samples).max(1e-3)
            }));
        }
    }
    table
}

fn rayleigh_phase(c: f64) -> f64 {
    3.0 / (16.0 * std::f64::consts::PI) * (1.0 + c * c)
}

/// Cornette-Shanks.
fn mie_phase(air: &Air, c: f64) -> f64 {
    let g = air.mie_g;
    let k = 3.0 / (8.0 * std::f64::consts::PI) * (1.0 - g * g) / (2.0 + g * g);
    let x = (1.0 + g * g - 2.0 * g * c).max(1e-4);
    k * (1.0 + c * c) / (x * x.sqrt())
}

/// The three colours of a sky gradient, per unit of the sun's colour.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SkyColours {
    /// Straight up.
    pub zenith: [f32; 3],
    /// Level.
    pub horizon: [f32; 3],
    /// Straight down.
    pub ground: [f32; 3],
}

/// How much of the authored sky shows under the air, for a sun whose direction has this `y`: none
/// with the sun up, all of it from about 6 degrees below the horizon.
#[must_use]
pub fn night(to_sun_y: f32) -> f32 {
    (1.0 - smoothstep(-0.1, 0.0, f64::from(to_sun_y))) as f32
}

/// What one sun height gives the sky: its gradient and how bright the clouds are under it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct AirLight {
    /// The gradient of [`AirSky::gradient`].
    pub sky: SkyColours,
    /// Per channel, the light arriving from all sides for a sun at this height over the light for a
    /// sun overhead, both for a sun of colour 1: what a cloud's colour is scaled by.
    pub clouds: [f32; 3],
}

/// The share of a star layer's brightness that shows against a sky whose zenith is `sky`, with the
/// sun's colour applied, when the layer's brightest channel is `brightest`: 1 in the dark, 0 once
/// the sky is within 500 times of the layer, smooth over the logarithm of their ratio between.
///
/// ```
/// use ludion_renderer::air::far_share;
///
/// assert_eq!(far_share([0.5; 3], 4.0), 0.0);
/// assert_eq!(far_share([0.0; 3], 4.0), 1.0);
/// ```
#[must_use]
pub fn far_share(sky: [f32; 3], brightest: f32) -> f32 {
    let luminance = 0.2126 * sky[0] + 0.7152 * sky[1] + 0.0722 * sky[2];
    let x = f64::from(luminance / brightest);
    if !x.is_finite() || x <= 0.0 {
        return 1.0;
    }
    (1.0 - smoothstep(log2(1e-4), log2(2e-3), log2(x))) as f32
}

/// The light of the sky over an [`Air`], seen from 1 m up, for a sun of colour 1: without the sun's
/// disc and without the night. Its sums over [`sky_direction`] give the ambient light. Building it
/// fills the two look-up tables, tens of milliseconds, so keep it.
///
/// ```
/// use ludion_core::math::glam::Vec3;
/// use ludion_renderer::air::{Air, AirSky};
///
/// let sky = AirSky::new(&Air::EARTH);
/// let [r, _, b] = sky.radiance(Vec3::Y, Vec3::Y);
/// assert!(b > r, "a noon zenith is blue");
/// let dusk = sky.gradient(0.0);
/// assert!(dusk.horizon[0] > dusk.horizon[2], "a sunset horizon is warm");
/// ```
pub struct AirSky {
    air: Air,
    transmittance: Vec<[f64; 3]>,
    multiscatter: Vec<[f64; 3]>,
    /// The light arriving from all sides for a sun overhead.
    overhead: [f32; 3],
}

impl AirSky {
    /// Fills the tables of `air`.
    #[must_use]
    pub fn new(air: &Air) -> AirSky {
        let transmittance = transmittance_table(air);
        let multiscatter = multiscatter_table(air, &transmittance);
        let mut sky = AirSky {
            air: *air,
            transmittance,
            multiscatter,
            overhead: [0.0; 3],
        };
        sky.overhead = sky.level(1.0, &sky.gradient(1.0));
        sky
    }

    /// The light arriving from all sides, as a scattering cloud sees it, for a sun of colour 1 at
    /// height `y` whose gradient is `sky`: the sun through the air, and the gradient over the upper
    /// hemisphere.
    fn level(&self, y: f32, sky: &SkyColours) -> [f32; 3] {
        let sun = sunlight(&self.air, y).to_array();
        std::array::from_fn(|c| sun[c] + 2.0 * (sky.horizon[c] / 3.0 + 2.0 * sky.zenith[c] / 3.0))
    }

    /// The gradient and the clouds' share of their overhead light for a sun at height `to_sun_y`.
    /// All zero for a non-finite input.
    ///
    /// ```
    /// use ludion_renderer::air::{Air, AirSky};
    ///
    /// let sky = AirSky::new(&Air::EARTH);
    /// let dusk = sky.light(0.1);
    /// assert!(dusk.clouds[0] < 0.7 && dusk.clouds[0] > dusk.clouds[2]);
    /// ```
    #[must_use]
    pub fn light(&self, to_sun_y: f32) -> AirLight {
        let sky = self.gradient(to_sun_y);
        if !to_sun_y.is_finite() {
            return AirLight {
                sky,
                clouds: [0.0; 3],
            };
        }
        let level = self.level(to_sun_y.clamp(-1.0, 1.0), &sky);
        let clouds = std::array::from_fn(|c| {
            if self.overhead[c] > 1e-9 {
                level[c] / self.overhead[c]
            } else {
                0.0
            }
        });
        AirLight { sky, clouds }
    }

    /// The sky's radiance along `dir` with the sun toward `to_sun`, both unit vectors, linear RGB.
    /// Zero for a non-finite input.
    #[must_use]
    pub fn radiance(&self, dir: Vec3, to_sun: Vec3) -> [f64; 3] {
        if !dir.is_finite() || !to_sun.is_finite() {
            return [0.0; 3];
        }
        let wide = |v: Vec3| v.to_array().map(f64::from);
        self.background(wide(dir), wide(to_sun))
    }

    /// The gradient nearest to this sky with the sun's direction at height `to_sun_y`: the zenith and
    /// the ground are the radiance straight up and down, and the horizon is fitted so that the
    /// gradient's curve passes near the sky over the low heights. All zero for a non-finite input.
    #[must_use]
    pub fn gradient(&self, to_sun_y: f32) -> SkyColours {
        let narrow = |v: [f64; 3]| v.map(|x| x as f32);
        if !to_sun_y.is_finite() {
            return SkyColours {
                zenith: [0.0; 3],
                horizon: [0.0; 3],
                ground: [0.0; 3],
            };
        }
        let y = f64::from(to_sun_y).clamp(-1.0, 1.0);
        let sun = [(1.0 - y * y).sqrt(), y, 0.0];
        let zenith = self.background([0.0, 1.0, 0.0], sun);
        let ground = self.background([0.0, -1.0, 0.0], sun);
        let mut above = [0.0; 3];
        let mut weight = 0.0;
        for height in FIT_HEIGHTS {
            let flat = (1.0 - height * height).sqrt();
            let mut root = [0.0; 3];
            for i in 0..HEADINGS {
                let heading = (f64::from(i) + 0.5) / f64::from(HEADINGS) * std::f64::consts::PI;
                let dir = [flat * cos(heading), height, flat * sin(heading)];
                let radiance = self.background(dir, sun);
                for c in 0..3 {
                    root[c] += radiance[c].max(0.0).sqrt() / f64::from(HEADINGS);
                }
            }
            let t = height.sqrt();
            for c in 0..3 {
                above[c] += (root[c] * root[c] - t * zenith[c]) * (1.0 - t);
            }
            weight += (1.0 - t) * (1.0 - t);
        }
        SkyColours {
            zenith: narrow(zenith),
            horizon: narrow(above.map(|a| (a / weight).max(0.0))),
            ground: narrow(ground),
        }
    }

    /// `atmosphere_background` seen from 1 m for a sun of colour 1: rays just under the horizon take
    /// the light of the horizon itself and give way to the ground over [`GROUND_BLEND`].
    fn background(&self, dir: [f64; 3], sun: [f64; 3]) -> [f64; 3] {
        let r = self.air.bottom + 0.001;
        let horizon = horizon(&self.air, r);
        let ground = smoothstep(0.0, GROUND_BLEND, horizon - dir[1]);
        let mut light = [0.0; 3];
        if ground < 1.0 {
            let mut lifted = dir;
            let y = horizon + 1e-4;
            if dir[1] < y {
                let flat = (dir[0] * dir[0] + dir[2] * dir[2]).max(1e-12);
                let k = ((1.0 - y * y) / flat).sqrt();
                lifted = [dir[0] * k, y, dir[2] * k];
            }
            light = self.march(lifted, r, sun);
        }
        if ground > 0.0 {
            let under = self.march(dir, r, sun);
            light = std::array::from_fn(|c| light[c] * (1.0 - ground) + under[c] * ground);
        }
        light.map(|l| l * SKY_GAIN)
    }

    /// `atmosphere_sky`: the air's in-scattering along a ray from radius `r0`, plus the planet's lit
    /// ground where the ray reaches it, for a sun of unit irradiance.
    fn march(&self, dir: [f64; 3], r0: f64, sun: [f64; 3]) -> [f64; 3] {
        let air = &self.air;
        let t_max = ray_length(air, r0, dir[1]);
        let cos_sun = dir[0] * sun[0] + dir[1] * sun[1] + dir[2] * sun[2];
        let phase_rayleigh = rayleigh_phase(cos_sun);
        let phase_mie = mie_phase(air, cos_sun);
        // The radius of the point `t` along the ray and the sun's zenith cosine there.
        let at = |t: f64| {
            let p = [dir[0] * t, r0 + dir[1] * t, dir[2] * t];
            let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
            (r, (p[0] * sun[0] + p[1] * sun[1] + p[2] * sun[2]) / r)
        };
        let [w, h] = MULTISCATTER_SIZE.map(|n| f64::from(n - 1));
        let psi = |r: f64, mu: f64| {
            let x = (0.5 * mu + 0.5) * w;
            let y = (r - air.bottom) / (air.top - air.bottom) * h;
            bilinear(&self.multiscatter, MULTISCATTER_SIZE, x, y)
        };
        let mut radiance = [0.0; 3];
        let mut throughput = [1.0; 3];
        for i in 0..SKY_STEPS {
            // Quadratic steps: short near the camera, where the dense air is.
            let a = f64::from(i) / f64::from(SKY_STEPS);
            let b = f64::from(i + 1) / f64::from(SKY_STEPS);
            let t0 = a * a * t_max;
            let dt = b * b * t_max - t0;
            let (r, mu_sun) = at(t0 + 0.3 * dt);
            let medium = atmosphere_medium(air, r);
            let direct = table_sunlight(air, &self.transmittance, r, mu_sun);
            let scattered = psi(r, mu_sun);
            for c in 0..3 {
                let source = direct[c]
                    * (medium.rayleigh[c] * phase_rayleigh + medium.mie * phase_mie)
                    + scattered[c] * (medium.rayleigh[c] + medium.mie);
                let step = exp(-medium.extinction[c] * dt);
                radiance[c] +=
                    throughput[c] * (source - source * step) / medium.extinction[c].max(1e-9);
                throughput[c] *= step;
            }
        }
        if hits_ground(air, r0, dir[1]) {
            let (_, mu_sun) = at(t_max);
            let direct = table_sunlight(air, &self.transmittance, air.bottom, mu_sun);
            let scattered = psi(air.bottom, mu_sun);
            for c in 0..3 {
                radiance[c] += throughput[c]
                    * air.ground_albedo
                    * (direct[c] * mu_sun.max(0.0) / std::f64::consts::PI + scattered[c]);
            }
        }
        radiance
    }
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
        const NOT_AIR: [&str; 1] = ["ATMOSPHERE_PI"];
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
            ("STEPS", vec![f64::from(SKY_STEPS)]),
            ("GROUND_BLEND", vec![GROUND_BLEND]),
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

        let constant = |source: &str, name: &str| {
            let line = source
                .lines()
                .find_map(|l| l.strip_prefix(&format!("const {name}: ")))
                .unwrap_or_else(|| panic!("no {name}"));
            numbers(
                line.split_once('=')
                    .expect("a value")
                    .1
                    .trim()
                    .trim_end_matches(';'),
            )[0]
        };
        assert_eq!(constant(snippet, "SKY_GAIN") as f32, SKY_GAIN as f32);
        let lut = include_str!("shaders/atmosphere_lut.wgsl");
        for (name, value) in [
            ("TRANSMITTANCE_STEPS", TRANSMITTANCE_STEPS),
            ("MULTISCATTER_STEPS", MULTISCATTER_STEPS),
            ("MULTISCATTER_GRID", MULTISCATTER_GRID),
        ] {
            assert_eq!(constant(lut, name), f64::from(value), "{name}");
        }
        let gradient = include_str!("shaders/sky.wgsl");
        assert_eq!(
            constant(gradient, "PLANET_GROUND_ALBEDO"),
            air.ground_albedo
        );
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
    fn a_body_takes_the_air_and_holds_it_below_the_horizon() {
        let y = |degrees: f64| {
            ludion_core::math::f64::sin(degrees * std::f64::consts::PI / 180.0) as f32
        };
        for degrees in [3.0, 10.0, 60.0] {
            assert_eq!(
                body_light(&Air::EARTH, y(degrees)),
                at(degrees),
                "{degrees}"
            );
        }
        let horizon = body_light(&Air::EARTH, y(-1.0));
        assert!(horizon.max_element() > 0.0);
        assert_eq!(body_light(&Air::EARTH, y(-30.0)), horizon);
        let (low, high) = (
            body_light(&Air::EARTH, y(3.0)),
            body_light(&Air::EARTH, 1.0),
        );
        assert!(low.x / low.z > high.x / high.z, "{low} {high}");
        assert_eq!(body_light(&Air::EARTH, f32::NAN), Vec3::ZERO);
        assert_eq!(body_light(&Air::EARTH, f32::INFINITY), Vec3::ZERO);
    }

    #[test]
    fn another_air_gives_another_light() {
        let thick = Air {
            mie_extinction: 2.0 * Air::EARTH.mie_extinction,
            ..Air::EARTH
        };
        assert_ne!(sunlight(&thick, 0.5), sunlight(&Air::EARTH, 0.5));
    }

    /// The direction toward a sun `degrees` above the horizontal, heading `+x`.
    fn toward(degrees: f64) -> Vec3 {
        let angle = degrees * std::f64::consts::PI / 180.0;
        Vec3::new(cos(angle) as f32, sin(angle) as f32, 0.0)
    }

    /// The colours a frame draws under a white sun of colour `sun`: per unit sun, plus the authored
    /// night.
    fn drawn(sky: &AirSky, degrees: f64, sun: f32, authored: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
        let y = toward(degrees).y;
        let c = sky.gradient(y);
        let night = night(y);
        [c.zenith, c.horizon, c.ground]
            .into_iter()
            .zip(authored)
            .map(|(air, dim)| std::array::from_fn(|i| air[i] * sun + dim[i] * night))
            .collect::<Vec<_>>()
            .try_into()
            .expect("three colours")
    }

    /// What the screen shows for a radiance: exposure 0.75, the ACES fit, the sRGB curve, in levels.
    fn shown(radiance: f32) -> f64 {
        let x = f64::from(radiance) * 0.75;
        let x = ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0);
        let encoded = if x <= 0.003_130_8 {
            12.92 * x
        } else {
            1.055 * ludion_core::math::f64::powf(x, 1.0 / 2.4) - 0.055
        };
        255.0 * encoded
    }

    /// The largest difference in shown levels between two sets of colours.
    fn levels(a: [[f32; 3]; 3], b: [[f32; 3]; 3]) -> f64 {
        a.iter()
            .flatten()
            .zip(b.iter().flatten())
            .map(|(&a, &b)| (shown(a) - shown(b)).abs())
            .fold(0.0, f64::max)
    }

    const DIM: [[f32; 3]; 3] = [[0.02, 0.03, 0.08], [0.05, 0.05, 0.07], [0.02, 0.02, 0.02]];

    /// The sky's values are the same bits on every machine.
    #[test]
    fn the_cpu_sky_keeps_its_bits() {
        let sky = AirSky::new(&Air::EARTH);
        let mut got: Vec<u64> = Vec::new();
        for (dir, degrees) in [
            (Vec3::Y, 60.0),
            (Vec3::new(0.8, 0.6, 0.0), 6.0),
            (Vec3::new(-0.6, 0.0, 0.8), 0.0),
            (Vec3::NEG_Y, -3.0),
        ] {
            got.extend(sky.radiance(dir, toward(degrees)).map(f64::to_bits));
        }
        for degrees in [45.0, 1.0, -8.0] {
            let c = sky.gradient(toward(degrees).y);
            got.extend(
                [c.zenith, c.horizon, c.ground]
                    .iter()
                    .flatten()
                    .map(|x| u64::from(x.to_bits())),
            );
        }
        assert_eq!(got, BITS, "{got:#x?}");
    }

    const BITS: [u64; 39] = [
        0x3f9a193cf60cf8be,
        0x3faa4f72179f9e13,
        0x3fbd76c8f3ca96c6,
        0x3f99188eb5fb768e,
        0x3fa20a8617d4ba71,
        0x3fad802cb45b12c1,
        0x3f96142313477d39,
        0x3f7bc662f8fffc72,
        0x3f787b335f708669,
        0x3f434edfdd19f874,
        0x3f36ac91dae44235,
        0x3f3ab772c728bde3,
        0x3ca0e955,
        0x3d29b50b,
        0x3dc33bdc,
        0x3e183bde,
        0x3e844b74,
        0x3ec8409f,
        0x3e6d0a75,
        0x3e5ba434,
        0x3e462669,
        0x3ba484d6,
        0x3bb71e71,
        0x3c1d1228,
        0x3d8a277b,
        0x3d3ebef9,
        0x3d022c95,
        0x3b875d0c,
        0x3b36f2be,
        0x3b2969b5,
        0x363866be,
        0x3646ba85,
        0x375d22cc,
        0x389b117b,
        0x38404927,
        0x389c9ee3,
        0x373c8957,
        0x36c56df8,
        0x370ea05a,
    ];

    #[test]
    fn the_sunset_moves_in_small_steps() {
        let sky = AirSky::new(&Air::EARTH);
        let mut before = drawn(&sky, 2.0, 2.5, DIM);
        let mut worst = (0.0, 0.0);
        for step in 1..=100 {
            let degrees = 2.0 - f64::from(step) * 0.1;
            let here = drawn(&sky, degrees, 2.5, DIM);
            let step = levels(before, here);
            if step > worst.0 {
                worst = (step, degrees);
            }
            before = here;
        }
        println!(
            "largest step per 0.1 degree: {:.2} levels at {:.1}",
            worst.0, worst.1
        );
        assert!(worst.0 <= 4.0, "{worst:?}");
        let end = levels(drawn(&sky, -8.0, 2.5, DIM), DIM);
        println!("at -8 from the authored colours: {end:.3} levels");
        assert!(end <= 1.0, "{end}");
    }

    #[test]
    fn the_zenith_is_the_radiance_straight_up() {
        let sky = AirSky::new(&Air::EARTH);
        for degrees in [60.0, 6.0, -2.0] {
            let to_sun = toward(degrees);
            let want = sky.radiance(Vec3::Y, to_sun);
            for (got, want) in sky.gradient(to_sun.y).zenith.into_iter().zip(want) {
                assert!(
                    (f64::from(got) - want).abs() <= want * 1e-5,
                    "{degrees}: {got} for {want}"
                );
            }
        }
    }

    #[test]
    fn an_air_with_red_and_blue_exchanged_gives_the_colours_exchanged() {
        let swap = |[r, g, b]: [f64; 3]| [b, g, r];
        let other = Air {
            rayleigh_scattering: swap(Air::EARTH.rayleigh_scattering),
            ozone_absorption: swap(Air::EARTH.ozone_absorption),
            ..Air::EARTH
        };
        let (earth, mirrored) = (AirSky::new(&Air::EARTH), AirSky::new(&other));
        for degrees in [45.0, 1.0] {
            let y = toward(degrees).y;
            let (a, b) = (earth.gradient(y), mirrored.gradient(y));
            for (a, b) in [
                (a.zenith, b.zenith),
                (a.horizon, b.horizon),
                (a.ground, b.ground),
            ] {
                for c in 0..3 {
                    let (want, got) = (a[c], b[2 - c]);
                    assert!(
                        (want - got).abs() <= want.abs() * 1e-5,
                        "{degrees}: {want} {got}"
                    );
                }
            }
        }
    }

    #[test]
    fn clouds_dim_with_the_sun_and_redden() {
        let sky = AirSky::new(&Air::EARTH);
        assert_eq!(sky.light(1.0).clouds, [1.0; 3]);
        let mut above = sky.light(toward(90.0).y).clouds;
        for step in 1..=408 {
            let degrees = 90.0 - f64::from(step) * 0.25;
            let here = sky.light(toward(degrees).y).clouds;
            for c in 0..3 {
                assert!(here[c] <= above[c], "{degrees}: {here:?} over {above:?}");
            }
            above = here;
        }
        for degrees in [45.0, 6.0, 1.0, 0.0, -3.0, -8.0, -10.0] {
            println!(
                "clouds at {degrees}: {:?}",
                sky.light(toward(degrees).y).clouds
            );
        }
        let dark = sky.light(toward(-8.0).y).clouds;
        assert!(dark.iter().all(|&c| c < 1e-4), "{dark:?}");
        let warmth = |degrees| {
            let [r, _, b] = sky.light(toward(degrees).y).clouds;
            r / b
        };
        println!(
            "red over blue: {} at 6, {} at 60",
            warmth(6.0),
            warmth(60.0)
        );
        assert!(warmth(6.0) > warmth(60.0));
        assert_eq!(sky.light(f32::NAN).clouds, [0.0; 3]);
        assert_eq!(sky.light(f32::INFINITY).clouds, [0.0; 3]);
    }

    #[test]
    fn an_air_with_red_and_blue_exchanged_gives_the_cloud_light_exchanged() {
        let swap = |[r, g, b]: [f64; 3]| [b, g, r];
        let other = Air {
            rayleigh_scattering: swap(Air::EARTH.rayleigh_scattering),
            ozone_absorption: swap(Air::EARTH.ozone_absorption),
            ..Air::EARTH
        };
        let (earth, mirrored) = (AirSky::new(&Air::EARTH), AirSky::new(&other));
        for degrees in [45.0, 1.0] {
            let y = toward(degrees).y;
            let (a, b) = (earth.light(y).clouds, mirrored.light(y).clouds);
            for c in 0..3 {
                assert!(
                    (a[c] - b[2 - c]).abs() <= a[c].abs() * 1e-5,
                    "{degrees}: {a:?} {b:?}"
                );
            }
        }
    }

    /// The zenith under a sun of colour 2.5.
    fn zenith(sky: &AirSky, degrees: f64) -> [f32; 3] {
        sky.gradient(toward(degrees).y).zenith.map(|c| c * 2.5)
    }

    #[test]
    fn stars_fade_in_as_the_sky_darkens() {
        let sky = AirSky::new(&Air::EARTH);
        let share = |degrees| far_share(zenith(&sky, degrees), 4.0);
        for degrees in [45.0, 6.0, 1.0, 0.0, -3.0, -5.0, -10.0] {
            println!("stars' share at {degrees}: {}", share(degrees));
        }
        for degrees in [45.0, 6.0, 1.0] {
            assert_eq!(share(degrees), 0.0, "{degrees}");
        }
        assert_eq!(share(-10.0), 1.0);
        let mut before = share(45.0);
        for step in 1..=220 {
            let degrees = 45.0 - f64::from(step) * 0.25;
            let here = share(degrees);
            assert!(here >= before, "{degrees}: {here} under {before}");
            before = here;
        }
        assert_eq!(far_share([0.0; 3], 4.0), 1.0);
    }

    /// The light's values are the same bits on every machine.
    #[test]
    fn the_cloud_light_keeps_its_bits() {
        let sky = AirSky::new(&Air::EARTH);
        let got: Vec<u32> = [45.0, 1.0, -8.0]
            .into_iter()
            .flat_map(|degrees| sky.light(toward(degrees).y).clouds)
            .map(f32::to_bits)
            .collect();
        assert_eq!(got, LIGHT_BITS, "{got:#x?}");
    }

    const LIGHT_BITS: [u32; 9] = [
        0x3f6d1a0b, 0x3f660025, 0x3f5b8d86, 0x3e7d71ab, 0x3d88ed56, 0x3ce5febe, 0x384524ff,
        0x37f85552, 0x38622dc2,
    ];

    #[test]
    fn a_non_finite_input_gives_no_light() {
        let sky = AirSky::new(&Air::EARTH);
        assert_eq!(sky.radiance(Vec3::NAN, Vec3::Y), [0.0; 3]);
        assert_eq!(sky.radiance(Vec3::Y, Vec3::INFINITY), [0.0; 3]);
        assert_eq!(sky.gradient(f32::NAN).horizon, [0.0; 3]);
    }
}
