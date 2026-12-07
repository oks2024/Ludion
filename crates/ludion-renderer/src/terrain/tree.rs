//! The CDLOD patch quadtree, its per-view selection and its per-shadow-map selection.

use bytemuck::{Pod, Zeroable};
use ludion_core::math::glam::{Mat4, Vec2, Vec3};
use ludion_render_graph::MAX_TEXTURE_DIMENSION_2D;

use super::{
    LOD_RANGE_PATCHES, MORPH_START, PATCH_QUADS, SHADOW_MAX_PATCHES, SHADOW_PATCHES_ACROSS,
    TerrainDraw,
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
    /// Morph start, `1 / (range - morph start)`, the drop in metres (shadow casters only), 0.
    /// A zero second entry never morphs.
    pub(crate) morph: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<TerrainPatchRaw>() == 32);

struct Level {
    /// Existing nodes per side, x then z.
    nodes: [u32; 2],
    /// Min and max height per node, row-major.
    bounds: Vec<[f32; 2]>,
    /// The farthest this level's triangles stray from the grid's heights per node, row-major.
    drop: Vec<f32>,
    range: f32,
    morph: [f32; 2],
}

/// The quadtree of one grid: per node, the height bounds and the drop; per level, the ranges.
pub(crate) struct TerrainTree {
    size: [u32; 2],
    spacing: f32,
    origin: Vec3,
    /// Finest first; the last holds one node covering the grid.
    levels: Vec<Level>,
}

