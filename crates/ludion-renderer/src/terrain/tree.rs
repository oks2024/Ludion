//! The CDLOD patch quadtree, its per-view selection and its per-shadow-map selection.

use bytemuck::{Pod, Zeroable};
use ludion_core::math::glam::{Mat4, Vec2, Vec3};
use ludion_render_graph::MAX_TEXTURE_DIMENSION_2D;

use super::mirror::extended_height;
use super::{
    LOD_RANGE_PATCHES, MORPH_START, PATCH_QUADS, SHADOW_MAX_PATCHES, SHADOW_PATCHES_ACROSS,
    TerrainDraw, TerrainFar, far_padding,
};
use crate::cull::{Aabb, Frustum};

/// The levels of the tree of the largest grid a texture holds.
pub(crate) const MAX_LEVELS: usize = 10;
const _: () = assert!(PATCH_QUADS << (MAX_LEVELS - 1) >= MAX_TEXTURE_DIMENSION_2D - 1);

/// One selected patch, as the instance buffer holds it.
#[repr(C)]
#[derive(Pod, Zeroable, Clone, Copy, PartialEq, Debug)]
pub(crate) struct TerrainPatchRaw {
    /// Origin point x, origin point z, level, 0.
    pub(crate) cell: [u32; 4],
    /// Morph start, `1 / (range - morph start)`, 0, 0. A zero second entry never morphs.
    pub(crate) morph: [f32; 4],
    /// The drop in metres at the corners `(x, z)`, `(x + 1, z)`, `(x, z + 1)` and `(x + 1, z + 1)`
    /// of the node; zero but for shadow casters.
    pub(crate) drop: [f32; 4],
    /// For a camera patch, the node's own corner rises at its level, in `drop`'s order: how far the
    /// fine ground may stand above the drawn chord, `max(fine - coarse, 0)`. Zero for shadow
    /// casters and for level 0.
    pub(crate) rise: [f32; 4],
    /// For a camera patch, the next coarser level's corner field at this node's four corners, in
    /// `drop`'s order: what `rise` becomes as the vertices morph into that level. At the top level
    /// it is `rise`. Zero for shadow casters.
    pub(crate) rise_coarse: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<TerrainPatchRaw>() == 80);

struct Level {
    /// Existing nodes per side, x then z.
    nodes: [u32; 2],
    /// Min and max height per node, row-major.
    bounds: Vec<[f32; 2]>,
    /// The farthest this level's triangles stray from the grid's heights per node, row-major.
    #[cfg(test)]
    drop: Vec<f32>,
    /// Per node corner, `nodes + 1` per side, row-major: the largest `drop` of the nodes touching
    /// it.
    corners: Vec<f32>,
    /// Per node, row-major: the largest `fine - coarse` over its points and its children's rises,
    /// monotone up the levels, so morphing never lowers it.
    rise: Vec<f32>,
    /// `corners` for the rise: the largest `rise` of the nodes touching each corner.
    rise_corners: Vec<f32>,
    range: f32,
    morph: [f32; 2],
}

/// The quadtree of one grid: per node, the height bounds; per node corner, the drop; per level, the
/// ranges. It holds nothing about where the grid sits, so a moved terrain keeps its tree.
pub(crate) struct TerrainTree {
    size: [u32; 2],
    spacing: f32,
    /// Points of padding before the walkable grid, x then z; zero without a far ring.
    offset: [u32; 2],
    /// Finest first; the last holds one node covering the grid.
    levels: Vec<Level>,
}

impl TerrainTree {
    pub(crate) fn new(draw: &TerrainDraw) -> Self {
        Self::build(
            draw.size(),
            draw.spacing(),
            [0, 0],
            |first| {
                point_bounds(
                    draw,
                    first,
                    [first[0] + PATCH_QUADS, first[1] + PATCH_QUADS],
                )
            },
            |first, level| {
                let h = |x: u32, z: u32| draw.heights()[(z * draw.size()[0] + x) as usize];
                node_drop(draw.size(), ([0, 0], draw.size()), first, level, h)
            },
        )
    }

