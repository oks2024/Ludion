//! Rain: the data the renderer draws a world-anchored streak lattice from, and its CPU twin.
//!
//! World space is tiled in cubes of `cell` metres. Drop `k` of a tile hashes `(seed, tile, k)` with PCG
//! rounds, so a drop's position is a function of the tile and the time alone and never of the camera;
//! `shaders/rain.wgsl` evaluates the same arithmetic and [`drop_position`] is its twin.

use ludion_core::math::glam::{IVec2, IVec3, Mat4, Vec2, Vec3};

use crate::lattice::lattice;

/// The most streaks one draw carries. A scene asking for more is clamped per tile.
pub const MAX_RAIN_STREAKS: u32 = 65_536;

/// Game time wraps at this many seconds so `time_s` keeps `f32` resolution.
pub const RAIN_TIME_WRAP_S: f64 = 4096.0;

/// One frame's resolved rain. `per_tile` already holds the streak budget.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RainData {
    /// Horizontal reach around the camera, in metres.
    pub radius: f32,
    /// The vertical band `[low, high]` relative to the camera.
    pub height: [f32; 2],
    /// The lattice cube size, in metres.
    pub cell: f32,
    /// Fall speed range `[min, max]`, in m/s.
    pub fall_speed: [f32; 2],
    /// Horizontal wind `[x, 0, z]`, in m/s.
    pub wind: [f32; 3],
    /// Per-drop wind variation in `[0, 1]`.
    pub gust: f32,
    /// Streak width in metres.
    pub drop_width: f32,
    /// Streak length scale: length is `speed * streak / 60` metres.
    pub streak: f32,
    /// Display-referred colour and base opacity.
    pub color: [f32; 4],
    /// Light each streak from the scene's lights.
    pub lit: bool,
    /// How much of the medium reaches the streaks, in `[0, 1]`.
    pub medium: f32,
    /// Hide streaks under roofs.
    pub occlusion: bool,
    /// How wet exposed surfaces look, in `[0, 1]`; 0 draws no wetness.
    pub wetness: f32,
    /// How strongly wet ground and coat decals ripple, in `[0, 2]`.
    pub ripples: f32,
    /// `intensity x splashes`: how often splashes appear on exposed tops; 0 draws none.
    pub splash_rate: f32,
    /// Multiply each light's term by one shadow tap at the shade point (a lit rain only).
    pub shadowed: bool,
    /// How much light travelling toward the camera brightens the rain, in `[0, 1]`.
    pub backlight: f32,
    /// Varies the lattice hash.
    pub seed: u32,
    /// Game seconds, wrapped at [`RAIN_TIME_WRAP_S`].
    pub time_s: f32,
    /// Streaks per tile after the budget.
    pub per_tile: u32,
}

/// The block of tiles one frame draws, around a camera position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RainLayout {
    /// The lowest tile of the block.
    pub base: IVec3,
    /// Tiles per side on x and z.
    pub n_xz: u32,
    /// Tiles in height.
    pub n_y: u32,
    /// Streaks per tile.
    pub per_tile: u32,
    /// Instances to draw: `n_xz² · n_y · per_tile`.
    pub instances: u32,
}

/// Tiles per side `(n_xz, n_y)` of the block covering `radius` and `height`.
pub fn rain_tiles(radius: f32, height: [f32; 2], cell: f32) -> (u32, u32) {
    let n_xz = (2.0 * radius / cell).ceil() as u32 + 1;
    let n_y = ((height[1] - height[0]) / cell).ceil() as u32 + 1;
    (n_xz, n_y)
}

/// Streaks per tile for a density (per m³), an intensity and a cell size, rounded.
pub fn rain_per_tile(density: f32, intensity: f32, cell: f32) -> u32 {
    (density * intensity * cell * cell * cell).round().max(0.0) as u32
}

/// The per-tile count a quality's `rain_density` draws: the authored count scaled and rounded, so a lower
/// density draws a prefix of the same drops. `1.0` is the identity.
pub fn rain_draw_per_tile(per_tile: u32, density: f32) -> u32 {
    (per_tile as f32 * density).round().max(0.0) as u32
}

/// `per_tile` clamped so `tiles · per_tile` fits [`MAX_RAIN_STREAKS`]; the flag is true when it clamped.
pub fn rain_budget(per_tile: u32, tiles: u32) -> (u32, bool) {
    if tiles == 0 || u64::from(per_tile) * u64::from(tiles) <= u64::from(MAX_RAIN_STREAKS) {
        return (per_tile, false);
    }
    (MAX_RAIN_STREAKS / tiles, true)
}

/// The [`lattice`] of the tiles of `cell` metres in a scene around `origin`: the whole tiles below it
/// and the remainder.
pub(crate) fn tile_lattice(origin: Vec3, cell: f32) -> (IVec3, Vec3) {
    let [x, y, z] = origin.to_array().map(|v| lattice(v, cell));
    (IVec3::new(x.0, y.0, z.0), Vec3::new(x.1, y.1, z.1))
}

/// The tile block and instance count for `rain` seen from `cam`, in a scene around `origin`. The
/// block's tiles count from the origin's own tile, so they stay the world's whatever the origin.
pub fn rain_layout(rain: &RainData, cam: Vec3, origin: Vec3) -> RainLayout {
    let (n_xz, n_y) = rain_tiles(rain.radius, rain.height, rain.cell);
    let min = Vec3::new(
        cam.x - rain.radius,
        cam.y + rain.height[0],
        cam.z - rain.radius,
    );
    let from = ((min + tile_lattice(origin, rain.cell).1) / rain.cell).floor();
    let base = IVec3::new(from.x as i32, from.y as i32, from.z as i32);
    RainLayout {
        base,
        n_xz,
        n_y,
        per_tile: rain.per_tile,
        instances: n_xz * n_xz * n_y * rain.per_tile,
    }
}

/// The edge of the overhead occlusion map, in texels.
pub const RAIN_OCCLUSION_SIZE: u32 = 512;

/// How far above the top of the rain band the occlusion camera sits: roofs up to this high over the
/// band still shadow the streaks below them.
pub const RAIN_OCCLUDER_REACH: f32 = 64.0;

