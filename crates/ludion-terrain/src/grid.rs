//! The baked height grid: the one surface collision, nav, tags and rendering read.
//!
//! Heights are row-major with rows along z and columns along x (`iz * size_x + ix`), the layout of
//! `Shape::Heightfield`, and the grid is centred on the terrain origin: point `(ix, iz)` sits at
//! local `x = -extent_x / 2 + ix * spacing`, `z = -extent_z / 2 + iz * spacing`.

use std::sync::Arc;

use ludion_core::math::sqrt;
use xxhash_rust::xxh3::xxh3_64;

const MAGIC: &[u8; 4] = b"LTHG";
const FORMAT_VERSION: u32 = 1;
const HEADER_LEN: usize = 20;

/// A regular grid of heights in metres.
#[derive(Clone, Debug, PartialEq)]
pub struct HeightGrid {
    size: [u32; 2],
    spacing: f32,
    /// Shared, so a consumer keeps the heights without a copy.
    heights: Arc<[f32]>,
}

impl HeightGrid {
    /// A grid of `heights`, `size[0] * size[1]` of them, row-major.
    pub(crate) fn new(size: [u32; 2], spacing: f32, heights: Vec<f32>) -> Self {
        debug_assert_eq!(heights.len(), size[0] as usize * size[1] as usize);
        Self {
            size,
            spacing,
            heights: heights.into(),
        }
    }

    /// Grid points per side, x then z.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Metres between neighbouring points.
    pub fn spacing(&self) -> f32 {
        self.spacing
    }

    /// The extent in metres, x then z: `(size - 1) * spacing`.
    pub fn extent(&self) -> [f32; 2] {
        [
            (self.size[0] - 1) as f32 * self.spacing,
            (self.size[1] - 1) as f32 * self.spacing,
        ]
    }

    /// Every height, row-major (`iz * size_x + ix`).
    pub fn heights(&self) -> &[f32] {
        &self.heights
    }

    /// The heights, row-major, as another handle on the grid's own storage.
    pub fn shared_heights(&self) -> Arc<[f32]> {
        Arc::clone(&self.heights)
    }

    /// The height at point `(ix, iz)`.
    pub fn height(&self, ix: u32, iz: u32) -> f32 {
        self.heights[iz as usize * self.size[0] as usize + ix as usize]
    }

    /// The local position of point `(ix, iz)`: `[x, height, z]`.
    pub fn point(&self, ix: u32, iz: u32) -> [f32; 3] {
        let [ex, ez] = self.extent();
        [
            -ex / 2.0 + ix as f32 * self.spacing,
            self.height(ix, iz),
            -ez / 2.0 + iz as f32 * self.spacing,
        ]
    }

    /// Grid coordinates of local `(x, z)`, `None` outside the extent.
    fn locate(&self, x: f32, z: f32) -> Option<(usize, usize, f32, f32)> {
        let [ex, ez] = self.extent();
        let u = (x + ex / 2.0) / self.spacing;
        let v = (z + ez / 2.0) / self.spacing;
        let (nx, nz) = ((self.size[0] - 1) as f32, (self.size[1] - 1) as f32);
        if !(0.0..=nx).contains(&u) || !(0.0..=nz).contains(&v) {
            return None;
        }
        let ix = (u.floor() as usize).min(self.size[0] as usize - 2);
        let iz = (v.floor() as usize).min(self.size[1] as usize - 2);
        Some((ix, iz, u - ix as f32, v - iz as f32))
    }

    fn cell(&self, ix: usize, iz: usize) -> [f32; 4] {
        let sx = self.size[0] as usize;
        let h = &self.heights;
        [
            h[iz * sx + ix],
            h[iz * sx + ix + 1],
            h[(iz + 1) * sx + ix],
            h[(iz + 1) * sx + ix + 1],
        ]
    }