    /// The tree over the virtual grid of `draw` and its ring `far`. It casts no shadows, so its
    /// caster drops are 0 and only the rise is measured, over the walkable points: the ring
    /// receives no shadow of its own.
    pub(crate) fn extended(draw: &TerrainDraw, far: &TerrainFar) -> Self {
        // `with_far` caps the virtual side, so the padding fits.
        let offset = far_padding(draw, far).map(|r| r as u32);
        let size = [0, 1].map(|axis| draw.size()[axis] + 2 * offset[axis]);
        Self::build(
            size,
            draw.spacing(),
            offset,
            |first| ring_bounds(draw, far, offset, size, first),
            |first, level| {
                let [wx, wz] = draw.size();
                // Inside the walkable square the virtual height is the grid's own.
                let h = |x: u32, z: u32| match (x.checked_sub(offset[0]), z.checked_sub(offset[1]))
                {
                    (Some(gx), Some(gz)) if gx < wx && gz < wz => {
                        draw.heights()[(gz * wx + gx) as usize]
                    }
                    _ => extended_height(draw, far, offset, [x, z]),
                };
                (
                    0.0,
                    node_drop(size, (offset, draw.size()), first, level, h).1,
                )
            },
        )
    }

    /// The tree of a `size` grid, from the bounds of each finest node and the drop of each coarser
    /// one, both given by the node's first point.
    fn build(
        size: [u32; 2],
        spacing: f32,
        offset: [u32; 2],
        finest_bounds: impl Fn([u32; 2]) -> [f32; 2],
        coarse_drop: impl Fn([u32; 2], u32) -> (f32, f32),
    ) -> Self {
        let cells = size.map(|side| side - 1);
        let mut top = 0;
        while PATCH_QUADS << top < cells[0].max(cells[1]) {
            top += 1;
        }
        let mut levels: Vec<Level> = Vec::with_capacity(top as usize + 1);
        let mut previous_range = 0.0;
        for level in 0..=top {
            let width = PATCH_QUADS << level;
            let nodes = cells.map(|c| c.div_ceil(width));
            let mut bounds = Vec::with_capacity((nodes[0] * nodes[1]) as usize);
            let mut drop = Vec::with_capacity((nodes[0] * nodes[1]) as usize);
            let mut rise = Vec::with_capacity((nodes[0] * nodes[1]) as usize);
            for nz in 0..nodes[1] {
                for nx in 0..nodes[0] {
                    let (d, r) = match level {
                        0 => (0.0, 0.0),
                        _ => coarse_drop([nx * width, nz * width], level),
                    };
                    drop.push(d);
                    // Monotone up the levels, so morphing never lowers the rise.
                    let r = levels.last().map_or(r, |finer: &Level| {
                        let mut r = r;
                        for [cx, cz] in [[0, 0], [1, 0], [0, 1], [1, 1]] {
                            let (x, z) = (2 * nx + cx, 2 * nz + cz);
                            if x < finer.nodes[0] && z < finer.nodes[1] {
                                r = r.max(finer.rise[(z * finer.nodes[0] + x) as usize]);
                            }
                        }
                        r
                    });
                    rise.push(r);
                    bounds.push(match levels.last() {
                        None => finest_bounds([nx * width, nz * width]),
                        Some(finer) => child_bounds(finer, [nx, nz]),
                    });
                }
            }
            let range = LOD_RANGE_PATCHES * PATCH_QUADS as f32 * spacing * (1u32 << level) as f32;
            let morph = if level == top {
                [0.0, 0.0]
            } else {
                let start = previous_range + MORPH_START * (range - previous_range);
                [start, 1.0 / (range - start)]
            };
            previous_range = range;
            let corners = corner_drops(nodes, &drop);
            let rise_corners = corner_drops(nodes, &rise);
            levels.push(Level {
                nodes,
                bounds,
                #[cfg(test)]
                drop,
                corners,
                rise,
                rise_corners,
                range,
                morph,
            });
        }
        Self {
            size,
            spacing,
            offset,
            levels,
        }
    }