/// The straight-down orthographic view of the overhead occlusion map: world to clip, `x`/`y` over
/// `[-radius, radius]` around the camera and `z = 0` at the eye, `z = 1` at the far plane.
///
/// The eye follows `cam.xz` snapped to the world's texel grid, whatever the scene's `origin`, so a
/// sub-texel camera move leaves the map, and every roof edge in it, still.
pub fn occlusion_view(rain: &RainData, cam: Vec3, origin: Vec3) -> Mat4 {
    let texel = 2.0 * rain.radius / RAIN_OCCLUSION_SIZE as f32;
    let snap = |v: f32, origin: f32| {
        let phase = lattice(origin, texel).1;
        ((v + phase) / texel).floor() * texel - phase
    };
    let eye = Vec3::new(
        snap(cam.x, origin.x),
        cam.y + rain.height[1] + RAIN_OCCLUDER_REACH,
        snap(cam.z, origin.z),
    );
    let far = RAIN_OCCLUDER_REACH + (rain.height[1] - rain.height[0]);
    let view = Mat4::look_at_rh(eye, eye - Vec3::Y, -Vec3::Z);
    let proj = Mat4::orthographic_rh(
        -rain.radius,
        rain.radius,
        -rain.radius,
        rain.radius,
        0.0,
        far,
    );
    proj * view
}

/// The rain's largest quad extent past the box its instance is culled by, in metres: half the longest
/// streak, the widest pixel-floored width and a slack. `pixel` is the world size of one output pixel
/// at distance 1. It also covers the splash droplets' quads, whose centres stay inside their column.
pub fn rain_cull_margin(rain: &RainData, pixel: f32) -> f32 {
    // A splash droplet never moves faster than this.
    const SPLASH_QUAD_SPEED: f32 = 1.5;
    let gust = 1.0 + rain.gust.abs();
    let speed = Vec3::new(
        rain.wind[0].abs() * gust,
        rain.fall_speed[0].abs().max(rain.fall_speed[1].abs()),
        rain.wind[2].abs() * gust,
    )
    .length()
    .max(SPLASH_QUAD_SPEED);
    // No drop or splash of the block is farther from the eye than this.
    let across = (rain.radius + 2.0 * rain.cell) * std::f32::consts::SQRT_2;
    let up = rain.height[0]
        .abs()
        .max(rain.height[1].abs() + RAIN_OCCLUDER_REACH)
        + 2.0 * rain.cell;
    let reach = Vec2::new(across, up).length();
    0.5 * speed * (rain.streak / 60.0).abs() + rain.drop_width.max(pixel * reach.max(1.0)) + 0.05
}

/// Whether the box `[lo, hi]`, grown by `margin`, touches the frustum of the inward planes `(n, d)`:
/// the CPU twin of `rain.wgsl::rain_in_frustum`.
#[cfg(test)]
pub(crate) fn rain_box_kept(
    planes: &[ludion_core::math::glam::Vec4; 6],
    lo: Vec3,
    hi: Vec3,
    margin: f32,
) -> bool {
    planes.iter().all(|p| {
        let n = p.truncate();
        let far = Vec3::select(n.cmpge(Vec3::ZERO), hi, lo);
        n.dot(far) + p.w >= -margin
    })
}

/// Whether tile `tile`'s box, grown by `margin`, touches the frustum: the CPU twin of `rain.wgsl`'s
/// tile test.
#[cfg(test)]
pub(crate) fn rain_tile_kept(
    planes: &[ludion_core::math::glam::Vec4; 6],
    tile: IVec3,
    cell: f32,
    phase: Vec3,
    margin: f32,
) -> bool {
    let lo = tile.as_vec3() * cell - phase;
    rain_box_kept(planes, lo, lo + Vec3::splat(cell), margin)
}

/// The world height of the surface a stored map `depth` means: the CPU twin of the shader's inverse.
/// A straight-down orthographic depth is affine in height, so the matrix's `y` column and translation
/// invert it with no unprojection.
pub fn occluder_height(view: &Mat4, depth: f32) -> f32 {
    (depth - view.w_axis.z) / view.y_axis.z
}

/// One round of PCG, the shader's `pcg`.
fn pcg(v: u32) -> u32 {
    let s = v.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let w = ((s >> ((s >> 28) + 4)) ^ s).wrapping_mul(277_803_737);
    (w >> 22) ^ w
}