    /// The height of the ground surface at local `(x, z)`: the triangle the collider uses (the
    /// diagonal runs from `(ix, iz + 1)` to `(ix + 1, iz)`). `None` outside the extent; the far
    /// edge is inside.
    pub fn sample(&self, x: f32, z: f32) -> Option<f32> {
        let (ix, iz, fx, fz) = self.locate(x, z)?;
        let [h00, h01, h10, h11] = self.cell(ix, iz);
        Some(if fx + fz <= 1.0 {
            h00 + fx * (h01 - h00) + fz * (h10 - h00)
        } else {
            h11 + (1.0 - fx) * (h10 - h11) + (1.0 - fz) * (h01 - h11)
        })
    }

    /// The unit normal of the collider triangle at local `(x, z)` (the one [`sample`](Self::sample)
    /// reads), `None` outside the extent.
    pub fn surface_normal(&self, x: f32, z: f32) -> Option<[f32; 3]> {
        let (ix, iz, fx, fz) = self.locate(x, z)?;
        Some(self.triangle_normal(ix, iz, fx + fz > 1.0))
    }

    /// The unit normal of the collider triangle at grid point `(ix, iz)`, from indices alone (no
    /// metres, so no rounding picks a neighbour). A point on the far x or z edge is a lower-triangle
    /// corner of the last cell; only the far corner lies in the upper triangle.
    pub fn point_normal(&self, ix: u32, iz: u32) -> [f32; 3] {
        let (sx, sz) = (self.size[0] as usize, self.size[1] as usize);
        let (ix, iz) = (ix as usize, iz as usize);
        let upper = ix == sx - 1 && iz == sz - 1;
        self.triangle_normal(ix.min(sx - 2), iz.min(sz - 2), upper)
    }

    /// The normal of cell `(ix, iz)`'s lower triangle, or its upper one (with `h11`) if `upper`.
    fn triangle_normal(&self, ix: usize, iz: usize, upper: bool) -> [f32; 3] {
        let [h00, h01, h10, h11] = self.cell(ix, iz);
        let (gx, gz) = if upper {
            (h11 - h10, h11 - h01)
        } else {
            (h01 - h00, h10 - h00)
        };
        let (gx, gz) = (gx / self.spacing, gz / self.spacing);
        let len = sqrt(gx * gx + 1.0 + gz * gz);
        [-gx / len, 1.0 / len, -gz / len]
    }

    /// The cell `(ix, iz)` that holds local `(x, z)`, `None` outside the extent.
    pub(crate) fn cell_at(&self, x: f32, z: f32) -> Option<(usize, usize)> {
        self.locate(x, z).map(|(ix, iz, _, _)| (ix, iz))
    }

    /// The bilinear height at local `(x, z)`, `None` outside the extent.
    pub fn sample_bilinear(&self, x: f32, z: f32) -> Option<f32> {
        let (ix, iz, fx, fz) = self.locate(x, z)?;
        let [h00, h01, h10, h11] = self.cell(ix, iz);
        let a = h00 + fx * (h01 - h00);
        let b = h10 + fx * (h11 - h10);
        Some(a + fz * (b - a))
    }

    /// The bilinear height with the position clamped onto the extent.
    pub(crate) fn sample_clamped(&self, x: f32, z: f32) -> f32 {
        let [ex, ez] = self.extent();
        let x = x.clamp(-ex / 2.0, ex / 2.0);
        let z = z.clamp(-ez / 2.0, ez / 2.0);
        self.sample_bilinear(x, z).unwrap_or(0.0)
    }

    /// The height gradient `(d/dx, d/dz)` at point `(ix, iz)`: central differences, one-sided at
    /// the edges.
    pub(crate) fn gradient(&self, ix: usize, iz: usize) -> (f32, f32) {
        let (sx, sz) = (self.size[0] as usize, self.size[1] as usize);
        let at = |x: usize, z: usize| self.heights[z * sx + x];
        let (x0, x1) = (ix.saturating_sub(1), (ix + 1).min(sx - 1));
        let (z0, z1) = (iz.saturating_sub(1), (iz + 1).min(sz - 1));
        (
            (at(x1, iz) - at(x0, iz)) / ((x1 - x0) as f32 * self.spacing),
            (at(ix, z1) - at(ix, z0)) / ((z1 - z0) as f32 * self.spacing),
        )
    }