    /// Grid points per side, x then z: the virtual grid's with a far ring.
    pub(crate) fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Where the walkable grid starts in this tree's points.
    pub(crate) fn offset(&self) -> [u32; 2] {
        self.offset
    }

    /// How many levels the tree has, the coarsest included.
    pub(crate) fn level_count(&self) -> u32 {
        self.levels.len() as u32
    }

    /// The distance under which a node of `level + 1` splits into `level`.
    #[cfg(test)]
    pub(crate) fn range(&self, level: u32) -> f32 {
        self.levels[level as usize].range
    }

    /// The distance at which `level` starts to morph; 0 for the coarsest level, which never does.
    #[cfg(test)]
    pub(crate) fn morph_start(&self, level: u32) -> f32 {
        self.levels[level as usize].morph[0]
    }

    /// The drop of one node.
    #[cfg(test)]
    pub(crate) fn drop_of(&self, level: u32, node: [u32; 2]) -> f32 {
        let here = &self.levels[level as usize];
        here.drop[(node[1] * here.nodes[0] + node[0]) as usize]
    }

    /// The height bounds of one node.
    #[cfg(test)]
    pub(crate) fn bounds_of(&self, level: u32, node: [u32; 2]) -> [f32; 2] {
        let here = &self.levels[level as usize];
        here.bounds[(node[1] * here.nodes[0] + node[0]) as usize]
    }

    /// The existing nodes of `level` per side, x then z.
    #[cfg(test)]
    pub(crate) fn nodes(&self, level: u32) -> [u32; 2] {
        self.levels[level as usize].nodes
    }

    /// The drops at one node's four corners, in [`TerrainPatchRaw::drop`]'s order.
    pub(crate) fn drop_corners(&self, level: u32, node: [u32; 2]) -> [f32; 4] {
        let here = &self.levels[level as usize];
        let across = here.nodes[0] + 1;
        let first = (node[1] * across + node[0]) as usize;
        let next = first + across as usize;
        [
            here.corners[first],
            here.corners[first + 1],
            here.corners[next],
            here.corners[next + 1],
        ]
    }

    /// The rises at one node's four corners, in [`TerrainPatchRaw::rise`]'s order.
    pub(crate) fn rise_corners(&self, level: u32, node: [u32; 2]) -> [f32; 4] {
        let here = &self.levels[level as usize];
        let across = here.nodes[0] + 1;
        let first = (node[1] * across + node[0]) as usize;
        let next = first + across as usize;
        [
            here.rise_corners[first],
            here.rise_corners[first + 1],
            here.rise_corners[next],
            here.rise_corners[next + 1],
        ]
    }

    /// A camera node's own corner rises and the next coarser level's corner field at its corners.
    /// The parent's corners are the node's quadrant of them: its corners, edge midpoints and centre.
    fn rise_of(&self, level: usize, node: [u32; 2]) -> ([f32; 4], [f32; 4]) {
        let own = self.rise_corners(level as u32, node);
        if level + 1 == self.levels.len() {
            return (own, own);
        }
        let parent = self.rise_corners(level as u32 + 1, [node[0] / 2, node[1] / 2]);
        let (qx, qz) = ((node[0] % 2) as f32, (node[1] % 2) as f32);
        let at = |i: f32, j: f32| {
            let (u, v) = ((qx + i) / 2.0, (qz + j) / 2.0);
            let near = parent[0] * (1.0 - u) + parent[1] * u;
            let far = parent[2] * (1.0 - u) + parent[3] * u;
            near * (1.0 - v) + far * v
        };
        (
            own,
            [at(0.0, 0.0), at(1.0, 0.0), at(0.0, 1.0), at(1.0, 1.0)],
        )
    }