impl TerrainTree {
    pub(crate) fn new(draw: &TerrainDraw) -> Self {
        let size = draw.size();
        let spacing = draw.spacing();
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
            for nz in 0..nodes[1] {
                for nx in 0..nodes[0] {
                    drop.push(match level {
                        0 => 0.0,
                        _ => node_drop(draw, [nx * width, nz * width], level),
                    });
                    bounds.push(match levels.last() {
                        None => point_bounds(draw, [nx * width, nz * width]),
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
            levels.push(Level {
                nodes,
                bounds,
                drop,
                range,
                morph,
            });
        }
        Self {
            size,
            spacing,
            origin: draw.origin(),
            levels,
        }
    }

    /// Moves the terrain; the heights, and so the bounds, are relative to the origin.
    pub(crate) fn set_origin(&mut self, origin: Vec3) {
        self.origin = origin;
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

    /// The existing nodes of `level` per side, x then z.
    #[cfg(test)]
    pub(crate) fn nodes(&self, level: u32) -> [u32; 2] {
        self.levels[level as usize].nodes
    }

    /// Appends the patches to draw for a view from `eye`, in a deterministic order. `None` culls
    /// nothing.
    pub(crate) fn select_into(
        &self,
        eye: Vec3,
        frustum: Option<&Frustum>,
        out: &mut Vec<TerrainPatchRaw>,
    ) {
        let top = self.levels.len() - 1;
        let [nx, nz] = self.levels[top].nodes;
        for z in 0..nz {
            for x in 0..nx {
                self.walk(top, [x, z], eye, frustum, out);
            }
        }
    }

    /// Appends the patches that cast into the orthographic map `light_space`: all of one level,
    /// unmorphed, each carrying the largest drop among them.
    pub(crate) fn select_shadow_into(&self, light_space: Mat4, out: &mut Vec<TerrainPatchRaw>) {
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
                    self.walk_shadow(top, [x, z], level, &frustum, out);
                }
            }
            if out.len() - start <= SHADOW_MAX_PATCHES || level == top {
                break;
            }
            out.truncate(start);
            level += 1;
        }
        let here = &self.levels[level];
        let width = PATCH_QUADS << level;
        let drop = out[start..]
            .iter()
            .map(|patch| {
                let [x, z, ..] = patch.cell;
                here.drop[(z / width * here.nodes[0] + x / width) as usize]
            })
            .fold(0.0, f32::max);
        for patch in &mut out[start..] {
            patch.morph = [0.0, 0.0, drop, 0.0];
        }
    }

    fn walk_shadow(
        &self,
        level: usize,
        node: [u32; 2],
        target: usize,
        frustum: &Frustum,
        out: &mut Vec<TerrainPatchRaw>,
    ) {
        if !frustum.intersects_aabb(&self.node_box(level, node)) {
            return;
        }
        if level == target {
            let width = PATCH_QUADS << level;
            out.push(TerrainPatchRaw {
                cell: [node[0] * width, node[1] * width, level as u32, 0],
                morph: [0.0; 4],
            });
            return;
        }
        for child in self.children(level, node) {
            self.walk_shadow(level - 1, child, target, frustum, out);
        }
    }

    /// The world box of one node's heights.
    fn node_box(&self, level: usize, node: [u32; 2]) -> Aabb {
        let here = &self.levels[level];
        let width = PATCH_QUADS << level;
        let first = node.map(|n| n * width);
        let last = [
            (first[0] + width).min(self.size[0] - 1),
            (first[1] + width).min(self.size[1] - 1),
        ];
        let (min, max) = (self.world_xz(first), self.world_xz(last));
        let [low, high] = here.bounds[(node[1] * here.nodes[0] + node[0]) as usize];
        Aabb {
            min: Vec3::new(min.x, self.origin.y + low, min.y),
            max: Vec3::new(max.x, self.origin.y + high, max.y),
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
        eye: Vec3,
        frustum: Option<&Frustum>,
        out: &mut Vec<TerrainPatchRaw>,
    ) {
        let here = &self.levels[level];
        let aabb = self.node_box(level, node);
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
            out.push(TerrainPatchRaw {
                cell: [node[0] * width, node[1] * width, level as u32, 0],
                morph: [here.morph[0], here.morph[1], 0.0, 0.0],
            });
            return;
        }
        for child in self.children(level, node) {
            self.walk(level - 1, child, eye, frustum, out);
        }
    }

    fn world_xz(&self, point: [u32; 2]) -> Vec2 {
        let extent = self.size.map(|side| (side - 1) as f32 * self.spacing);
        Vec2::new(
            self.origin.x + (-extent[0] / 2.0 + point[0] as f32 * self.spacing),
            self.origin.z + (-extent[1] / 2.0 + point[1] as f32 * self.spacing),
        )
    }
}

/// The largest `|coarse - fine|` over the points of the level-`level` node at `first`, where coarse
/// is the height of that level's triangle (its vertices clamped to the grid) above the point.
fn node_drop(draw: &TerrainDraw, first: [u32; 2], level: u32) -> f32 {
    let [sx, sz] = draw.size();
    let width = PATCH_QUADS << level;
    let stride = 1u32 << level;
    let h = |x: u32, z: u32| draw.heights()[(z * sx + x) as usize];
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
    let mut drop = 0.0f32;
    for z in first[1]..=(first[1] + width).min(sz - 1) {
        let (za, zb, fz) = cell(z, first[1], sz);
        for x in first[0]..=(first[0] + width).min(sx - 1) {
            let (xa, xb, fx) = cell(x, first[0], sx);
            // The cell splits from (xa, zb) to (xb, za).
            let coarse = if fx + fz <= 1.0 {
                let ha = h(xa, za);
                ha + fx * (h(xb, za) - ha) + fz * (h(xa, zb) - ha)
            } else {
                let hd = h(xb, zb);
                hd + (1.0 - fx) * (h(xa, zb) - hd) + (1.0 - fz) * (h(xb, za) - hd)
            };
            drop = drop.max((coarse - h(x, z)).abs());
        }
    }
    drop
}

/// Min and max over the points of the finest node at `first`, clamped to the grid.
fn point_bounds(draw: &TerrainDraw, first: [u32; 2]) -> [f32; 2] {
    let [sx, sz] = draw.size();
    let mut bounds = [f32::INFINITY, f32::NEG_INFINITY];
    for z in first[1]..=(first[1] + PATCH_QUADS).min(sz - 1) {
        for x in first[0]..=(first[0] + PATCH_QUADS).min(sx - 1) {
            let h = draw.heights()[(z * sx + x) as usize];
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
