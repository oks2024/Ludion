//! The vertex maths on the CPU, written for the vertex shader to match line for line.

use ludion_core::math::glam::{Vec2, Vec3};

use super::tree::{TerrainPatchRaw, TerrainTree};
use super::{FAR_BLEND_CELLS, PATCH_QUADS, TerrainDraw, TerrainFar};

/// The world position of vertex `vi` of `patch`, morphed for a view from `eye` and lowered by the
/// patch's corner drops, interpolated.
pub(crate) fn vertex(draw: &TerrainDraw, patch: &TerrainPatchRaw, eye: Vec3, vi: u32) -> Vec3 {
    let size = draw.size();
    let h = |q: [u32; 2]| draw.heights()[(q[1] * size[0] + q[0]) as usize];
    grid_vertex(draw, size, [0, 0], h, patch, eye, vi)
}

/// [`vertex`] over the virtual grid of `tree`, with the far ring `far`.
pub(crate) fn extended_vertex(
    draw: &TerrainDraw,
    far: &TerrainFar,
    tree: &TerrainTree,
    patch: &TerrainPatchRaw,
    eye: Vec3,
    vi: u32,
) -> Vec3 {
    let h = |q: [u32; 2]| extended_height(draw, far, tree.offset(), q);
    grid_vertex(draw, tree.size(), tree.offset(), h, patch, eye, vi)
}

/// The height, relative to the origin, of virtual point `q`: walkable point `q - offset`, or past
/// the walkable square its edge height blended into the far grid's.
pub(crate) fn extended_height(
    draw: &TerrainDraw,
    far: &TerrainFar,
    offset: [u32; 2],
    q: [u32; 2],
) -> f32 {
    let size = draw.size();
    let spacing = draw.spacing();
    let w = [0, 1].map(|axis| q[axis] as i32 - offset[axis] as i32);
    let edge = [0, 1].map(|axis| w[axis].clamp(0, size[axis] as i32 - 1));
    let h_edge = draw.heights()[(edge[1] as u32 * size[0] + edge[0] as u32) as usize];
    if w == edge {
        return h_edge;
    }
    let origin = Vec2::new(draw.origin().x, draw.origin().z);
    let half = Vec2::new(
        (size[0] - 1) as f32 * spacing / 2.0,
        (size[1] - 1) as f32 * spacing / 2.0,
    );
    let world = origin + (-half + Vec2::new(w[0] as f32, w[1] as f32) * spacing);
    let [far_x, far_z] = far.size();
    let far_half = Vec2::new(
        (far_x - 1) as f32 * far.spacing() / 2.0,
        (far_z - 1) as f32 * far.spacing() / 2.0,
    );
    let last = Vec2::new((far_x - 1) as f32, (far_z - 1) as f32);
    let c = ((world - (origin - far_half)) / far.spacing()).clamp(Vec2::ZERO, last);
    let i = c.floor().min(last - Vec2::ONE);
    let f = c - i;
    let at = |x: u32, z: u32| far.heights()[(z * far_x + x) as usize];
    let [x, z] = [i.x as u32, i.y as u32];
    let near_row = at(x, z) * (1.0 - f.x) + at(x + 1, z) * f.x;
    let far_row = at(x, z + 1) * (1.0 - f.x) + at(x + 1, z + 1) * f.x;
    let h_far = near_row * (1.0 - f.y) + far_row * f.y;
    // Chebyshev distance outside the square, from whole points.
    let out = (w[0] - edge[0]).abs().max((w[1] - edge[1]).abs());
    let s = (out as f32 * spacing / (FAR_BLEND_CELLS * far.spacing())).clamp(0.0, 1.0);
    h_edge * (1.0 - s) + h_far * s
}

/// The shared vertex maths of a grid of `size` points whose point `offset` is the walkable grid's
/// first, with heights `h`.
fn grid_vertex(
    draw: &TerrainDraw,
    size: [u32; 2],
    offset: [u32; 2],
    h: impl Fn([u32; 2]) -> f32,
    patch: &TerrainPatchRaw,
    eye: Vec3,
    vi: u32,
) -> Vec3 {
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
    // The walkable grid's half extent and indices, so a walkable point lands on the same bits with
    // and without a ring.
    let half = Vec2::new(
        (draw.size()[0] - 1) as f32 * spacing / 2.0,
        (draw.size()[1] - 1) as f32 * spacing / 2.0,
    );
    let local = |q: [u32; 2]| {
        Vec2::new(
            -half.x + (q[0] as i32 - offset[0] as i32) as f32 * spacing,
            -half.y + (q[1] as i32 - offset[1] as i32) as f32 * spacing,
        )
    };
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