    /// Appends the patches to draw of the terrain at `origin` for a view from `eye`, in a
    /// deterministic order. `None` culls nothing.
    pub(crate) fn select_into(
        &self,
        origin: Vec3,
        eye: Vec3,
        frustum: Option<&Frustum>,
        out: &mut Vec<TerrainPatchRaw>,
    ) {
        let top = self.levels.len() - 1;
        let [nx, nz] = self.levels[top].nodes;
        for z in 0..nz {
            for x in 0..nx {
                self.walk(top, [x, z], origin, eye, frustum, out);
            }
        }
    }

    /// Appends the patches of the terrain at `origin` that cast into the orthographic map
    /// `light_space`: all of one level, unmorphed, each carrying its corners' drops.
    pub(crate) fn select_shadow_into(
        &self,
        origin: Vec3,
        light_space: Mat4,
        out: &mut Vec<TerrainPatchRaw>,
    ) {
        let frustum = Frustum::from_view_proj(light_space);
        let box_width = (0..2)
            .map(|row| 2.0 / light_space.row(row).truncate().length())
            .fold(0.0, f32::max);
        let top = self.levels.len() - 1;
        let patch_width = |level: usize| PATCH_QUADS as f32 * self.spacing * (1u32 << level) as f32;
        let mut level = 0;
        while level < top && box_width / patch_width(level) > SHADOW_PATCHES_ACROSS {
            level += 1;
        }
        let start = out.len();
        loop {
            let [nx, nz] = self.levels[top].nodes;
            for z in 0..nz {
                for x in 0..nx {
                    self.walk_shadow(top, [x, z], level, origin, &frustum, out);
                }
            }
            if out.len() - start <= SHADOW_MAX_PATCHES || level == top {
                break;
            }
            out.truncate(start);
            level += 1;
        }
    }

    fn walk_shadow(
        &self,
        level: usize,
        node: [u32; 2],
        target: usize,
        origin: Vec3,
        frustum: &Frustum,
        out: &mut Vec<TerrainPatchRaw>,
    ) {
        if !frustum.intersects_aabb(&self.node_box(level, node, origin)) {
            return;
        }
        if level == target {
            let width = PATCH_QUADS << level;
            out.push(TerrainPatchRaw {
                cell: [node[0] * width, node[1] * width, level as u32, 0],
                morph: [0.0; 4],
                drop: self.drop_corners(level as u32, node),
                rise: [0.0; 4],
                rise_coarse: [0.0; 4],
            });
            return;
        }
        for child in self.children(level, node) {
            self.walk_shadow(level - 1, child, target, origin, frustum, out);
        }
    }

    /// The world box of one node's heights.
    fn node_box(&self, level: usize, node: [u32; 2], origin: Vec3) -> Aabb {
        let here = &self.levels[level];
        let width = PATCH_QUADS << level;
        let first = node.map(|n| n * width);
        let last = [
            (first[0] + width).min(self.size[0] - 1),
            (first[1] + width).min(self.size[1] - 1),
        ];
        let (min, max) = (self.world_xz(first, origin), self.world_xz(last, origin));
        let [low, high] = here.bounds[(node[1] * here.nodes[0] + node[0]) as usize];
        Aabb {
            min: Vec3::new(min.x, origin.y + low, min.y),
            max: Vec3::new(max.x, origin.y + high, max.y),
        }
    }

    /// The existing children of a node above level 0.
    fn children(&self, level: usize, node: [u32; 2]) -> impl Iterator<Item = [u32; 2]> {
        let [nx, nz] = self.levels[level - 1].nodes;
        [[0, 0], [1, 0], [0, 1], [1, 1]]
            .into_iter()
            .map(move |[dx, dz]| [node[0] * 2 + dx, node[1] * 2 + dz])
            .filter(move |child| child[0] < nx && child[1] < nz)
    }