/// The top 24 bits as a float in `[0, 1)`, the shader's `unit_hash`.
fn unit_hash(h: u32) -> f32 {
    (h >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// The hash of drop `k` of `tile` under `seed`: the state the shader derives every drop value from.
/// `shift` is the scene origin's own tile, so `tile + shift` is the world's.
pub fn drop_hash(tile: IVec3, shift: IVec3, k: u32, seed: u32) -> u32 {
    let tile = tile.wrapping_add(shift);
    let mut h = pcg(seed);
    h = pcg(h ^ tile.x as u32);
    h = pcg(h ^ tile.y as u32);
    h = pcg(h ^ tile.z as u32);
    pcg(h ^ k)
}

fn fract(x: f32) -> f32 {
    x - x.floor()
}

/// Side of one ripple cell, in metres: world xz is tiled in squares of this size.
pub const RIPPLE_CELL: f32 = 0.35;
/// Seconds between the rings of one cell.
pub const RIPPLE_PERIOD: f32 = 0.7;
/// Radius a ring grows to before it fades out, in metres.
pub const RIPPLE_RADIUS: f32 = 0.16;
/// Distance between the crests of a ring, in metres.
pub const RIPPLE_WAVELENGTH: f32 = 0.05;
/// Half-width of the band around a ring's radius where it has any height, in metres.
pub const RIPPLE_WINDOW: f32 = 0.03;
/// How near a cell side a point must be for the neighbour past it to hold a ring that touches it:
/// `RIPPLE_RADIUS + RIPPLE_WINDOW` plus float slack.
const RIPPLE_REACH: f32 = RIPPLE_RADIUS + RIPPLE_WINDOW + 0.01;

/// The slope of the ripple height field at `xz` relative to the scene's origin, `rain_ripple.wgsl`'s
/// `ripple_slope`; `phase` and `cells` are the origin's [`lattice`] at [`RIPPLE_CELL`] on x and z. Each cell of
/// [`RIPPLE_CELL`] sends one ring per [`RIPPLE_PERIOD`] from a hashed origin inside it; the ring is
/// `sin(k (d - r)) / k` (`k = 2 pi / RIPPLE_WAVELENGTH`, so its crest slope is the amplitude) under a smooth
/// window of half-width [`RIPPLE_WINDOW`] and a `(1 - age)^2` fade. A ring reaches at most
/// `RIPPLE_RADIUS + RIPPLE_WINDOW` from its origin, under a cell's width, so the 3x3 cells around a point
/// hold every ring that touches it and the field has no seam; the loop visits only those whose ring can
/// reach, in the 3x3 order. A pure function of `(xz, time, seed)`.
pub fn ripple_slope(xz: Vec2, time: f32, seed: u32, phase: Vec2, cells: IVec2) -> Vec2 {
    let at = xz + phase;
    let cell = (at / RIPPLE_CELL).floor();
    let k = std::f32::consts::TAU / RIPPLE_WAVELENGTH;
    let mut sum = Vec2::ZERO;
    let o = at - cell * RIPPLE_CELL;
    let lo = |o: f32| if o < RIPPLE_REACH { -1 } else { 0 };
    let hi = |o: f32| if o > RIPPLE_CELL - RIPPLE_REACH { 1 } else { 0 };
    for dj in lo(o.y)..=hi(o.y) {
        for di in lo(o.x)..=hi(o.x) {
            let i = cell.x as i32 + di;
            let j = cell.y as i32 + dj;
            let mut h = pcg(seed ^ 0x9e37_79b9);
            h = pcg(h ^ i.wrapping_add(cells.x) as u32);
            h = pcg(h ^ j.wrapping_add(cells.y) as u32);
            let phase = unit_hash(pcg(h.wrapping_add(1)));
            let origin = Vec2::new(
                (i as f32 + unit_hash(pcg(h.wrapping_add(2)))) * RIPPLE_CELL,
                (j as f32 + unit_hash(pcg(h.wrapping_add(3)))) * RIPPLE_CELL,
            );
            let age = fract(time / RIPPLE_PERIOD + phase);
            let delta = at - origin;
            let d = delta.length();
            let x = d - age * RIPPLE_RADIUS;
            let u = x / RIPPLE_WINDOW;
            if u.abs() < 1.0 && d > 1.0e-6 {
                let window = (1.0 - u * u) * (1.0 - u * u);
                let fade = (1.0 - age) * (1.0 - age);
                let slope = ludion_core::math::cos(k * x) * window * fade;
                sum += delta / d * slope;
            }
        }
    }
    sum
}

/// Side of one splash cell, in metres.
pub const SPLASH_CELL: f32 = 0.5;
/// Seconds one cell's splash slot lasts.
pub const SPLASH_SLOT: f32 = 0.16;
/// Splash probability per slot at `intensity x splashes` of 1.
pub const SPLASH_RATE: f32 = 0.5;
/// The farthest splashes reach from the camera on x and z, in metres.
pub const SPLASH_REACH: f32 = 12.0;
/// Quads per splash: one ring and four droplets.
pub const SPLASH_QUADS: u32 = 5;

/// One splash of a cell's current slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Splash {
    /// World xz of the splash's origin, inside its cell.
    pub xz: Vec2,
    /// Progress through the slot, in `[0, 1)`.
    pub age: f32,
    /// The droplets' angular offset, in turns.
    pub spin: f32,
}

/// The splash of cell `cell` at game `time` under `seed` and probability `p`, `rain.wgsl`'s splash
/// field. A lower `p` keeps a subset of the splashes a higher `p` draws, unchanged. `shift` is the
/// scene origin's own cell: it moves the hash to the world's cell, and `cell` still places the splash.
pub fn splash_at(cell: IVec2, shift: IVec2, time: f32, seed: u32, p: f32) -> Option<Splash> {
    let world = cell.wrapping_add(shift);
    let mut h = pcg(seed ^ 0x85eb_ca6b);
    h = pcg(h ^ world.x as u32);
    h = pcg(h ^ world.y as u32);
    let phase = unit_hash(pcg(h.wrapping_add(1)));
    let u = time / SPLASH_SLOT + phase;
    let slot = u.floor() as i32;
    let age = fract(u);
    let hs = pcg(h ^ slot as u32);
    if unit_hash(pcg(hs.wrapping_add(1))) >= p {
        return None;
    }
    Some(Splash {
        xz: Vec2::new(
            (cell.x as f32 + unit_hash(pcg(hs.wrapping_add(2)))) * SPLASH_CELL,
            (cell.y as f32 + unit_hash(pcg(hs.wrapping_add(3)))) * SPLASH_CELL,
        ),
        age,
        spin: unit_hash(pcg(hs.wrapping_add(4))),
    })
}

/// The splash lattice block one frame draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplashLayout {
    /// The lowest cell `(i, j)` of the block.
    pub base: IVec2,
    /// Cells per side.
    pub n: u32,
    /// Instances to draw: `n² x 5`, or 0 when no splash can appear.
    pub instances: u32,
}

/// The splash probability per slot: `splash_rate x SPLASH_RATE x density`, clamped to `[0, 1]`.
pub fn splash_probability(rain: &RainData, density: f32) -> f32 {
    (rain.splash_rate * SPLASH_RATE * density).clamp(0.0, 1.0)
}

/// The cell block and instance count of the splashes of `rain` seen from `cam`; `density` is the
/// quality's `rain_density`.
pub fn splash_layout(rain: &RainData, cam: Vec3, density: f32) -> SplashLayout {
    let reach = rain.radius.min(SPLASH_REACH);
    let n = (2.0 * reach / SPLASH_CELL).ceil() as u32 + 1;
    let from = ((Vec2::new(cam.x, cam.z) - Vec2::splat(reach)) / SPLASH_CELL).floor();
    let drawn = splash_probability(rain, density) > 0.0;
    SplashLayout {
        base: IVec2::new(from.x as i32, from.y as i32),
        n,
        instances: if drawn { n * n * SPLASH_QUADS } else { 0 },
    }
}

/// World position of drop `k` of `tile` at `rain.time_s`, the CPU twin of the shader. It never reads a
/// camera: the drop wraps inside its own tile column.
pub fn drop_position(rain: &RainData, tile: IVec3, k: u32) -> Vec3 {
    drop_state(rain, tile, k).0
}

