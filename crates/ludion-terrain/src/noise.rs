//! World-space noise: gradient noise on an integer lattice, fractal sums of it.
//!
//! Integer hashing and scalar `f32` only, so a point's value is identical on every platform and at
//! any thread count.

use ludion_texgen::hash::{fold32, hash2, mix};

const DIAG: f32 = 0.707_106_77;
const GRADIENTS: [(f32, f32); 8] = [
    (1.0, 0.0),
    (-1.0, 0.0),
    (0.0, 1.0),
    (0.0, -1.0),
    (DIAG, DIAG),
    (-DIAG, DIAG),
    (DIAG, -DIAG),
    (-DIAG, -DIAG),
];
/// Unit gradients keep 2D gradient noise within `±√2/2`; this restores `±1`.
const NORMALISE: f32 = std::f32::consts::SQRT_2;

/// The step or band seed: the document seed mixed with the step's own, or its index.
pub(crate) fn step_seed(doc_seed: Option<u64>, own: Option<u64>, index: usize) -> u64 {
    mix(doc_seed.unwrap_or(0), own.unwrap_or(index as u64))
}

fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn corner(ix: i32, iz: i32, dx: f32, dz: f32, seed: u32) -> f32 {
    let (gx, gz) = GRADIENTS[(hash2(ix as u32, iz as u32, seed) & 7) as usize];
    gx * dx + gz * dz
}

/// Gradient noise at lattice-space `(x, z)`, in about `[-1, 1]`.
pub(crate) fn gradient(x: f32, z: f32, seed: u32) -> f32 {
    let (fx0, fz0) = (x.floor(), z.floor());
    let (ix, iz) = (fx0 as i32, fz0 as i32);
    let (dx, dz) = (x - fx0, z - fz0);
    // The cast saturates for a tiny `scale`; wrapping keeps that from panicking.
    let (jx, jz) = (ix.wrapping_add(1), iz.wrapping_add(1));
    let n00 = corner(ix, iz, dx, dz, seed);
    let n10 = corner(jx, iz, dx - 1.0, dz, seed);
    let n01 = corner(ix, jz, dx, dz - 1.0, seed);
    let n11 = corner(jx, jz, dx - 1.0, dz - 1.0, seed);
    let (u, v) = (fade(dx), fade(dz));
    let a = n00 + u * (n10 - n00);
    let b = n01 + u * (n11 - n01);
    (a + v * (b - a)) * NORMALISE
}

/// The octave settings of a fractal sum.
#[derive(Clone, Copy)]
pub(crate) struct Fractal {
    pub scale: f32,
    pub octaves: u32,
    pub lacunarity: f32,
    pub gain: f32,
    pub seed: u64,
}

impl Fractal {
    fn sum(&self, x: f32, z: f32, shape: impl Fn(f32) -> f32) -> f32 {
        let (mut freq, mut amp, mut total, mut norm) = (1.0f32, 1.0f32, 0.0f32, 0.0f32);
        for octave in 0..self.octaves {
            let seed = fold32(mix(self.seed, u64::from(octave)));
            let n = gradient(x * freq / self.scale, z * freq / self.scale, seed);
            total += amp * shape(n);
            norm += amp;
            freq *= self.lacunarity;
            amp *= self.gain;
        }
        total / norm
    }

    /// Fractal Brownian motion at local metres `(x, z)`, in about `[-1, 1]`.
    pub fn fbm(&self, x: f32, z: f32) -> f32 {
        self.sum(x, z, |n| n)
    }

    /// Ridged fractal noise, in `[0, 1]`.
    pub fn ridged(&self, x: f32, z: f32) -> f32 {
        self.sum(x, z, |n| {
            let r = 1.0 - n.abs();
            r * r
        })
    }
}