    fn walk(
        &self,
        level: usize,
        node: [u32; 2],
        origin: Vec3,
        eye: Vec3,
        frustum: Option<&Frustum>,
        out: &mut Vec<TerrainPatchRaw>,
    ) {
        let here = &self.levels[level];
        let aabb = self.node_box(level, node, origin);
        if let Some(frustum) = frustum
            && !frustum.intersects_aabb(&aabb)
        {
            return;
        }
        let min = Vec2::new(aabb.min.x, aabb.min.z);
        let max = Vec2::new(aabb.max.x, aabb.max.z);
        let eye_xz = Vec2::new(eye.x, eye.z);
        let split = level > 0
            && eye_xz.distance_squared(eye_xz.clamp(min, max))
                <= self.levels[level - 1].range * self.levels[level - 1].range;
        if !split {
            let width = PATCH_QUADS << level;
            let (rise, rise_coarse) = self.rise_of(level, node);
            out.push(TerrainPatchRaw {
                cell: [node[0] * width, node[1] * width, level as u32, 0],
                morph: [here.morph[0], here.morph[1], 0.0, 0.0],
                drop: [0.0; 4],
                rise,
                rise_coarse,
            });
            return;
        }
        for child in self.children(level, node) {
            self.walk(level - 1, child, origin, eye, frustum, out);
        }
    }

    fn world_xz(&self, point: [u32; 2], origin: Vec3) -> Vec2 {
        let extent = self.size.map(|side| (side - 1) as f32 * self.spacing);
        Vec2::new(
            origin.x + (-extent[0] / 2.0 + point[0] as f32 * self.spacing),
            origin.z + (-extent[1] / 2.0 + point[1] as f32 * self.spacing),
        )
    }
}

/// For each corner of a `nodes` grid, the largest `drop` of the up to four nodes touching it.
fn corner_drops(nodes: [u32; 2], drop: &[f32]) -> Vec<f32> {
    let [nx, nz] = nodes;
    let mut corners = vec![0.0f32; ((nx + 1) * (nz + 1)) as usize];
    for z in 0..nz {
        for x in 0..nx {
            let here = drop[(z * nx + x) as usize];
            for [dx, dz] in [[0, 0], [1, 0], [0, 1], [1, 1]] {
                let corner = &mut corners[((z + dz) * (nx + 1) + x + dx) as usize];
                *corner = corner.max(here);
            }
        }
    }
    corners
}

/// The `(drop, rise)` of the level-`level` node at `first` over the points that lie in the
/// `walkable` square (its first point and size): the largest `|coarse - fine|` and the largest
/// `fine - coarse`, at least 0. Coarse is the height of that level's triangle (its vertices clamped
/// to the `size` grid) above the point and `h` gives the fine heights.
fn node_drop(
    size: [u32; 2],
    (start, walkable): ([u32; 2], [u32; 2]),
    first: [u32; 2],
    level: u32,
    h: impl Fn(u32, u32) -> f32,
) -> (f32, f32) {
    let [sx, sz] = size;
    let width = PATCH_QUADS << level;
    let stride = 1u32 << level;
    // The cell holding `p` and where in it `p` sits.
    let cell = |p: u32, origin: u32, side: u32| {
        let a = origin + (p - origin) / stride * stride;
        let b = (a + stride).min(side - 1);
        let f = if b == a {
            0.0
        } else {
            (p - a) as f32 / (b - a) as f32
        };
        (a, b, f)
    };
    let span = |axis: usize| {
        let lo = first[axis].max(start[axis]);
        let hi = (first[axis] + width)
            .min(size[axis] - 1)
            .min(start[axis] + walkable[axis] - 1);
        lo..=hi
    };
    let (mut drop, mut rise) = (0.0f32, 0.0f32);
    for z in span(1) {
        let (za, zb, fz) = cell(z, first[1], sz);
        for x in span(0) {
            let (xa, xb, fx) = cell(x, first[0], sx);
            // The cell splits from (xa, zb) to (xb, za).
            let coarse = if fx + fz <= 1.0 {
                let ha = h(xa, za);
                ha + fx * (h(xb, za) - ha) + fz * (h(xa, zb) - ha)
            } else {
                let hd = h(xb, zb);
                hd + (1.0 - fx) * (h(xa, zb) - hd) + (1.0 - fz) * (h(xb, za) - hd)
            };
            let fine = h(x, z);
            drop = drop.max((coarse - fine).abs());
            rise = rise.max(fine - coarse);
        }
    }
    (drop, rise)
}