/// Position and world velocity of one drop.
pub fn drop_state(rain: &RainData, tile: IVec3, k: u32) -> (Vec3, Vec3) {
    let h = drop_hash(tile, IVec3::ZERO, k, rain.seed);
    let hx = unit_hash(pcg(h.wrapping_add(1)));
    let hz = unit_hash(pcg(h.wrapping_add(2)));
    let phase = unit_hash(pcg(h.wrapping_add(3)));
    let speed_t = unit_hash(pcg(h.wrapping_add(4)));
    let gust_t = unit_hash(pcg(h.wrapping_add(5)));
    let cell = rain.cell;
    let t = rain.time_s;
    let speed = rain.fall_speed[0] * (1.0 - speed_t) + rain.fall_speed[1] * speed_t;
    let g = 1.0 - rain.gust + 2.0 * rain.gust * gust_t;
    let fall = fract(phase + t * speed / cell);
    let pos = Vec3::new(
        (tile.x as f32 + fract(hx + t * rain.wind[0] * g / cell)) * cell,
        (tile.y as f32 + 1.0 - fall) * cell,
        (tile.z as f32 + fract(hz + t * rain.wind[2] * g / cell)) * cell,
    );
    let vel = Vec3::new(rain.wind[0] * g, -speed, rain.wind[2] * g);
    (pos, vel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cull::Frustum;

    /// One PCG round of 0, computed independently of this file.
    const PCG_OF_ZERO: u32 = 129_708_002;

    fn rain() -> RainData {
        RainData {
            radius: 16.0,
            height: [-6.0, 14.0],
            cell: 4.0,
            fall_speed: [7.0, 9.0],
            wind: [1.2, 0.0, 0.4],
            gust: 0.15,
            drop_width: 0.006,
            streak: 1.0,
            color: [0.55, 0.6, 0.65, 0.25],
            lit: true,
            medium: 1.0,
            occlusion: true,
            wetness: 0.0,
            ripples: 0.0,
            splash_rate: 0.0,
            shadowed: false,
            backlight: 0.0,
            seed: 0,
            time_s: 3.25,
            per_tile: 96,
        }
    }

    /// Two cameras 2 m apart see the same tiles' drops at the same world positions: nothing swims.
    #[test]
    fn drop_position_does_not_depend_on_the_camera() {
        let r = rain();
        let a = rain_layout(&r, Vec3::new(10.0, 1.6, 10.0), Vec3::ZERO);
        let b = rain_layout(&r, Vec3::new(12.0, 1.6, 10.0), Vec3::ZERO);
        // Tile (1, 0, 1) lies in both blocks.
        assert_ne!(a.base, b.base, "the block follows the camera");
        let tile = IVec3::new(a.base.x + 4, a.base.y + 1, a.base.z + 4);
        let inside = |l: &RainLayout| {
            (0..l.n_xz as i32).contains(&(tile.x - l.base.x))
                && (0..l.n_y as i32).contains(&(tile.y - l.base.y))
                && (0..l.n_xz as i32).contains(&(tile.z - l.base.z))
        };
        assert!(inside(&a) && inside(&b));
        for k in 0..r.per_tile {
            assert_eq!(drop_position(&r, tile, k), drop_position(&r, tile, k));
        }
    }

    /// A drop stays inside its own tile on x, z and y, whatever the time.
    #[test]
    fn a_drop_wraps_inside_its_tile() {
        let mut r = rain();
        let tile = IVec3::new(-3, 2, 5);
        for t in [0.0, 0.7, 31.4, 4095.9] {
            r.time_s = t;
            for k in 0..r.per_tile {
                let p = drop_position(&r, tile, k);
                let lo = tile.as_vec3() * r.cell;
                let hi = lo + Vec3::splat(r.cell);
                assert!(
                    p.cmpge(lo - Vec3::splat(1e-3)).all() && p.cmple(hi + Vec3::splat(1e-3)).all(),
                    "drop {k} at t={t} is {p}, outside {lo}..{hi}"
                );
            }
        }
    }

    #[test]
    fn a_drop_falls_and_depends_on_the_seed() {
        let mut r = rain();
        let tile = IVec3::new(0, 0, 0);
        let early = drop_position(&r, tile, 3);
        r.time_s += 0.01;
        let later = drop_position(&r, tile, 3);
        assert!(
            later.y < early.y || later.y > early.y + r.cell - 0.5,
            "it falls or wraps"
        );
        r.seed = 9;
        assert_ne!(drop_position(&r, tile, 3), later);
        assert_ne!(
            drop_hash(tile, IVec3::ZERO, 0, 0),
            drop_hash(tile, IVec3::ZERO, 0, 1)
        );
        assert_ne!(
            drop_hash(tile, IVec3::ZERO, 0, 0),
            drop_hash(tile, IVec3::ZERO, 1, 0)
        );
    }

    /// A point far from every ring has no slope: cells' rings never reach past 0.19 m.
    #[test]
    fn ripples_are_zero_far_from_any_ring() {
        // At age 0 every ring has radius 0, so only the 0.03 m window around each origin is lit; find a
        // point farther than the window from all nine origins by scanning a few candidates.
        let quiet = (0..200)
            .map(|n| Vec2::new(0.013 * n as f32, 0.007 * n as f32))
            .filter(|p| ripple_slope(*p, 0.0, 0, Vec2::ZERO, IVec2::ZERO).length() == 0.0)
            .count();
        assert!(
            quiet > 20,
            "most of the floor is flat at one instant: {quiet}"
        );
    }

    #[test]
    fn ripples_repeat_every_period() {
        for n in 0..40 {
            let p = Vec2::new(0.11 * n as f32 + 0.02, 0.07 * n as f32);
            let a = ripple_slope(p, 0.3, 5, Vec2::ZERO, IVec2::ZERO);
            let b = ripple_slope(p, 0.3 + RIPPLE_PERIOD, 5, Vec2::ZERO, IVec2::ZERO);
            assert!((a - b).length() < 2.0e-3, "{p}: {a} vs {b}");
        }
    }

    #[test]
    fn ripples_move_with_time_and_depend_on_the_seed() {
        let differs = |f: &dyn Fn(Vec2) -> (Vec2, Vec2)| {
            (0..400).any(|n| {
                let p = Vec2::new(0.031 * n as f32, 0.017 * n as f32);
                let (a, b) = f(p);
                (a - b).length() > 1.0e-3
            })
        };
        assert!(differs(&|p| (
            ripple_slope(p, 0.0, 1, Vec2::ZERO, IVec2::ZERO),
            ripple_slope(p, 0.2, 1, Vec2::ZERO, IVec2::ZERO)
        )));
        assert!(differs(&|p| (
            ripple_slope(p, 0.2, 1, Vec2::ZERO, IVec2::ZERO),
            ripple_slope(p, 0.2, 2, Vec2::ZERO, IVec2::ZERO)
        )));
        assert_eq!(
            ripple_slope(Vec2::new(1.0, 2.0), 0.2, 1, Vec2::ZERO, IVec2::ZERO),
            ripple_slope(Vec2::new(1.0, 2.0), 0.2, 1, Vec2::ZERO, IVec2::ZERO)
        );
    }

    /// The whole neighbourhood: the reference the windowed loop must equal bit for bit.
    fn ripple_slope_3x3(xz: Vec2, time: f32, seed: u32) -> Vec2 {
        let cell = (xz / RIPPLE_CELL).floor();
        let k = std::f32::consts::TAU / RIPPLE_WAVELENGTH;
        let mut sum = Vec2::ZERO;
        for dj in -1..=1 {
            for di in -1..=1 {
                let i = cell.x as i32 + di;
                let j = cell.y as i32 + dj;
                let mut h = pcg(seed ^ 0x9e37_79b9);
                h = pcg(h ^ i as u32);
                h = pcg(h ^ j as u32);
                let phase = unit_hash(pcg(h.wrapping_add(1)));
                let origin = Vec2::new(
                    (i as f32 + unit_hash(pcg(h.wrapping_add(2)))) * RIPPLE_CELL,
                    (j as f32 + unit_hash(pcg(h.wrapping_add(3)))) * RIPPLE_CELL,
                );
                let age = fract(time / RIPPLE_PERIOD + phase);
                let delta = xz - origin;
                let d = delta.length();
                let x = d - age * RIPPLE_RADIUS;
                let u = x / RIPPLE_WINDOW;
                if u.abs() < 1.0 && d > 1.0e-6 {
                    let window = (1.0 - u * u) * (1.0 - u * u);
                    let fade = (1.0 - age) * (1.0 - age);
                    let slope = ludion_core::math::cos(k * x) * window * fade;
                    sum += delta / d * slope;
                }
            }
        }
        sum
    }

    #[test]
    fn ripple_window_equals_the_full_neighbourhood() {
        // A grid over a few cells on both sides of zero, near and far from the origin, plus points on
        // and just beside every cell side and window threshold.
        let mut axis: Vec<f32> = (0..150).map(|n| -0.74 + 0.00993 * n as f32).collect();
        for cell in -3..4 {
            for offset in [0.0, RIPPLE_REACH, RIPPLE_CELL - RIPPLE_REACH] {
                let at = cell as f32 * RIPPLE_CELL + offset;
                axis.extend([at - 1.0e-4, at, at + 1.0e-4]);
            }
        }
        let mut lit = 0u32;
        for origin in [Vec2::ZERO, Vec2::new(-213.4, 877.1)] {
            for (time, seed) in [(0.0, 0), (0.31, 9), (1.77, 9), (12.5, 0xdead_beef)] {
                for &z in &axis {
                    for &x in &axis {
                        let p = origin + Vec2::new(x, z);
                        let a = ripple_slope(p, time, seed, Vec2::ZERO, IVec2::ZERO);
                        let b = ripple_slope_3x3(p, time, seed);
                        assert_eq!(
                            a.to_array().map(f32::to_bits),
                            b.to_array().map(f32::to_bits),
                            "{p} t={time} seed={seed}: {a} vs {b}"
                        );
                        lit += u32::from(b != Vec2::ZERO);
                    }
                }
            }
        }
        assert!(lit > 1000, "the points cross rings: {lit}");
    }

    /// The world corners and centre of one drop's quad, `rain_vertex`'s arithmetic.
    fn drop_quad(
        rain: &RainData,
        tile: IVec3,
        k: u32,
        eye: Vec3,
        forward: Option<Vec3>,
        pixel: f32,
    ) -> [Vec3; 5] {
        let (pos, vel) = drop_state(rain, tile, k);
        let to_pos = pos - eye;
        let view_dir = forward.unwrap_or(to_pos);
        let axis = vel.normalize();
        let side = axis.cross(view_dir);
        let side = if side.length() > 1e-4 {
            side / side.length()
        } else {
            Vec3::X
        };
        let dist = if forward.is_some() {
            1.0
        } else {
            to_pos.length()
        };
        let width = rain.drop_width.max(pixel * dist);
        let half_len = 0.5 * vel.length() * rain.streak / 60.0;
        let at = |x: f32, y: f32| pos + axis * (y * half_len) + side * (x * 0.5 * width);
        [
            pos,
            at(-1.0, -1.0),
            at(1.0, -1.0),
            at(-1.0, 1.0),
            at(1.0, 1.0),
        ]
    }

    #[test]
    fn tile_cull_keeps_every_visible_drop() {
        assert!(
            include_str!("shaders/rain.wgsl").contains(&format!(
                "const RAIN_OCCLUDER_REACH: f32 = {RAIN_OCCLUDER_REACH:.1};"
            )),
            "the shader's copy of the occluder reach"
        );
        let eye = Vec3::new(3.7, 1.6, -9.2);
        let windy = RainData {
            wind: [6.0, 0.0, -3.0],
            streak: 3.0,
            drop_width: 0.03,
            per_tile: 24,
            time_s: 811.3,
            ..rain()
        };
        let still = RainData {
            per_tile: 24,
            ..rain()
        };
        let perspective = Mat4::perspective_rh(50f32.to_radians(), 16.0 / 9.0, 0.1, 200.0);
        let ortho = Mat4::orthographic_rh(-8.0, 8.0, -4.5, 4.5, 0.1, 60.0);
        let mut visible = 0u32;
        for r in [still, windy] {
            let layout = rain_layout(&r, eye, Vec3::ZERO);
            for (projection, is_ortho) in [(perspective, false), (ortho, true)] {
                for yaw in 0..8 {
                    for pitch in [-1.3f32, -0.35, 0.0, 0.6, 1.4] {
                        let yaw = yaw as f32 * std::f32::consts::FRAC_PI_4 + 0.1;
                        let forward = Vec3::new(
                            yaw.sin() * pitch.cos(),
                            pitch.sin(),
                            -yaw.cos() * pitch.cos(),
                        );
                        let view_proj = projection * Mat4::look_to_rh(eye, forward, Vec3::Y);
                        let planes = Frustum::from_view_proj(view_proj).planes();
                        let pixel = 2.0 / (projection.y_axis.y.abs() * 1080.0);
                        let margin = rain_cull_margin(&r, pixel);
                        let ortho_forward = is_ortho.then_some(forward);
                        for l in 0..layout.n_y as i32 {
                            for j in 0..layout.n_xz as i32 {
                                for i in 0..layout.n_xz as i32 {
                                    let tile = layout.base + IVec3::new(i, l, j);
                                    if rain_tile_kept(&planes, tile, r.cell, Vec3::ZERO, margin) {
                                        continue;
                                    }
                                    for k in 0..r.per_tile {
                                        for p in drop_quad(&r, tile, k, eye, ortho_forward, pixel) {
                                            let c = view_proj * p.extend(1.0);
                                            let inside = c.w > 0.0
                                                && c.x.abs() <= c.w
                                                && c.y.abs() <= c.w
                                                && (0.0..=c.w).contains(&c.z);
                                            assert!(!inside, "culled {tile} drop {k} shows {p}");
                                        }
                                    }
                                }
                            }
                        }
                        for l in 0..layout.n_y as i32 {
                            let tile = layout.base + IVec3::new(layout.n_xz as i32 / 2, l, 0);
                            for k in 0..r.per_tile {
                                let c = view_proj * drop_position(&r, tile, k).extend(1.0);
                                visible += u32::from(c.w > 0.0 && c.x.abs() <= c.w);
                            }
                        }
                    }
                }
            }
        }
        assert!(visible > 0, "the sweep sees drops");

        // A level default camera keeps under half the tiles.
        let layout = rain_layout(&still, eye, Vec3::ZERO);
        let view_proj = perspective * Mat4::look_to_rh(eye, -Vec3::Z, Vec3::Y);
        let planes = Frustum::from_view_proj(view_proj).planes();
        let margin = rain_cull_margin(&still, 2.0 / (perspective.y_axis.y * 1080.0));
        let total = layout.n_xz * layout.n_xz * layout.n_y;
        let kept = (0..total)
            .filter(|&t| {
                let n = layout.n_xz;
                let tile = layout.base
                    + IVec3::new((t % n) as i32, (t / (n * n)) as i32, ((t / n) % n) as i32);
                rain_tile_kept(&planes, tile, still.cell, Vec3::ZERO, margin)
            })
            .count() as u32;
        assert!(kept > 0 && kept * 2 <= total, "kept {kept} of {total}");
    }

    /// `rain.wgsl`'s splash column half-width and droplet launch speed.
    const SPLASH_SPREAD: f32 = 0.3;
    const SPLASH_DROP_SPEED: f32 = 1.2;

    /// The world corners of one splash quad, `splash_vertex`'s arithmetic: part 0 is the ring, parts
    /// 1-4 are droplets, with the hashed speed `vh` and `spin` given.
    #[allow(clippy::too_many_arguments)]
    fn splash_quad(
        rain: &RainData,
        origin: Vec2,
        top: f32,
        age: f32,
        part: u32,
        vh: f32,
        spin: f32,
        eye: Vec3,
        forward: Option<Vec3>,
        pixel: f32,
    ) -> [Vec3; 4] {
        const CORNERS: [(f32, f32); 4] = [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)];
        let base = Vec3::new(origin.x, top, origin.y);
        if part == 0 {
            let half = 0.03 + (0.12 - 0.03) * age;
            return CORNERS.map(|(x, y)| base + Vec3::new(x * half, 0.01, y * half));
        }
        let theta = std::f32::consts::TAU * (spin + (part - 1) as f32 / 4.0);
        let tau = age * SPLASH_SLOT;
        let vel = Vec3::new(
            theta.cos() * vh,
            SPLASH_DROP_SPEED - 9.81 * tau,
            theta.sin() * vh,
        );
        let pos = base
            + Vec3::new(
                vel.x * tau,
                SPLASH_DROP_SPEED * tau - 4.905 * tau * tau,
                vel.z * tau,
            );
        let to_pos = pos - eye;
        let view_dir = forward.unwrap_or(to_pos);
        let axis = vel.normalize();
        let side = axis.cross(view_dir);
        let side = if side.length() > 1e-4 {
            side / side.length()
        } else {
            Vec3::X
        };
        let dist = if forward.is_some() {
            1.0
        } else {
            to_pos.length()
        };
        let width = rain.drop_width.max(pixel * dist);
        let half_len = 0.5 * vel.length() * rain.streak / 60.0;
        CORNERS.map(|(x, y)| pos + axis * (y * half_len) + side * (x * 0.5 * width))
    }

    /// The column box `splash_vertex` culls the splash at `origin` by.
    fn splash_column(rain: &RainData, origin: Vec2, eye: Vec3) -> (Vec3, Vec3) {
        let lo = Vec3::new(
            origin.x - SPLASH_SPREAD,
            eye.y + rain.height[0],
            origin.y - SPLASH_SPREAD,
        );
        let hi = Vec3::new(
            origin.x + SPLASH_SPREAD,
            eye.y + rain.height[1] + RAIN_OCCLUDER_REACH,
            origin.y + SPLASH_SPREAD,
        );
        (lo, hi)
    }

    #[test]
    fn splash_cull_keeps_every_visible_splash() {
        let shader = include_str!("shaders/rain.wgsl");
        for (name, value) in [
            ("SPLASH_SPREAD", SPLASH_SPREAD),
            ("SPLASH_DROP_SPEED", SPLASH_DROP_SPEED),
            ("SPLASH_SLOT", SPLASH_SLOT),
            ("RAIN_OCCLUDER_REACH", RAIN_OCCLUDER_REACH),
        ] {
            let text = format!("const {name}: f32 = {value:?};");
            assert!(shader.contains(&text), "the shader's copy: {text}");
        }
        // Culled splashes farther than this from the frustum are skipped: no quad strays so far from
        // its column.
        const NEAR: f32 = 1.0;
        let eye = Vec3::new(3.7, 1.6, -9.2);
        let windy = RainData {
            wind: [6.0, 0.0, -3.0],
            streak: 3.0,
            drop_width: 0.03,
            splash_rate: 1.0,
            time_s: 811.3,
            ..rain()
        };
        let still = RainData {
            splash_rate: 1.0,
            ..rain()
        };
        let perspective = Mat4::perspective_rh(50f32.to_radians(), 16.0 / 9.0, 0.1, 200.0);
        let ortho = Mat4::orthographic_rh(-8.0, 8.0, -4.5, 4.5, 0.1, 60.0);
        let mut checked = 0u32;
        for r in [still, windy] {
            let layout = splash_layout(&r, eye, 1.0);
            let (low, high) = (
                eye.y + r.height[0],
                eye.y + r.height[1] + RAIN_OCCLUDER_REACH,
            );
            let tops = [
                low,
                eye.y - 1.6,
                eye.y,
                eye.y + r.height[1],
                high - 30.0,
                high,
            ];
            for (projection, is_ortho) in [(perspective, false), (ortho, true)] {
                for yaw in 0..8 {
                    for pitch in [-1.3f32, -0.35, 0.0, 0.6, 1.4] {
                        let yaw = yaw as f32 * std::f32::consts::FRAC_PI_4 + 0.1;
                        let forward = Vec3::new(
                            yaw.sin() * pitch.cos(),
                            pitch.sin(),
                            -yaw.cos() * pitch.cos(),
                        );
                        let view_proj = projection * Mat4::look_to_rh(eye, forward, Vec3::Y);
                        let planes = Frustum::from_view_proj(view_proj).planes();
                        let pixel = 2.0 / (projection.y_axis.y.abs() * 1080.0);
                        let margin = rain_cull_margin(&r, pixel);
                        let ortho_forward = is_ortho.then_some(forward);
                        // Half-cell steps put an origin on every cell's corners, edges and centre.
                        for j in 0..=2 * layout.n {
                            for i in 0..=2 * layout.n {
                                let origin = (layout.base.as_vec2()
                                    + Vec2::new(i as f32, j as f32) * 0.5)
                                    * SPLASH_CELL;
                                let (lo, hi) = splash_column(&r, origin, eye);
                                if rain_box_kept(&planes, lo, hi, margin)
                                    || !rain_box_kept(&planes, lo, hi, NEAR)
                                {
                                    continue;
                                }
                                checked += 1;
                                let check = |top: f32, quad: [Vec3; 4]| {
                                    for p in quad {
                                        let c = view_proj * p.extend(1.0);
                                        let inside = c.w > 0.0
                                            && c.x.abs() <= c.w
                                            && c.y.abs() <= c.w
                                            && (0.0..=c.w).contains(&c.z);
                                        assert!(
                                            !inside,
                                            "culled splash at {origin} top {top} shows {p}, \
                                             forward {forward} ortho {is_ortho}"
                                        );
                                    }
                                };
                                for top in tops {
                                    // 0.764 is the age at the droplets' apex.
                                    for age in [0.0, 0.15, 0.3, 0.45, 0.6, 0.764, 0.9, 1.0] {
                                        let quad = |part, vh, spin| {
                                            splash_quad(
                                                &r,
                                                origin,
                                                top,
                                                age,
                                                part,
                                                vh,
                                                spin,
                                                eye,
                                                ortho_forward,
                                                pixel,
                                            )
                                        };
                                        check(top, quad(0, 0.0, 0.0));
                                        for part in 1..SPLASH_QUADS {
                                            for spin in [0.0, 0.0625, 0.125, 0.1875] {
                                                for vh in [0.45, 0.75] {
                                                    check(top, quad(part, vh, spin));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(
            checked > 1000,
            "the sweep culls near the frustum: {checked}"
        );

        // A level default camera culls some of the block's cells.
        let layout = splash_layout(&still, eye, 1.0);
        let view_proj = perspective * Mat4::look_to_rh(eye, -Vec3::Z, Vec3::Y);
        let planes = Frustum::from_view_proj(view_proj).planes();
        let margin = rain_cull_margin(&still, 2.0 / (perspective.y_axis.y * 1080.0));
        let total = layout.n * layout.n;
        let kept = (0..total)
            .filter(|&c| {
                let cell = layout.base + IVec2::new((c % layout.n) as i32, (c / layout.n) as i32);
                let origin = (cell.as_vec2() + Vec2::splat(0.5)) * SPLASH_CELL;
                let (lo, hi) = splash_column(&still, origin, eye);
                rain_box_kept(&planes, lo, hi, margin)
            })
            .count() as u32;
        assert!(kept > 0 && kept < total, "kept {kept} of {total}");
    }

    /// The field is continuous across every cell edge: the 3x3 neighbourhood leaves no seam.
    #[test]
    fn ripples_have_no_seam_at_cell_edges() {
        let eps = 1.0e-5;
        for k in -3..4 {
            for n in 0..60 {
                let t = 0.011 * n as f32;
                let z = 0.0173 * n as f32 - 0.4;
                let x = k as f32 * RIPPLE_CELL;
                let left = ripple_slope(Vec2::new(x - eps, z), t, 9, Vec2::ZERO, IVec2::ZERO);
                let right = ripple_slope(Vec2::new(x + eps, z), t, 9, Vec2::ZERO, IVec2::ZERO);
                assert!(
                    (left - right).length() < 0.05,
                    "x = {x} z = {z}: {left} vs {right}"
                );
            }
        }
    }

    fn cells() -> impl Iterator<Item = IVec2> {
        (0..64).flat_map(|j| (0..64).map(move |i| IVec2::new(i - 32, j - 32)))
    }

    #[test]
    fn a_splash_is_deterministic_and_inside_its_cell() {
        for cell in cells().take(500) {
            let a = splash_at(cell, IVec2::ZERO, 1.37, 4, 1.0);
            assert_eq!(a, splash_at(cell, IVec2::ZERO, 1.37, 4, 1.0));
            let s = a.expect("p = 1 always splashes");
            assert!((0.0..1.0).contains(&s.age) && (0.0..1.0).contains(&s.spin));
            let local = s.xz / SPLASH_CELL - cell.as_vec2();
            assert!(local.cmpge(Vec2::ZERO).all() && local.cmplt(Vec2::ONE).all());
        }
    }

    #[test]
    fn the_splash_fraction_follows_p_and_lower_p_draws_a_subset() {
        let present = |p: f32| {
            cells()
                .filter_map(|c| splash_at(c, IVec2::ZERO, 2.5, 1, p).map(|s| (c, s)))
                .collect::<Vec<_>>()
        };
        for p in [0.25, 0.5] {
            let frac = present(p).len() as f32 / 4096.0;
            assert!((frac - p).abs() < 0.03, "p {p}: {frac}");
        }
        let (low, high) = (present(0.25), present(0.5));
        for (c, s) in &low {
            assert!(high.iter().any(|(c2, s2)| c2 == c && s2 == s), "{c}");
        }
        assert!(present(0.0).is_empty());
    }

    #[test]
    fn a_splash_slot_advances_and_age_wraps() {
        let cell = IVec2::new(3, -2);
        let a = splash_at(cell, IVec2::ZERO, 0.5, 0, 1.0).unwrap();
        let b = splash_at(cell, IVec2::ZERO, 0.5 + SPLASH_SLOT, 0, 1.0).unwrap();
        assert!((a.age - b.age).abs() < 2.0e-3 || (a.age - b.age).abs() > 0.998);
        assert_ne!(a.xz, b.xz, "the next slot is a new splash");
        let early = splash_at(cell, IVec2::ZERO, 0.5, 0, 1.0).unwrap();
        let later = splash_at(cell, IVec2::ZERO, 0.5 + 0.9 * SPLASH_SLOT, 0, 1.0).unwrap();
        assert!(
            later.age < early.age || later.xz != early.xz,
            "it ages or wraps"
        );
    }

    #[test]
    fn the_splash_layout_covers_the_reach_and_is_empty_at_zero() {
        let mut r = rain();
        r.splash_rate = 1.0;
        let cam = Vec3::new(3.3, 1.2, -7.1);
        let l = splash_layout(&r, cam, 1.0);
        assert_eq!((l.n, l.instances), (49, 12_005));
        let centre = (l.base.as_vec2() + Vec2::splat(l.n as f32 / 2.0)) * SPLASH_CELL;
        assert!((centre - Vec2::new(cam.x, cam.z)).abs().max_element() < SPLASH_CELL);
        assert_eq!(splash_layout(&r, cam, 0.0).instances, 0);
        r.splash_rate = 0.0;
        assert_eq!(splash_layout(&r, cam, 1.0).instances, 0);
    }

    /// The hash is pinned: it is the WGSL's, and a drift here moves every frame of rain.
    #[test]
    fn the_hash_matches_the_shader_rounds() {
        assert_eq!(pcg(0), PCG_OF_ZERO);
        let h = drop_hash(IVec3::new(1, -2, 3), IVec3::ZERO, 7, 42);
        assert_eq!(h, drop_hash(IVec3::new(1, -2, 3), IVec3::ZERO, 7, 42));
        assert_ne!(h, drop_hash(IVec3::new(1, -2, 4), IVec3::ZERO, 7, 42));
    }

    /// Moving the camera by less than a texel keeps the map still; a whole texel moves it.
    #[test]
    fn the_occlusion_snap_is_stable_under_a_sub_texel_move() {
        let r = rain();
        let texel = 2.0 * r.radius / RAIN_OCCLUSION_SIZE as f32;
        let base = Vec3::new(10.0 + 0.25 * texel, 1.6, -7.0 + 0.25 * texel);
        let a = occlusion_view(&r, base, Vec3::ZERO);
        let b = occlusion_view(
            &r,
            base + Vec3::new(0.4 * texel, 0.0, 0.4 * texel),
            Vec3::ZERO,
        );
        assert_eq!(a, b, "a sub-texel move");
        let c = occlusion_view(&r, base + Vec3::new(texel, 0.0, 0.0), Vec3::ZERO);
        assert_ne!(a, c, "a texel move");
    }

    #[test]
    fn the_occlusion_map_covers_the_band_and_the_reach() {
        let r = rain();
        let cam = Vec3::new(3.0, 1.6, 4.0);
        let m = occlusion_view(&r, cam, Vec3::ZERO);
        // The top of the band's top reaches z = REACH / far; the band's bottom is z = 1.
        let far = RAIN_OCCLUDER_REACH + (r.height[1] - r.height[0]);
        let top = m.project_point3(Vec3::new(cam.x, cam.y + r.height[1], cam.z));
        assert!((top.z - RAIN_OCCLUDER_REACH / far).abs() < 1e-4, "{top:?}");
        let bottom = m.project_point3(Vec3::new(cam.x, cam.y + r.height[0], cam.z));
        assert!((bottom.z - 1.0).abs() < 1e-4, "{bottom:?}");
        let east = m.project_point3(Vec3::new(cam.x + r.radius, cam.y, cam.z));
        assert!((east.x - 1.0).abs() < 0.01, "{east:?}");
    }

    #[test]
    fn an_occluder_height_round_trips_through_the_depth() {
        let r = rain();
        let m = occlusion_view(&r, Vec3::new(-2.0, 0.5, 9.0), Vec3::ZERO);
        for y in [-5.0, 0.0, 3.0, 12.5, 40.0] {
            let depth = m.project_point3(Vec3::new(1.0, y, 2.0)).z;
            assert!((occluder_height(&m, depth) - y).abs() < 1e-3, "y={y}");
        }
    }

    #[test]
    fn the_budget_clamps_per_tile() {
        let r = rain();
        let (n_xz, n_y) = rain_tiles(r.radius, r.height, r.cell);
        assert_eq!((n_xz, n_y), (9, 6));
        let tiles = n_xz * n_xz * n_y;
        assert_eq!(rain_budget(96, tiles), (96, false));
        let (per_tile, clamped) = rain_budget(1000, tiles);
        assert!(clamped && per_tile * tiles <= MAX_RAIN_STREAKS && per_tile == 65_536 / tiles);
        assert_eq!(rain_per_tile(1.5, 1.0, 4.0), 96);
        assert_eq!(rain_per_tile(1.5, 0.5, 4.0), 48);
        assert_eq!(rain_draw_per_tile(96, 1.0), 96);
        assert_eq!(rain_draw_per_tile(96, 0.4), 38);
        assert_eq!(rain_draw_per_tile(96, 0.0), 0);
        let layout = rain_layout(&RainData { per_tile: 96, ..r }, Vec3::ZERO, Vec3::ZERO);
        assert_eq!(layout.instances, 486 * 96);
    }
}
