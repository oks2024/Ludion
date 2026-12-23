//! The procedural cloud layer's CPU side: the frame data, the drift offset and the twin of
//! `shaders/snippets/clouds.wgsl`.
//!
//! ```
//! use ludion_renderer::{CloudData, cloud_density, drift_offset};
//!
//! let clouds = CloudData {
//!     offset: drift_offset([3.0, 1.0], [0.0; 2], 0, 400.0, 12.5, [0.0; 2]),
//!     inv_scale: 1.0 / 400.0,
//!     cover: 0.5,
//!     softness: 0.5,
//!     altitude: 1000.0,
//!     color: [0.45, 0.46, 0.48],
//!     shadow: 1.0,
//!     mode: ludion_renderer::CloudMode::Flat,
//! };
//! assert!((0.0..=1.0).contains(&cloud_density([10.0, -40.0], &clouds)));
//! ```

/// Cloud masses per repeat of the field, from the WGSL constant.
pub const CLOUD_PERIOD: u32 = crate::shader_gen::CLOUD_PERIOD;
const CLOUD_OCTAVES: u32 = 5;
const CLOUD_WARP: f32 = 1.5;

/// One frame's cloud layer, as the renderer draws it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct CloudData {
    /// World `x`/`z` drift of the field in metres, wrapped to its period ([`drift_offset`]).
    pub offset: [f32; 2],
    /// One over the size of a cloud mass in metres.
    pub inv_scale: f32,
    /// Fraction of the sky covered, `[0, 1]`.
    pub cover: f32,
    /// Edge softness, `[0, 1]`.
    pub softness: f32,
    /// World `y` of the layer.
    pub altitude: f32,
    /// The shaded side's linear HDR radiance.
    pub color: [f32; 3],
    /// How much the layer shades the sun and the ambient, `[0, 1]`.
    pub shadow: f32,
    /// How the sky draws the layer.
    pub mode: CloudMode,
}

/// How the sky draws the layer; the ground shadows read the same field in both.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CloudMode {
    /// A flat sheet at the altitude.
    #[default]
    Flat,
    /// A ray-marched slab above the altitude.
    Slab,
}

impl CloudData {
    /// The two uniform lanes every shader reading the layer takes:
    /// `(offset.x, offset.y, 1/scale, cover)` and `(softness, altitude, 1 = on, shadow)`. A frame
    /// under the atmosphere sky packs 2 in place of the 1.
    pub fn lanes(&self) -> [[f32; 4]; 2] {
        [
            [self.offset[0], self.offset[1], self.inv_scale, self.cover],
            [self.softness, self.altitude, 1.0, self.shadow],
        ]
    }

    /// `(color.rgb, cover * shadow)`: what the sky's ambient blends toward and how far. A zero weight
    /// stands for no layer.
    pub(crate) fn overcast_lane(&self) -> [f32; 4] {
        let weight = self.cover * self.shadow;
        [self.color[0], self.color[1], self.color[2], weight]
    }
}

/// The field's offset at `seconds` of game time: `drift` over that time plus `offset` metres, seen
/// from the scene's `origin` (world `x`, `z`). The field repeats every `256 · scale` metres, so the
/// offset is wrapped to that in `f64`: it stays small however long the game runs or however far out
/// the origin is, and the wrap does not move a cloud.
pub fn drift_offset(
    drift: [f32; 2],
    offset: [f32; 2],
    seed: u32,
    scale: f32,
    seconds: f64,
    origin: [f32; 2],
) -> [f32; 2] {
    let period = f64::from(CLOUD_PERIOD) * f64::from(scale);
    let cells = [
        cloud_pcg(seed) % CLOUD_PERIOD,
        cloud_pcg(seed ^ 0x9e37_79b9) % CLOUD_PERIOD,
    ];
    std::array::from_fn(|axis| {
        let metres = f64::from(drift[axis]) * seconds
            + f64::from(offset[axis])
            + f64::from(cells[axis]) * f64::from(scale)
            - f64::from(origin[axis]);
        metres.rem_euclid(period) as f32
    })
}