/// Min and max over the points from `first` to `last` inclusive, clamped to the grid.
fn point_bounds(draw: &TerrainDraw, first: [u32; 2], last: [u32; 2]) -> [f32; 2] {
    let [sx, sz] = draw.size();
    let mut bounds = [f32::INFINITY, f32::NEG_INFINITY];
    for z in first[1]..=last[1].min(sz - 1) {
        for x in first[0]..=last[0].min(sx - 1) {
            let h = draw.heights()[(z * sx + x) as usize];
            bounds = [bounds[0].min(h), bounds[1].max(h)];
        }
    }
    bounds
}

/// The height bounds of the finest virtual node at `first` (module doc of `terrain`, "Far ring").
fn ring_bounds(
    draw: &TerrainDraw,
    far: &TerrainFar,
    offset: [u32; 2],
    size: [u32; 2],
    first: [u32; 2],
) -> [f32; 2] {
    let last = [0, 1].map(|axis| (first[axis] + PATCH_QUADS).min(size[axis] - 1));
    // The node's span on the walkable grid, clamped onto it.
    let clamped = |point: [u32; 2]| {
        [0, 1].map(|axis| {
            point[axis]
                .saturating_sub(offset[axis])
                .min(draw.size()[axis] - 1)
        })
    };
    let mut bounds = point_bounds(draw, clamped(first), clamped(last));
    let inside = (0..2)
        .all(|axis| first[axis] >= offset[axis] && last[axis] < offset[axis] + draw.size()[axis]);
    if inside {
        return bounds;
    }
    // The far points of the cells under the node.
    let far_point = |point: u32, axis: usize| {
        let half = (draw.size()[axis] - 1) as f32 * draw.spacing() / 2.0;
        let far_half = (far.size()[axis] - 1) as f32 * far.spacing() / 2.0;
        let local = -half + (point as i32 - offset[axis] as i32) as f32 * draw.spacing();
        ((local + far_half) / far.spacing()).clamp(0.0, (far.size()[axis] - 1) as f32)
    };
    // Floor and ceil widen the span to whole far cells around the node, so the bounds are conservative.
    let low = [0, 1].map(|axis| far_point(first[axis], axis).floor() as u32);
    let high = [0, 1].map(|axis| far_point(last[axis], axis).ceil() as u32);
    for z in low[1]..=high[1] {
        for x in low[0]..=high[0] {
            let h = far.heights()[(z * far.size()[0] + x) as usize];
            bounds = [bounds[0].min(h), bounds[1].max(h)];
        }
    }
    bounds
}

/// The union of the bounds of `node`'s existing children.
fn child_bounds(finer: &Level, node: [u32; 2]) -> [f32; 2] {
    let mut bounds = [f32::INFINITY, f32::NEG_INFINITY];
    for z in node[1] * 2..(node[1] * 2 + 2).min(finer.nodes[1]) {
        for x in node[0] * 2..(node[0] * 2 + 2).min(finer.nodes[0]) {
            let [low, high] = finer.bounds[(z * finer.nodes[0] + x) as usize];
            bounds = [bounds[0].min(low), bounds[1].max(high)];
        }
    }
    bounds
}
