//! The vertex maths on the CPU, written for the vertex shader to match line for line.

use ludion_core::math::glam::{Vec2, Vec3};

use super::tree::TerrainPatchRaw;
use super::{PATCH_QUADS, TerrainDraw};

/// The world position of vertex `vi` of `patch`, morphed for a view from `eye` and lowered by the
/// patch's corner drops, interpolated.
pub(crate) fn vertex(draw: &TerrainDraw, patch: &TerrainPatchRaw, eye: Vec3, vi: u32) -> Vec3 {
    let size = draw.size();
    let spacing = draw.spacing();
    let origin = draw.origin();
    let [node_x, node_z, level, _] = patch.cell;
    let n = PATCH_QUADS + 1;
    let g = [vi % n, vi / n];
    let step = 1u32 << level;
    // May exceed size - 1.
    let p0 = [node_x + g[0] * step, node_z + g[1] * step];
    let q0 = [p0[0].min(size[0] - 1), p0[1].min(size[1] - 1)];
    // Odd x moves −x and odd z moves +z, only on an axis where p0 is inside the grid.
    let p1 = [
        if g[0] % 2 == 1 && p0[0] < size[0] {
            p0[0] - step
        } else {
            p0[0]
        },
        if g[1] % 2 == 1 && p0[1] < size[1] {
            p0[1] + step
        } else {
            p0[1]
        },
    ];
    let q1 = [p1[0].min(size[0] - 1), p1[1].min(size[1] - 1)];
    let half = Vec2::new(
        (size[0] - 1) as f32 * spacing / 2.0,
        (size[1] - 1) as f32 * spacing / 2.0,
    );
    let local = |q: [u32; 2]| {
        Vec2::new(
            -half.x + q[0] as f32 * spacing,
            -half.y + q[1] as f32 * spacing,
        )
    };
    let h = |q: [u32; 2]| draw.heights()[(q[1] * size[0] + q[0]) as usize];
    let away = Vec2::new(eye.x, eye.z).distance(Vec2::new(origin.x, origin.z) + local(q0));
    let k = ((away - patch.morph[0]) * patch.morph[1]).clamp(0.0, 1.0);
    // WGSL `mix`: exact at both ends.
    let xz = local(q0) * (1.0 - k) + local(q1) * k;
    let t = Vec2::new(g[0] as f32, g[1] as f32) / PATCH_QUADS as f32;
    let [d00, d10, d01, d11] = patch.drop;
    let near = d00 * (1.0 - t.x) + d10 * t.x;
    let far = d01 * (1.0 - t.x) + d11 * t.x;
    let drop = near * (1.0 - t.y) + far * t.y;
    let y = h(q0) * (1.0 - k) + h(q1) * k - drop;
    origin + Vec3::new(xz.x, y, xz.y)
}

/// The triangle list of one patch, shared by every instance. Quads split from `(i, j + 1)` to
/// `(i + 1, j)` and wind counter-clockwise seen from +y.
pub(crate) fn patch_indices() -> Vec<u16> {
    let n = PATCH_QUADS as u16 + 1;
    let mut out = Vec::with_capacity((PATCH_QUADS * PATCH_QUADS * 6) as usize);
    for j in 0..n - 1 {
        for i in 0..n - 1 {
            let a = j * n + i;
            let (b, c, d) = (a + 1, a + n, a + n + 1);
            out.extend([a, c, b, b, c, d]);
        }
    }
    out
}