fn cloud_pcg(v: u32) -> u32 {
    let s = v.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let w = ((s >> ((s >> 28) + 4)) ^ s).wrapping_mul(277_803_737);
    (w >> 22) ^ w
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a * (1.0 - t) + b * t
}

fn cloud_lattice(cell: [i32; 2], period: u32) -> f32 {
    let w = cell.map(|c| c as u32 & (period - 1));
    (cloud_pcg(w[0].wrapping_add(cloud_pcg(w[1]))) >> 8) as f32 * (1.0 / 16_777_215.0)
}

fn cloud_noise(p: [f32; 2], period: u32) -> f32 {
    let i = p.map(f32::floor);
    let f = [p[0] - i[0], p[1] - i[1]];
    let u = f.map(|f| f * f * f * (f * (f * 6.0 - 15.0) + 10.0));
    let c = i.map(|i| i as i32);
    let a = cloud_lattice(c, period);
    let b = cloud_lattice([c[0] + 1, c[1]], period);
    let d = cloud_lattice([c[0], c[1] + 1], period);
    let e = cloud_lattice([c[0] + 1, c[1] + 1], period);
    mix(mix(a, b, u[0]), mix(d, e, u[0]), u[1])
}

fn cloud_fbm(p: [f32; 2]) -> f32 {
    let mut sum = 0.0;
    let mut norm = 0.0;
    let mut amp = 0.5;
    let mut freq = 1u32;
    for o in 0..CLOUD_OCTAVES {
        let shift = [(o * 17) as f32, (o * 59) as f32];
        let at = [p[0] * freq as f32 + shift[0], p[1] * freq as f32 + shift[1]];
        sum += amp * cloud_noise(at, CLOUD_PERIOD * freq);
        norm += amp;
        amp *= 0.5;
        freq *= 2;
    }
    sum / norm
}

