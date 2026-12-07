//! The CDLOD patch quadtree and its per-view selection.

use bytemuck::{Pod, Zeroable};
use ludion_core::math::glam::{Vec2, Vec3};

use super::{LOD_RANGE_PATCHES, MORPH_START, PATCH_QUADS, TerrainDraw};
use crate::cull::{Aabb, Frustum};

/// One selected patch, as the instance buffer holds it.
#[repr(C)]
#[derive(Pod, Zeroable, Clone, Copy, PartialEq, Debug)]
pub(crate) struct TerrainPatchRaw {
    /// Origin point x, origin point z, level, 0.
    pub(crate) cell: [u32; 4],
    /// Morph start, `1 / (range - morph start)`, 0, 0, in metres. All zero never morphs.
    pub(crate) morph: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<TerrainPatchRaw>() == 32);

struct Level {
    /// Existing nodes per side, x then z.
    nodes: [u32; 2],
    /// Min and max height per node, row-major.
    bounds: Vec<[f32; 2]>,
    range: f32,
    morph: [f32; 2],
}

/// The quadtree of one grid: per node, the height bounds; per level, the ranges.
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
            for nz in 0..nodes[1] {
                for nx in 0..nodes[0] {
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

    /// The patches to draw for a view from `eye`, in a deterministic order. `None` culls nothing.
    pub(crate) fn select(&self, eye: Vec3, frustum: Option<&Frustum>) -> Vec<TerrainPatchRaw> {
        let mut out = Vec::new();
        let top = self.levels.len() - 1;
        let [nx, nz] = self.levels[top].nodes;
        for z in 0..nz {
            for x in 0..nx {
                self.walk(top, [x, z], eye, frustum, &mut out);
            }
        }
        out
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
        let width = PATCH_QUADS << level;
        let first = node.map(|n| n * width);
        let last = [
            (first[0] + width).min(self.size[0] - 1),
            (first[1] + width).min(self.size[1] - 1),
        ];
        let min = self.world_xz(first);
        let max = self.world_xz(last);
        if let Some(frustum) = frustum {
            let [low, high] = here.bounds[(node[1] * here.nodes[0] + node[0]) as usize];
            let aabb = Aabb {
                min: Vec3::new(min.x, self.origin.y + low, min.y),
                max: Vec3::new(max.x, self.origin.y + high, max.y),
            };
            if !frustum.intersects_aabb(&aabb) {
                return;
            }
        }
        let eye_xz = Vec2::new(eye.x, eye.z);
        let split = level > 0
            && eye_xz.distance_squared(eye_xz.clamp(min, max))
                <= self.levels[level - 1].range * self.levels[level - 1].range;
        if !split {
            out.push(TerrainPatchRaw {
                cell: [first[0], first[1], level as u32, 0],
                morph: [here.morph[0], here.morph[1], 0.0, 0.0],
            });
            return;
        }
        let finer = &self.levels[level - 1];
        for dz in 0..2 {
            for dx in 0..2 {
                let child = [node[0] * 2 + dx, node[1] * 2 + dz];
                if child[0] < finer.nodes[0] && child[1] < finer.nodes[1] {
                    self.walk(level - 1, child, eye, frustum, out);
                }
            }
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
