//! Mask weights: a 0..1 value per grid point, read from the step's input heights.

use crate::bake::Env;
use crate::document::{Band, Mask};
use crate::grid::HeightGrid;
use crate::noise::{Fractal, step_seed};
use ludion_core::math::{atan, sqrt};
use ludion_texgen::hash::mix;
use ludion_texgen::picture::Picture;

const DEGREES: f32 = 57.295_78;
/// Keeps a noise band's field apart from the noise step that shares its default seed.
const MASK_SALT: u64 = 0x6d61_736b;

pub(crate) fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A gray picture's value at `(u, v)` in `[0, 1]²` across the whole terrain, bilinear; texel
/// `(0, 0)` sits at grid point `(0, 0)`.
pub(crate) fn picture_at(pic: &Picture, u: f32, v: f32) -> f32 {
    let (w, h) = (pic.width as usize, pic.height as usize);
    let fx = u.clamp(0.0, 1.0) * (w - 1) as f32;
    let fz = v.clamp(0.0, 1.0) * (h - 1) as f32;
    let x0 = (fx.floor() as usize).min(w - 1);
    let z0 = (fz.floor() as usize).min(h - 1);
    let (x1, z1) = ((x0 + 1).min(w - 1), (z0 + 1).min(h - 1));
    let (tx, tz) = (fx - x0 as f32, fz - z0 as f32);
    let at = |x: usize, z: usize| pic.data[(z * w + x) * pic.channels];
    let a = at(x0, z0) + tx * (at(x1, z0) - at(x0, z0));
    let b = at(x0, z1) + tx * (at(x1, z1) - at(x0, z1));
    a + tz * (b - a)
}

/// The weight of `value` in a band: 1 between the bounds, ramping to 0 over `fade` outside.
fn band(value: f32, min: Option<f32>, max: Option<f32>, fade: f32) -> f32 {
    let mut w = 1.0;
    if let Some(min) = min
        && value < min
    {
        w *= if fade > 0.0 {
            smoothstep((value - (min - fade)) / fade)
        } else {
            0.0
        };
    }
    if let Some(max) = max
        && value > max
    {
        w *= if fade > 0.0 {
            smoothstep(((max + fade) - value) / fade)
        } else {
            0.0
        };
    }
    w
}

fn height_band(b: &Band, value: f32) -> f32 {
    band(value, b.min, b.max, b.fade.unwrap_or(0.0))
}

/// The weight of `mask` at point `(ix, iz)` of `before`. `index` is the step's index, the default
/// seed of a noise band.
pub(crate) fn weight(
    mask: &Mask,
    env: &Env,
    index: usize,
    before: &HeightGrid,
    (ix, iz): (usize, usize),
) -> f32 {
    let [sx, sz] = before.size();
    let [x, h, z] = before.point(ix as u32, iz as u32);
    let mut w = 1.0f32;
    if let Some(b) = &mask.height {
        w *= height_band(b, h);
    }
    if let Some(b) = &mask.slope {
        let (gx, gz) = before.gradient(ix, iz);
        let degrees = atan(sqrt(gx * gx + gz * gz)) * DEGREES;
        w *= height_band(b, degrees);
    }
    if let Some(b) = &mask.path {
        let geom = env.path(&b.path);
        let (d, _) = geom.nearest(x, z);
        let edge = (d - geom.width / 2.0).max(0.0);
        w *= band(edge, b.min, b.max, b.fade.unwrap_or(0.0));
    }
    if let Some(b) = &mask.noise {
        let fractal = Fractal {
            scale: b.scale,
            octaves: 4,
            lacunarity: 2.0,
            gain: 0.5,
            seed: mix(step_seed(env.doc.seed, b.seed, index), MASK_SALT),
        };
        let v = fractal.fbm(x, z) * 0.5 + 0.5;
        let fade = b.fade.unwrap_or(0.0);
        w *= if fade > 0.0 {
            smoothstep((v - (b.threshold - fade / 2.0)) / fade)
        } else if v >= b.threshold {
            1.0
        } else {
            0.0
        };
    }
    if let Some(file) = &mask.image {
        let pic = env.picture(file);
        w *= picture_at(
            pic,
            ix as f32 / (sx - 1) as f32,
            iz as f32 / (sz - 1) as f32,
        );
    }
    if mask.invert { 1.0 - w } else { w }
}