    /// The unit surface normal at point `(ix, iz)`.
    pub fn normal(&self, ix: u32, iz: u32) -> [f32; 3] {
        let (gx, gz) = self.gradient(ix as usize, iz as usize);
        let len = sqrt(gx * gx + 1.0 + gz * gz);
        [-gx / len, 1.0 / len, -gz / len]
    }

    /// The lowest and highest height.
    pub fn range(&self) -> [f32; 2] {
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for &h in self.heights.iter() {
            lo = lo.min(h);
            hi = hi.max(h);
        }
        [lo, hi]
    }

    fn payload(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + self.heights.len() * 4);
        out.extend(self.size[0].to_le_bytes());
        out.extend(self.size[1].to_le_bytes());
        out.extend(self.spacing.to_bits().to_le_bytes());
        for h in self.heights.iter() {
            out.extend(h.to_bits().to_le_bytes());
        }
        out
    }

    /// A hash of the size, spacing and every height's bits.
    pub fn content_hash(&self) -> u64 {
        xxh3_64(&self.payload())
    }

    /// The grid as bytes: magic, format version, then the size, spacing and heights, little-endian.
    pub fn to_bytes(&self) -> Vec<u8> {
        let payload = self.payload();
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend(MAGIC);
        out.extend(FORMAT_VERSION.to_le_bytes());
        out.extend(payload);
        out
    }

    /// Reads [`to_bytes`](Self::to_bytes) output; `None` on a wrong magic, version or length.
    pub fn from_bytes(bytes: &[u8]) -> Option<HeightGrid> {
        if bytes.len() < HEADER_LEN || &bytes[..4] != MAGIC {
            return None;
        }
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"));
        if word(4) != FORMAT_VERSION {
            return None;
        }
        let size = [word(8), word(12)];
        let spacing = f32::from_bits(word(16));
        let count = (size[0] as usize).checked_mul(size[1] as usize)?;
        if size[0] < 2 || size[1] < 2 || bytes.len() != HEADER_LEN + count.checked_mul(4)? {
            return None;
        }
        let heights = bytes[HEADER_LEN..]
            .chunks_exact(4)
            .map(|b| f32::from_bits(u32::from_le_bytes(b.try_into().expect("4 bytes"))))
            .collect();
        Some(HeightGrid {
            size,
            spacing,
            heights,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::HeightGrid;

    fn plane(size: u32, spacing: f32, slope_x: f32, slope_z: f32) -> HeightGrid {
        let heights = (0..size * size)
            .map(|i| (i % size) as f32 * spacing * slope_x + (i / size) as f32 * spacing * slope_z)
            .collect();
        HeightGrid::new([size, size], spacing, heights)
    }

    #[test]
    fn point_normal_is_steep_on_every_point_of_a_steep_plane() {
        let cos45 = std::f32::consts::FRAC_1_SQRT_2;
        for size in [14u32, 22, 27] {
            for (sx, sz) in [(10.0, 0.0), (0.0, 10.0)] {
                let grid = plane(size, 0.1, sx, sz);
                for iz in 0..size {
                    for ix in 0..size {
                        let normal = grid.point_normal(ix, iz);
                        assert!(
                            normal[1] < cos45,
                            "size {size} point ({ix},{iz}) reads as walkable: {normal:?}"
                        );
                        let (cx, cz) = (ix.min(size - 2) as usize, iz.min(size - 2) as usize);
                        let upper = ix == size - 1 && iz == size - 1;
                        assert_eq!(normal, grid.triangle_normal(cx, cz, upper));
                    }
                }
            }
        }
    }

    #[test]
    fn point_normal_matches_surface_normal_where_locate_is_exact() {
        let size = 9u32;
        let heights = (0..size * size)
            .map(|i| ((i * 7919) % 13) as f32 * 0.5)
            .collect();
        let grid = HeightGrid::new([size, size], 1.0, heights);
        for iz in 0..size {
            for ix in 0..size {
                let [x, _, z] = grid.point(ix, iz);
                assert_eq!(
                    grid.surface_normal(x, z),
                    Some(grid.point_normal(ix, iz)),
                    "point ({ix},{iz})"
                );
            }
        }
    }
}