fn smoothstep(low: f32, high: f32, x: f32) -> f32 {
    let t = ((x - low) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn cloud_fbm_lod(p: [f32; 2], footprint: f32) -> f32 {
    let mut sum = 0.0;
    let mut norm = 0.0;
    let mut amp = 0.5;
    let mut freq = 1u32;
    for o in 0..CLOUD_OCTAVES {
        let shift = [(o * 17) as f32, (o * 59) as f32];
        let at = [p[0] * freq as f32 + shift[0], p[1] * freq as f32 + shift[1]];
        let keep = 1.0 - smoothstep(0.5, 1.0, footprint * freq as f32);
        let mut n = 0.5;
        if keep > 0.0 {
            n = cloud_noise(at, CLOUD_PERIOD * freq);
            if keep < 1.0 {
                n = mix(0.5, n, keep);
            }
        }
        sum += amp * n;
        norm += amp;
        amp *= 0.5;
        freq *= 2;
    }
    sum / norm
}

/// Cloud density in `[0, 1]` at a world `x`/`z` on the layer: the CPU twin of the shader's
/// `cloud_density`.
pub fn cloud_density(xz: [f32; 2], data: &CloudData) -> f32 {
    let p = [
        (xz[0] - data.offset[0]) * data.inv_scale,
        (xz[1] - data.offset[1]) * data.inv_scale,
    ];
    let warp = [
        cloud_fbm([p[0] + 37.0, p[1] + 11.0]),
        cloud_fbm([p[0] + 5.0, p[1] + 71.0]),
    ];
    let n = cloud_fbm([p[0] + CLOUD_WARP * warp[0], p[1] + CLOUD_WARP * warp[1]]).clamp(0.0, 1.0);
    let w = data.softness.max(0.02) * 0.5;
    let c = mix(1.0 + w, -w, data.cover);
    smoothstep(c - w, c + w, n)
}

/// [`cloud_density`] band-limited to a pixel `footprint` base-octave cells wide, as the sky draws the
/// layer: the CPU twin of the shader's `cloud_density_lod`. A footprint of `0` is `cloud_density`.
///
/// ```
/// use ludion_renderer::{CloudData, cloud_density, cloud_density_lod};
///
/// let clouds = CloudData {
///     offset: [0.0; 2],
///     inv_scale: 1.0 / 400.0,
///     cover: 0.5,
///     softness: 0.5,
///     altitude: 1000.0,
///     color: [0.5; 3],
///     shadow: 1.0,
///     mode: ludion_renderer::CloudMode::Flat,
/// };
/// let at = [120.0, -35.0];
/// assert_eq!(cloud_density_lod(at, &clouds, 0.0), cloud_density(at, &clouds));
/// ```
pub fn cloud_density_lod(xz: [f32; 2], data: &CloudData, footprint: f32) -> f32 {
    let p = [
        (xz[0] - data.offset[0]) * data.inv_scale,
        (xz[1] - data.offset[1]) * data.inv_scale,
    ];
    let warp = [
        cloud_fbm_lod([p[0] + 37.0, p[1] + 11.0], footprint),
        cloud_fbm_lod([p[0] + 5.0, p[1] + 71.0], footprint),
    ];
    let n = cloud_fbm_lod(
        [p[0] + CLOUD_WARP * warp[0], p[1] + CLOUD_WARP * warp[1]],
        footprint,
    )
    .clamp(0.0, 1.0);
    let w = data.softness.max(0.02) * 0.5;
    let c = mix(1.0 + w, -w, data.cover);
    smoothstep(c - w, c + w, n)
}

/// The lowest sun the layer shades from, so it still shades a sun that lights from the horizon.
const MIN_SUN_Y: f32 = 1e-3;

/// The sun's height as the layer shades from it.
fn shade_height(to_sun_y: f32, under_air: bool) -> f32 {
    if under_air {
        to_sun_y.max(MIN_SUN_Y)
    } else {
        to_sun_y
    }
}

/// The share of the sun that reaches `p` through the layer, `to_sun` pointing at the sun: the CPU
/// twin of the shader's `cloud_sun_share`. A sun at or below the horizon is not shaded, unless it is
/// `under_air` (the atmosphere sky), where its height is lifted to just above the horizon.
///
/// ```
/// use ludion_renderer::{CloudData, cloud_sun_share};
///
/// let overcast = CloudData {
///     offset: [0.0; 2],
///     inv_scale: 1.0 / 400.0,
///     cover: 1.0,
///     softness: 0.5,
///     altitude: 1000.0,
///     color: [0.5; 3],
///     shadow: 1.0,
///     mode: ludion_renderer::CloudMode::Flat,
/// };
/// assert_eq!(cloud_sun_share([0.0; 3], [0.0, 1.0, 0.0], &overcast, false), 0.0);
/// assert_eq!(cloud_sun_share([0.0, 2000.0, 0.0], [0.0, 1.0, 0.0], &overcast, false), 1.0);
/// // A sun on the horizon.
/// assert_eq!(cloud_sun_share([0.0; 3], [1.0, 0.0, 0.0], &overcast, false), 1.0);
/// assert_eq!(cloud_sun_share([0.0; 3], [1.0, 0.0, 0.0], &overcast, true), 0.0);
/// ```
pub fn cloud_sun_share(p: [f32; 3], to_sun: [f32; 3], data: &CloudData, under_air: bool) -> f32 {
    let y = shade_height(to_sun[1], under_air);
    if y < 1e-5 {
        return 1.0;
    }
    let t = (data.altitude - p[1]) / y;
    if t <= 0.0 {
        return 1.0;
    }
    1.0 - data.shadow * cloud_density([p[0] + to_sun[0] * t, p[2] + to_sun[2] * t], data)
}

/// [`cloud_sun_share`] band-limited to samples `footprint` base-octave cells apart, as the shafts
/// march takes it: the CPU twin of the shader's `cloud_sun_share_lod`.
///
/// ```
/// use ludion_renderer::{CloudData, cloud_sun_share, cloud_sun_share_lod};
///
/// let clouds = CloudData {
///     offset: [0.0; 2],
///     inv_scale: 1.0 / 400.0,
///     cover: 0.5,
///     softness: 0.5,
///     altitude: 1000.0,
///     color: [0.5; 3],
///     shadow: 1.0,
///     mode: ludion_renderer::CloudMode::Flat,
/// };
/// let (at, up) = ([120.0, 0.0, -35.0], [0.0, 1.0, 0.0]);
/// assert_eq!(
///     cloud_sun_share_lod(at, up, &clouds, 0.0, false),
///     cloud_sun_share(at, up, &clouds, false)
/// );
/// ```
pub fn cloud_sun_share_lod(
    p: [f32; 3],
    to_sun: [f32; 3],
    data: &CloudData,
    footprint: f32,
    under_air: bool,
) -> f32 {
    let y = shade_height(to_sun[1], under_air);
    if y < 1e-5 {
        return 1.0;
    }
    let t = (data.altitude - p[1]) / y;
    if t <= 0.0 {
        return 1.0;
    }
    let xz = [p[0] + to_sun[0] * t, p[2] + to_sun[2] * t];
    1.0 - data.shadow * cloud_density_lod(xz, data, footprint)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALE: f32 = 400.0;

    fn data(cover: f32) -> CloudData {
        CloudData {
            offset: [0.0, 0.0],
            inv_scale: 1.0 / SCALE,
            cover,
            softness: 0.5,
            altitude: 1000.0,
            color: [0.5; 3],
            shadow: 1.0,
            mode: CloudMode::Flat,
        }
    }

    fn grid() -> impl Iterator<Item = [f32; 2]> {
        (0..64).flat_map(|j| (0..64).map(move |i| [i as f32 * 97.3 - 3000.0, j as f32 * 89.1]))
    }

    #[test]
    fn a_footprint_of_zero_is_the_full_share() {
        let to_sun = [0.3, 0.8, 0.2];
        for xz in grid() {
            let p = [xz[0], 3.0, xz[1]];
            let full = cloud_sun_share(p, to_sun, &data(0.5), false);
            let lod = cloud_sun_share_lod(p, to_sun, &data(0.5), 0.0, false);
            assert_eq!(lod.to_bits(), full.to_bits(), "{xz:?}");
        }
    }

    #[test]
    fn cover_is_exact_at_both_ends() {
        for xz in grid() {
            assert_eq!(cloud_density(xz, &data(0.0)), 0.0, "{xz:?}");
            assert_eq!(cloud_density(xz, &data(1.0)), 1.0, "{xz:?}");
        }
    }

    #[test]
    fn sun_share_is_one_off_the_layer_and_follows_cover_under_it() {
        let up = [0.3, 0.8, 0.2];
        for xz in grid() {
            let under = [xz[0], 0.0, xz[1]];
            let above = [xz[0], 1500.0, xz[1]];
            assert_eq!(cloud_sun_share(above, up, &data(1.0), false), 1.0);
            for to_sun in [[1.0, 0.0, 0.0], [0.3, -0.8, 0.2]] {
                assert_eq!(cloud_sun_share(under, to_sun, &data(1.0), false), 1.0);
                assert_eq!(cloud_sun_share(above, to_sun, &data(1.0), false), 1.0);
            }
            assert_eq!(cloud_sun_share(under, up, &data(0.0), false), 1.0);
            assert_eq!(cloud_sun_share(under, up, &data(1.0), false), 0.0);
        }
    }

    #[test]
    fn the_field_repeats_every_period() {
        let d = data(0.5);
        let period = CLOUD_PERIOD as f32 * SCALE;
        for xz in grid() {
            let here = cloud_density(xz, &d);
            for there in [[xz[0] + period, xz[1]], [xz[0], xz[1] - period]] {
                let diff = (cloud_density(there, &d) - here).abs();
                // `f32` rounds the shifted coordinate: the field differs by about 1e-4.
                assert!(diff < 1e-3, "{xz:?}: {diff}");
            }
        }
    }

    #[test]
    fn drift_is_continuous_across_the_wrap() {
        let (drift, seed) = ([40.0, -25.0], 3);
        let period = f64::from(CLOUD_PERIOD) * f64::from(SCALE);
        // The first instant after t = 0 at which the x offset wraps.
        let start = f64::from(drift_offset(drift, [0.0; 2], seed, SCALE, 0.0, [0.0; 2])[0]);
        let wrap = (period - start) / f64::from(drift[0]);
        let step = 1.0 / 60.0;
        for t in [0.0, wrap - step * 0.5, 100.0 * wrap] {
            let at = |t: f64| CloudData {
                offset: drift_offset(drift, [0.0; 2], seed, SCALE, t, [0.0; 2]),
                ..data(0.5)
            };
            let (a, b) = (at(t), at(t + step));
            for xz in grid() {
                let diff = (cloud_density(xz, &a) - cloud_density(xz, &b)).abs();
                assert!(diff < 0.05, "t={t} {xz:?}: {diff}");
            }
        }
        let before = drift_offset(drift, [0.0; 2], seed, SCALE, wrap - step * 0.5, [0.0; 2])[0];
        let after = drift_offset(drift, [0.0; 2], seed, SCALE, wrap + step * 0.5, [0.0; 2])[0];
        assert!(
            before > after,
            "the wrap instant is inside the step: {before} {after}"
        );
    }

    #[test]
    fn offset_is_drift_integrated() {
        let (drift, seed) = ([40.0, -25.0], 3);
        // The last time is past the wrap on both axes: the period is 102.4 km.
        for t in [0.0_f32, 12.0, 8192.0] {
            let walked = drift.map(|d| d * t);
            let by_offset = drift_offset([0.0; 2], walked, seed, SCALE, 0.0, [0.0; 2]);
            let by_drift = drift_offset(drift, [0.0; 2], seed, SCALE, f64::from(t), [0.0; 2]);
            for axis in 0..2 {
                let diff = (by_offset[axis] - by_drift[axis]).abs();
                assert!(diff < 1e-3, "t={t} axis {axis}: {diff}");
            }
        }
    }

    #[test]
    fn only_under_the_air_is_a_sun_on_the_horizon_shaded() {
        for degrees in [1.0_f32, 0.0, -0.2] {
            let (sin, cos) = ludion_core::math::sin_cos(degrees.to_radians());
            let to_sun = [0.0, sin, -cos];
            for xz in grid() {
                let p = [xz[0], 0.0, xz[1]];
                let gradient = if degrees > 0.0 { 0.0 } else { 1.0 };
                for (under_air, want) in [(false, gradient), (true, 0.0)] {
                    let share = cloud_sun_share(p, to_sun, &data(1.0), under_air);
                    let lod = cloud_sun_share_lod(p, to_sun, &data(1.0), 0.0, under_air);
                    assert_eq!([share, lod], [want; 2], "{degrees} {under_air} {xz:?}");
                }
            }
        }
    }

    #[test]
    fn shadow_scales_the_share() {
        let to_sun = [0.3, 0.8, 0.2];
        let full = data(0.5);
        for xz in grid() {
            let p = [xz[0], 3.0, xz[1]];
            let t = (full.altitude - p[1]) / to_sun[1];
            let hit = [p[0] + to_sun[0] * t, p[2] + to_sun[2] * t];
            let whole = cloud_sun_share(p, to_sun, &full, false);
            assert_eq!(whole.to_bits(), (1.0 - cloud_density(hit, &full)).to_bits());
            for shadow in [0.0, 0.25, 0.7] {
                let share = cloud_sun_share(p, to_sun, &CloudData { shadow, ..full }, false);
                let want = 1.0 - shadow * (1.0 - whole);
                assert!((share - want).abs() < 1e-6, "{xz:?} {shadow}: {share}");
                if shadow == 0.0 {
                    assert_eq!(share, 1.0, "{xz:?}");
                }
            }
        }
    }

    #[test]
    fn mean_coverage_grows_with_cover() {
        let mean = |cover| {
            grid()
                .map(|xz| cloud_density(xz, &data(cover)))
                .sum::<f32>()
                / 4096.0
        };
        let means: Vec<f32> = (0..=10).map(|i| mean(i as f32 / 10.0)).collect();
        assert!(means.windows(2).all(|w| w[0] <= w[1]), "{means:?}");
        assert!(means[5] > 0.2 && means[5] < 0.8, "{means:?}");
    }

    #[test]
    fn same_input_same_bits() {
        let d = CloudData {
            offset: drift_offset([3.0, 1.0], [0.0; 2], 9, SCALE, 1234.5, [0.0; 2]),
            ..data(0.5)
        };
        for xz in grid() {
            assert_eq!(
                cloud_density(xz, &d).to_bits(),
                cloud_density(xz, &d).to_bits()
            );
        }
    }

    #[test]
    fn the_seed_moves_the_field() {
        assert_ne!(
            drift_offset([0.0; 2], [0.0; 2], 0, SCALE, 0.0, [0.0; 2]),
            drift_offset([0.0; 2], [0.0; 2], 1, SCALE, 0.0, [0.0; 2])
        );
    }

    #[test]
    fn a_zero_footprint_is_the_full_detail_density() {
        let d = data(0.5);
        for xz in grid() {
            assert_eq!(
                cloud_density_lod(xz, &d, 0.0).to_bits(),
                cloud_density(xz, &d).to_bits(),
                "{xz:?}"
            );
        }
    }

    #[test]
    fn a_huge_footprint_leaves_the_field_of_means() {
        let d = data(0.5);
        let means = cloud_density_lod([0.0; 2], &d, 1.0e6);
        for xz in grid() {
            assert_eq!(cloud_density_lod(xz, &d, 1.0e6), means, "{xz:?}");
        }
        assert!((means - 0.5).abs() < 1.0e-6, "{means}");
    }

    /// The twin mirrors these statements; the numeric agreement is the rendered gate's.
    #[test]
    fn twin_matches_the_wgsl() {
        let wgsl = include_str!("shaders/snippets/clouds.wgsl").replace('\r', "");
        for statement in [
            "const CLOUD_PERIOD: u32 = 256u;",
            "const CLOUD_OCTAVES: u32 = 5u;",
            "const CLOUD_WARP: f32 = 1.5;",
            "let s = v * 747796405u + 2891336453u;",
            "let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;",
            "return f32(cloud_pcg(w.x + cloud_pcg(w.y)) >> 8u) * (1.0 / 16777215.0);",
            "let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);",
            "for (var o = 0u; o < CLOUD_OCTAVES; o = o + 1u) {",
            "let shift = vec2<f32>(f32(o * 17u), f32(o * 59u));",
            "sum = sum + amp * cloud_noise(p * f32(freq) + shift, CLOUD_PERIOD * freq);",
            "freq = freq * 2u;",
            "let p = (xz - shape.xy) * shape.z;",
            "cloud_fbm(p + vec2<f32>(37.0, 11.0)),",
            "cloud_fbm(p + vec2<f32>(5.0, 71.0)),",
            "let n = clamp(cloud_fbm(p + CLOUD_WARP * warp), 0.0, 1.0);",
            "let w = max(look.x, 0.02) * 0.5;",
            "let c = mix(1.0 + w, -w, shape.w);",
            "return smoothstep(c - w, c + w, n);",
            "let t = (altitude - origin.y) / dir.y;",
            "const CLOUD_MIN_SUN_Y: f32 = 1e-3;",
            "if (look.z > 1.5) {",
            "ray.y = max(to_sun.y, CLOUD_MIN_SUN_Y);",
            "let hit = cloud_plane_xz(p, ray, look.y);",
            "if (!(ray.y > 0.0) || hit.w == 0.0) {",
            "return 1.0 - look.w * cloud_density(hit.xy, shape, look);",
            "var n = 0.5;",
            "if (keep > 0.0) {",
            "n = cloud_noise(p * f32(freq) + shift, CLOUD_PERIOD * freq);",
            "let keep = 1.0 - smoothstep(0.5, 1.0, footprint * f32(freq));",
            "n = mix(0.5, n, keep);",
            "cloud_fbm_lod(p + vec2<f32>(37.0, 11.0), footprint),",
            "cloud_fbm_lod(p + vec2<f32>(5.0, 71.0), footprint),",
            "let n = clamp(cloud_fbm_lod(p + CLOUD_WARP * warp, footprint), 0.0, 1.0);",
            "return 1.0 - look.w * cloud_density_lod(hit.xy, shape, look, footprint);",
        ] {
            assert!(wgsl.contains(statement), "clouds.wgsl lost `{statement}`");
        }
    }
}
