use std::collections::BTreeMap;
use std::sync::Arc;

use ludion_core::math::glam::{Mat4, Vec3};
use ludion_render_graph::MAX_TEXTURE_DIMENSION_2D;
use ludion_terrain::HeightGrid;

use super::gpu::{PATCH_ATTRIBUTES, TerrainGpu, signed_unit_f16};
use super::mirror::{
    extended_height, extended_normal, extended_vertex, extended_vertex_rise, patch_indices, vertex,
    vertex_rise,
};
use super::tree::{TerrainPatchRaw, TerrainTree};
use super::{
    FAR_BLEND_CELLS, PATCH_QUADS, SHADOW_MAX_PATCHES, TerrainDraw, TerrainDrawError, TerrainFar,
    TerrainLayer, TerrainLayerMaps, TerrainProjection, TreeCache,
};
use crate::cull::Frustum;
use crate::gi_bake::f16_to_f32;
use crate::scene::{CookedMap, MapImage, TextureImage};

const SIZES: [[u32; 2]; 5] = [[2, 2], [17, 17], [77, 53], [130, 7], [1025, 1025]];
const SPACINGS: [f32; 2] = [1.0, 0.75];
const CLIFF: f32 = 40.0;
const N: u32 = PATCH_QUADS + 1;

/// The cliff runs along z, between columns `cliff_column - 1` and `cliff_column`.
fn cliff_column(size: [u32; 2]) -> u32 {
    size[0] * 2 / 3
}

/// A smooth wave, hash noise and one cliff.
fn height(size: [u32; 2], ix: u32, iz: u32) -> f32 {
    let wave = 3.0 * (ix as f32 * 0.07).sin() * (iz as f32 * 0.05).cos();
    let hash =
        (ix.wrapping_mul(0x9E37_79B1) ^ iz.wrapping_mul(0x85EB_CA77)).wrapping_mul(0x2545_F491);
    let noise = 0.4 * ((hash >> 16) as f32 / 65536.0 - 0.5);
    let cliff = if ix >= cliff_column(size) { CLIFF } else { 0.0 };
    wave + noise + cliff
}

/// The grid as [`HeightGrid`], built through its file format.
fn grid(size: [u32; 2], spacing: f32) -> HeightGrid {
    let mut bytes = b"LTHG".to_vec();
    for word in [1, size[0], size[1], spacing.to_bits()] {
        bytes.extend(word.to_le_bytes());
    }
    for iz in 0..size[1] {
        for ix in 0..size[0] {
            bytes.extend(height(size, ix, iz).to_le_bytes());
        }
    }
    HeightGrid::from_bytes(&bytes).expect("a well-formed grid")
}

fn draw_of(grid: &HeightGrid, origin: Vec3) -> TerrainDraw {
    let [sx, sz] = grid.size();
    let normals: Vec<[f32; 3]> = (0..sz)
        .flat_map(|iz| (0..sx).map(move |ix| grid.normal(ix, iz)))
        .collect();
    TerrainDraw::new(
        grid.size(),
        grid.spacing(),
        origin,
        grid.heights().into(),
        normals.into(),
        [0.5; 3],
        0.8,
        grid.content_hash(),
    )
    .expect("a valid terrain")
}

/// On the ground, 300 m up, off the grid and at a corner.
fn eyes(draw: &TerrainDraw) -> [Vec3; 4] {
    let [sx, sz] = draw.size();
    let half = Vec3::new(
        (sx - 1) as f32 * draw.spacing() / 2.0,
        0.0,
        (sz - 1) as f32 * draw.spacing() / 2.0,
    );
    [
        Vec3::new(half.x * 0.13, 2.0, -half.z * 0.21),
        Vec3::new(0.0, 300.0, 0.0),
        Vec3::new(half.x + 137.0, 5.0, half.z * 0.5 + 61.0),
        Vec3::new(-half.x, 1.0, -half.z),
    ]
}

fn select(
    tree: &TerrainTree,
    origin: Vec3,
    eye: Vec3,
    frustum: Option<&Frustum>,
) -> Vec<TerrainPatchRaw> {
    let mut out = Vec::new();
    tree.select_into(origin, eye, frustum, &mut out);
    out
}

fn every_case(mut check: impl FnMut(&TerrainDraw, Vec3, &[TerrainPatchRaw], &str)) {
    for size in SIZES {
        for spacing in SPACINGS {
            let draw = draw_of(&grid(size, spacing), Vec3::ZERO);
            let tree = TerrainTree::new(&draw);
            for eye in eyes(&draw) {
                let patches = select(&tree, Vec3::ZERO, eye, None);
                let case = format!("size {size:?} spacing {spacing} eye {eye}");
                check(&draw, eye, &patches, &case);
            }
        }
    }
}

/// A far grid reaching at least `ring` metres past `draw`, from the same height function raised by
/// 6 m so that it differs from the walkable edge.
fn far_of(draw: &TerrainDraw, ring: f32, far_spacing: f32) -> TerrainFar {
    let size = draw.size();
    let [fx, fz] = size.map(|side| {
        (((side - 1) as f32 * draw.spacing() + 2.0 * ring) / far_spacing).ceil() as u32 + 1
    });
    let scale = far_spacing / draw.spacing();
    let heights: Vec<f32> = (0..fz)
        .flat_map(|iz| {
            (0..fx).map(move |ix| {
                let index = |i: u32| (i as f32 * scale).round() as u32;
                height(size, index(ix), index(iz)) + 6.0
            })
        })
        .collect();
    let normals = vec![[0.0, 1.0, 0.0]; heights.len()];
    TerrainFar::new([fx, fz], far_spacing, heights.into(), normals.into(), 11)
        .expect("a valid ring")
}

const RING: f32 = 90.0;
const FAR_SPACING: f32 = 8.0;

/// Every case of [`every_case`] with a ring, plus an eye on the walkable edge and one in the ring.
fn every_extended_case(mut check: impl FnMut(&Surface<'_>, &str)) {
    for size in SIZES {
        for spacing in SPACINGS {
            let plain = draw_of(&grid(size, spacing), Vec3::ZERO);
            let far = far_of(&plain, RING, FAR_SPACING);
            let draw = plain.with_far(far).expect("the ring fits");
            let far = draw.far().expect("ringed");
            let tree = draw.extended_tree().expect("ringed");
            let half = size.map(|side| (side - 1) as f32 * spacing / 2.0);
            let ringed = [
                Vec3::new(half[0], 2.0, 0.0),
                Vec3::new(half[0] + RING / 2.0, 2.0, half[1] * 0.3),
            ];
            for eye in eyes(&draw).into_iter().chain(ringed) {
                let patches = select(&tree, Vec3::ZERO, eye, None);
                let surface = Surface {
                    draw: &draw,
                    ring: Some((far, &tree)),
                    eye,
                    patches: &patches,
                };
                check(
                    &surface,
                    &format!("size {size:?} spacing {spacing} eye {eye}"),
                );
            }
        }
    }
}

/// The cells a patch of a `size` grid covers: `[x0, z0, x1, z1]` in points.
fn rect(size: [u32; 2], patch: &TerrainPatchRaw) -> [u32; 4] {
    let [x, z, level, _] = patch.cell;
    let width = PATCH_QUADS << level;
    let [sx, sz] = size;
    [x, z, (x + width).min(sx - 1), (z + width).min(sz - 1)]
}

/// The surface the patches draw, evaluated on the CPU.
struct Surface<'a> {
    draw: &'a TerrainDraw,
    /// The far ring and its tree, when the patches come from it.
    ring: Option<(&'a TerrainFar, &'a TerrainTree)>,
    eye: Vec3,
    patches: &'a [TerrainPatchRaw],
}

impl Surface<'_> {
    fn size(&self) -> [u32; 2] {
        self.ring
            .map_or_else(|| self.draw.size(), |(_, tree)| tree.size())
    }

    fn vertex(&self, patch: &TerrainPatchRaw, vi: u32) -> Vec3 {
        match self.ring {
            Some((far, tree)) => extended_vertex(self.draw, far, tree, patch, self.eye, vi),
            None => vertex(self.draw, patch, self.eye, vi),
        }
    }

    fn rise(&self, patch: &TerrainPatchRaw, vi: u32) -> f32 {
        match self.ring {
            Some((far, tree)) => extended_vertex_rise(self.draw, far, tree, patch, self.eye, vi),
            None => vertex_rise(self.draw, patch, self.eye, vi),
        }
    }

    fn patch_at(&self, x: f32, z: f32) -> &TerrainPatchRaw {
        let [sx, sz] = self.size();
        let spacing = self.draw.spacing();
        let origin = self.draw.origin();
        let at = |ix: u32, side: u32| -((side - 1) as f32 * spacing) / 2.0 + ix as f32 * spacing;
        self.patches
            .iter()
            .find(|patch| {
                let [x0, z0, x1, z1] = rect(self.size(), patch);
                let (x, z) = (x - origin.x, z - origin.z);
                (at(x0, sx)..=at(x1, sx)).contains(&x) && (at(z0, sz)..=at(z1, sz)).contains(&z)
            })
            .expect("the point lies on the terrain")
    }

    /// The drawn height at world `(x, z)`, from the morphed triangle holding it.
    fn height(&self, x: f32, z: f32) -> f32 {
        let patch = self.patch_at(x, z);
        let vertices: Vec<Vec3> = (0..N * N).map(|vi| self.vertex(patch, vi)).collect();
        for triangle in patch_indices().chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|i| vertices[triangle[i] as usize].as_dvec3());
            let (e1, e2) = (b - a, c - a);
            let area = e1.x * e2.z - e1.z * e2.x;
            if area.abs() < 1e-6 {
                continue;
            }
            let (px, pz) = (f64::from(x) - a.x, f64::from(z) - a.z);
            let w1 = (px * e2.z - pz * e2.x) / area;
            let w2 = (e1.x * pz - e1.z * px) / area;
            let w0 = 1.0 - w1 - w2;
            if w0 >= -1e-6 && w1 >= -1e-6 && w2 >= -1e-6 {
                return (w0 * a.y + w1 * b.y + w2 * c.y) as f32;
            }
        }
        panic!("no triangle of patch {:?} holds ({x}, {z})", patch.cell);
    }
}

/// The positions a draw holds, naming every field of it and of what it nests, so that a new one
/// stops this compiling until it is called a position or given a reason not to be one. The engine's
/// `extract_origin_tests::classify` cannot name these private fields.
fn positions(draw: &TerrainDraw) -> Vec3 {
    let TerrainDraw {
        size: _,    // grid points per side
        spacing: _, // metres between points
        origin,     // position
        heights: _, // relative to `origin`
        normals: _,
        layers,
        weights: _, // per-point layer mix
        weights_hash: _,
        maps,
        maps_hash: _,
        content_hash: _,
        cast_shadows: _,
        far,
        tree,
    } = draw;
    let TreeCache {
        walkable: _, // bounds over `heights`, relative to `origin`
        extended: _, // the same over the far ring
    } = tree;
    for TerrainLayer {
        base_color: _,
        roughness: _,
        metallic: _,
        porosity: _,
    } in layers.iter()
    {}
    for TerrainLayerMaps {
        albedo: _,  // pixels
        surface: _, // pixels
        tiling: _,  // repeats per metre
        projection: _,
        normal_scale: _,
        occlusion_strength: _,
    } in maps.iter()
    {}
    if let Some(TerrainFar {
        size: _,
        spacing: _,
        heights: _, // relative to the draw's `origin`
        normals: _,
        weights: _,
        content_hash: _,
        weights_hash: _,
    }) = far
    {}
    *origin
}

#[test]
fn the_origin_is_a_draws_only_position() {
    let at = Vec3::new(7.0, 3.0, -5.0);
    assert_eq!(positions(&draw_of(&grid([5, 5], 1.0), at)), at);
}

#[test]
fn new_refuses_each_bad_input() {
    let make = |size: [u32; 2], spacing: f32, origin: Vec3, heights: Vec<f32>, normals: usize| {
        TerrainDraw::new(
            size,
            spacing,
            origin,
            heights.into(),
            vec![[0.0, 1.0, 0.0]; normals].into(),
            [0.5; 3],
            0.5,
            0,
        )
    };
    let flat = || vec![0.0; 4];
    assert!(make([2, 2], 1.0, Vec3::ZERO, flat(), 4).is_ok());
    for size in [[1, 2], [2, 1], [8193, 2]] {
        let points = size[0] as usize * size[1] as usize;
        assert_eq!(
            make(size, 1.0, Vec3::ZERO, vec![0.0; points], points),
            Err(TerrainDrawError::Size(size))
        );
    }
    assert!(matches!(
        make([2, 2], 1.0, Vec3::ZERO, vec![0.0; 3], 4),
        Err(TerrainDrawError::Length {
            field: "heights",
            expected: 4,
            got: 3
        })
    ));
    assert!(matches!(
        make([2, 2], 1.0, Vec3::ZERO, flat(), 5),
        Err(TerrainDrawError::Length {
            field: "normals",
            expected: 4,
            got: 5
        })
    ));
    for spacing in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert!(matches!(
            make([2, 2], spacing, Vec3::ZERO, flat(), 4),
            Err(TerrainDrawError::Spacing(_))
        ));
    }
    assert!(matches!(
        make([2, 2], 1.0, Vec3::new(0.0, f32::NAN, 0.0), flat(), 4),
        Err(TerrainDrawError::Origin(_))
    ));
    assert_eq!(
        make(
            [2, 2],
            1.0,
            Vec3::ZERO,
            vec![0.0, 0.0, f32::INFINITY, 0.0],
            4
        ),
        Err(TerrainDrawError::Height { index: 2 })
    );
    let bad_normal = TerrainDraw::new(
        [2, 2],
        1.0,
        Vec3::ZERO,
        flat().into(),
        vec![[0.0, 1.0, 0.0], [0.0, f32::NAN, 0.0], [0.0; 3], [0.0; 3]].into(),
        [0.5; 3],
        0.5,
        0,
    );
    assert_eq!(bad_normal, Err(TerrainDrawError::Normal { index: 1 }));
}

#[test]
fn terrain_layers_refuse_bad_weights() {
    let draw = rough([2, 2], |_, _| 0.0, 5);
    let layer = draw.layers()[0];
    let full = [255u8, 0, 0, 0, 0, 0, 0, 0];
    let layered = |layers: Vec<TerrainLayer>, weights: Vec<[u8; 8]>| {
        draw.clone().with_layers(layers, weights.into(), 9)
    };
    let good = layered(vec![layer; 2], vec![[200, 55, 0, 0, 0, 0, 0, 0]; 4]).expect("valid");
    assert_eq!((good.layers().len(), good.weights_hash()), (2, 9));
    assert_eq!(good.weights().map(<[_]>::len), Some(4));
    assert_eq!(
        layered(vec![layer], vec![full; 3]),
        Err(TerrainDrawError::Length {
            field: "weights",
            expected: 4,
            got: 3
        })
    );
    let mut short = vec![full; 4];
    short[2][0] = 254;
    assert_eq!(
        layered(vec![layer], short),
        Err(TerrainDrawError::Weights { index: 2 })
    );
    let mut unused = vec![full; 4];
    unused[3] = [254, 0, 1, 0, 0, 0, 0, 0];
    assert_eq!(
        layered(vec![layer; 2], unused),
        Err(TerrainDrawError::Weights { index: 3 })
    );
    for count in [0, 9] {
        assert_eq!(
            layered(vec![layer; count], vec![full; 4]),
            Err(TerrainDrawError::Layers(count))
        );
    }
    let nan = TerrainLayer {
        porosity: f32::NAN,
        ..layer
    };
    assert_eq!(
        layered(vec![layer, nan], vec![full; 4]),
        Err(TerrainDrawError::Layer { index: 1 })
    );
}

#[test]
fn terrain_layer_values_are_range_checked() {
    let new = |base_color: [f32; 3], roughness: f32| {
        TerrainDraw::new(
            [2, 2],
            1.0,
            Vec3::ZERO,
            vec![0.0; 4].into(),
            vec![[0.0, 1.0, 0.0]; 4].into(),
            base_color,
            roughness,
            0,
        )
    };
    let refused = |index| Err(TerrainDrawError::Layer { index });
    assert_eq!(new([0.5; 3], 1.5), refused(0));
    assert_eq!(new([0.5; 3], f32::NAN), refused(0));
    assert_eq!(new([0.5, -1.0, 0.5], 0.5), refused(0));
    for edge in [0.0, 1.0] {
        new([edge; 3], edge).expect("the bounds are in range");
    }

    let draw = new([0.5; 3], 0.5).expect("valid");
    let layer = draw.layers()[0];
    let layered = |second: TerrainLayer| {
        let weights = vec![[255, 0, 0, 0, 0, 0, 0, 0]; 4];
        draw.clone()
            .with_layers(vec![layer, second], weights.into(), 1)
    };
    for bad in [
        TerrainLayer {
            roughness: 1.5,
            ..layer
        },
        TerrainLayer {
            metallic: -0.1,
            ..layer
        },
        TerrainLayer {
            porosity: f32::NAN,
            ..layer
        },
        TerrainLayer {
            base_color: [-1.0, 0.0, 0.0],
            ..layer
        },
    ] {
        assert_eq!(layered(bad), refused(1), "{bad:?}");
    }
    for edge in [0.0, 1.0] {
        layered(TerrainLayer {
            base_color: [edge; 3],
            roughness: edge,
            metallic: edge,
            porosity: edge,
        })
        .expect("the bounds are in range");
    }
}

fn check_covers_once([sx, sz]: [u32; 2], patches: &[TerrainPatchRaw], case: &str) {
    let mut count = vec![0u8; ((sx - 1) * (sz - 1)) as usize];
    for patch in patches {
        let [x0, z0, x1, z1] = rect([sx, sz], patch);
        for z in z0..z1 {
            for x in x0..x1 {
                count[(z * (sx - 1) + x) as usize] += 1;
            }
        }
    }
    assert!(count.iter().all(|&c| c == 1), "{case}");
}

#[test]
fn selection_covers_every_cell_exactly_once() {
    every_case(|draw, _, patches, case| check_covers_once(draw.size(), patches, case));
}

#[test]
fn extended_selection_covers_every_cell_exactly_once() {
    every_extended_case(|surface, case| check_covers_once(surface.size(), surface.patches, case));
}

/// Every pair of patches sharing an edge segment: `(a, b, axis)`, with `a`'s far side on `axis`
/// (0 = x, 1 = z) touching `b`'s near side.
fn neighbours(
    size: [u32; 2],
    patches: &[TerrainPatchRaw],
) -> Vec<(TerrainPatchRaw, TerrainPatchRaw, usize)> {
    let mut out = Vec::new();
    for a in patches {
        let ra = rect(size, a);
        for b in patches {
            let rb = rect(size, b);
            for axis in 0..2 {
                let other = 1 - axis;
                if ra[axis + 2] == rb[axis]
                    && ra[other].max(rb[other]) < ra[other + 2].min(rb[other + 2])
                {
                    out.push((*a, *b, axis));
                }
            }
        }
    }
    out
}

fn check_two_to_one(size: [u32; 2], patches: &[TerrainPatchRaw], case: &str) {
    for (a, b, _) in neighbours(size, patches) {
        assert!(
            a.cell[2].abs_diff(b.cell[2]) <= 1,
            "{case}: {:?} beside {:?}",
            a.cell,
            b.cell
        );
    }
}

#[test]
fn neighbouring_patches_differ_by_at_most_one_level() {
    every_case(|draw, _, patches, case| check_two_to_one(draw.size(), patches, case));
}

#[test]
fn extended_neighbours_differ_by_at_most_one_level() {
    every_extended_case(|surface, case| check_two_to_one(surface.size(), surface.patches, case));
}

/// Checks every seam between two levels, and returns how many there were.
fn check_seams(surface: &Surface<'_>, case: &str) -> usize {
    let mut seams = 0;
    for (a, b, axis) in neighbours(surface.size(), surface.patches) {
        if a.cell[2] == b.cell[2] {
            continue;
        }
        // `a`'s side is the far one (g = 16), `b`'s the near one (g = 0).
        let side = |patch: &TerrainPatchRaw, at: u32| -> Vec<Vec3> {
            (0..N)
                .map(|i| {
                    let vi = if axis == 0 { i * N + at } else { at * N + i };
                    surface.vertex(patch, vi)
                })
                .collect()
        };
        let (a_side, b_side) = (side(&a, PATCH_QUADS), side(&b, 0));
        let (fine, fine_side, coarse_side) = if a.cell[2] < b.cell[2] {
            (a, a_side, b_side)
        } else {
            (b, b_side, a_side)
        };
        seams += 1;
        for point in fine_side {
            let p = point.as_dvec3();
            let gap = coarse_side
                .windows(2)
                .map(|segment| {
                    let (s, e) = (segment[0].as_dvec3(), segment[1].as_dvec3());
                    let along = e - s;
                    let t = if along.length_squared() > 0.0 {
                        ((p - s).dot(along) / along.length_squared()).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    p.distance(s + along * t)
                })
                .fold(f64::INFINITY, f64::min);
            assert!(
                gap <= 1e-4,
                "{case}: {point} of patch {:?} is {gap} m off its coarser neighbour",
                fine.cell
            );
        }
    }
    seams
}

#[test]
fn a_finer_edge_lies_on_the_coarser_edge() {
    let mut seams = 0;
    every_case(|draw, eye, patches, case| {
        let surface = Surface {
            draw,
            ring: None,
            eye,
            patches,
        };
        seams += check_seams(&surface, case);
    });
    assert!(seams > 100, "only {seams} level seams were checked");
}

#[test]
fn extended_finer_edge_lies_on_the_coarser_edge() {
    let mut seams = 0;
    every_extended_case(|surface, case| seams += check_seams(surface, case));
    assert!(seams > 100, "only {seams} level seams were checked");
}

/// One eye position's selection and, per sampled point, the drawn height and level.
type Frame = (Vec<TerrainPatchRaw>, Vec<(f32, u32)>);

#[test]
fn moving_the_eye_pops_nothing() {
    for spacing in SPACINGS {
        let size = [1025, 1025];
        let draw = draw_of(&grid(size, spacing), Vec3::ZERO);
        let tree = TerrainTree::new(&draw);
        let half = (size[0] - 1) as f32 * spacing / 2.0;
        let start = Vec3::new(-half * 0.5, 2.0, 0.3);
        // 64 points around the first two range boundaries, kept off the cliff: its 40 m step
        // between two points legitimately moves more than the bound under a continuous morph.
        let cliff_x = -half + cliff_column(size) as f32 * spacing;
        let points: Vec<(f32, f32)> = (0..64)
            .map(|i| {
                let angle = i as f32 * 0.39;
                let radius = tree.range(0) * (0.6 + 1.8 * i as f32 / 63.0);
                (
                    (start.x + radius * angle.cos()).clamp(-half, cliff_x - 40.0),
                    (start.z + radius * angle.sin()).clamp(-half, half),
                )
            })
            .collect();
        let mut previous: Option<Frame> = None;
        let (mut selections, mut relevelled) = (0, 0);
        for step in 0..4000 {
            let eye = start + Vec3::new(step as f32 * 0.01, 0.0, 0.0);
            let patches = select(&tree, Vec3::ZERO, eye, None);
            let surface = Surface {
                draw: &draw,
                ring: None,
                eye,
                patches: &patches,
            };
            let now: Vec<(f32, u32)> = points
                .iter()
                .map(|&(x, z)| (surface.height(x, z), surface.patch_at(x, z).cell[2]))
                .collect();
            if let Some((before_patches, before)) = &previous {
                selections += usize::from(*before_patches != patches);
                for (i, (was, is)) in before.iter().zip(&now).enumerate() {
                    relevelled += usize::from(was.1 != is.1);
                    assert!(
                        (was.0 - is.0).abs() < 1e-3,
                        "spacing {spacing} step {step} point {:?}: {} -> {} (level {} -> {})",
                        points[i],
                        was.0,
                        is.0,
                        was.1,
                        is.1
                    );
                }
            }
            previous = Some((patches, now));
        }
        assert!(selections >= 2, "{selections} selection changes");
        assert!(relevelled >= 1, "no sampled point changed level");
    }
}

/// Checks that near the eye the surface drawn from `tree` is `grid`'s, inside the walkable square.
fn check_collision_surface(surface: &Surface<'_>, tree: &TerrainTree, grid: &HeightGrid) {
    let (eye, spacing) = (surface.eye, grid.spacing());
    let near = tree.morph_start(0) - 2.0 * spacing;
    let is_near =
        |x: f32, z: f32| (x - eye.x).hypot(z - eye.z) < near && surface.patch_at(x, z).cell[2] == 0;
    let [ex, ez] = grid.extent();
    let mut state = 0x2545_f491_u32;
    let mut next = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as f32 / (1u32 << 24) as f32
    };
    let mut sampled = 0;
    while sampled < 2000 {
        let (x, z) = ((next() - 0.5) * ex, (next() - 0.5) * ez);
        if !is_near(x, z) {
            continue;
        }
        sampled += 1;
        let drawn = surface.height(x, z);
        let solid = grid.sample(x, z).expect("inside the extent");
        assert!(
            (drawn - solid).abs() <= 1e-4 * solid.abs().max(1.0),
            "({x}, {z}): drawn {drawn}, collider {solid}"
        );
    }
    let mut points = 0;
    for iz in 0..grid.size()[1] {
        for ix in 0..grid.size()[0] {
            let [x, y, z] = grid.point(ix, iz);
            if is_near(x, z) {
                points += 1;
                assert_eq!(
                    surface.height(x, z).to_bits(),
                    y.to_bits(),
                    "point ({ix}, {iz})"
                );
            }
        }
    }
    assert!(points > 1000, "only {points} grid points were near");
}

#[test]
fn the_nearest_level_is_the_collision_surface() {
    let grid = grid([77, 53], 0.75);
    let draw = draw_of(&grid, Vec3::ZERO);
    let tree = TerrainTree::new(&draw);
    let eye = Vec3::new(1.7, 2.0, -0.9);
    let patches = select(&tree, Vec3::ZERO, eye, None);
    let surface = Surface {
        draw: &draw,
        ring: None,
        eye,
        patches: &patches,
    };
    check_collision_surface(&surface, &tree, &grid);
}

#[test]
fn extended_nearest_level_inside_is_the_collision_surface() {
    let grid = grid([77, 53], 0.75);
    let plain = draw_of(&grid, Vec3::ZERO);
    let far = far_of(&plain, RING, FAR_SPACING);
    let draw = plain.with_far(far).expect("the ring fits");
    let tree = draw.extended_tree().expect("ringed");
    let eye = Vec3::new(1.7, 2.0, -0.9);
    let patches = select(&tree, Vec3::ZERO, eye, None);
    let surface = Surface {
        draw: &draw,
        ring: draw.far().map(|far| (far, &*tree)),
        eye,
        patches: &patches,
    };
    check_collision_surface(&surface, &tree, &grid);
}

#[test]
fn a_frustum_keeps_only_what_it_sees_of_a_moved_terrain() {
    let origin = Vec3::new(500.0, 20.0, -300.0);
    let draw = draw_of(&grid([130, 130], 1.0), origin);
    let tree = TerrainTree::new(&draw);
    let eye = origin + Vec3::new(0.0, 10.0, 0.0);
    let all = select(&tree, origin, eye, None);
    let look = Mat4::look_at_rh(eye, eye + Vec3::new(1.0, -0.1, 0.0), Vec3::Y);
    let frustum =
        Frustum::from_view_proj(Mat4::perspective_rh(60f32.to_radians(), 1.0, 0.1, 1000.0) * look);
    let seen = select(&tree, origin, eye, Some(&frustum));
    assert!(!seen.is_empty() && seen.len() < all.len());
    assert!(seen.iter().all(|patch| all.contains(patch)));
    let ahead = Surface {
        draw: &draw,
        ring: None,
        eye,
        patches: &seen,
    };
    ahead.patch_at(origin.x + 30.0, origin.z);
}

#[test]
fn patch_triangles_face_up_and_split_on_the_collider_diagonal() {
    let flat = TerrainDraw::new(
        [17, 17],
        1.0,
        Vec3::ZERO,
        vec![0.0; 289].into(),
        vec![[0.0, 1.0, 0.0]; 289].into(),
        [0.5; 3],
        0.5,
        0,
    )
    .expect("a valid terrain");
    let patch = TerrainPatchRaw {
        cell: [0; 4],
        morph: [0.0; 4],
        drop: [0.0; 4],
        rise: [0.0; 4],
        rise_coarse: [0.0; 4],
    };
    let indices = patch_indices();
    assert_eq!(indices.len(), (PATCH_QUADS * PATCH_QUADS * 6) as usize);
    for triangle in indices.chunks_exact(3) {
        let [a, b, c] = [0, 1, 2].map(|i| vertex(&flat, &patch, Vec3::ZERO, triangle[i].into()));
        assert!((b - a).cross(c - a).y > 0.0, "{triangle:?}");
    }
    // Both triangles of the first quad hold (1, 0) and (0, 1).
    let (b, c) = (1, N as u16);
    for triangle in indices[..6].chunks_exact(3) {
        assert!(triangle.contains(&b) && triangle.contains(&c));
    }
}

#[test]
fn normal_components_survive_the_half_float_packing() {
    let check = |v: f32| {
        let back = f16_to_f32(signed_unit_f16(v));
        assert!(
            (back - v).abs() <= v.abs() * 2.0f32.powi(-11) + 2.0f32.powi(-24),
            "{v} -> {back}"
        );
        assert_eq!(back.is_sign_negative(), v.is_sign_negative(), "{v}");
    };
    for v in [0.0, -0.0, 1.0, -1.0, 2.0f32.powi(-24), -2.0f32.powi(-18)] {
        check(v);
    }
    // ny's error grows as 1 / ny, so the reconstruction bound covers slopes up to ny = 0.35.
    for i in 0..4000 {
        let ny = 0.35 + 0.65 * i as f32 / 3999.0;
        let across = (1.0 - ny * ny).max(0.0).sqrt();
        let angle = i as f32 * 0.7;
        let (nx, nz) = (across * angle.cos(), across * angle.sin());
        check(nx);
        check(nz);
        let (x, z) = (
            f16_to_f32(signed_unit_f16(nx)),
            f16_to_f32(signed_unit_f16(nz)),
        );
        let back = (1.0 - x * x - z * z).max(0.0).sqrt();
        assert!((back - ny).abs() <= 1e-3, "ny {ny} -> {back}");
    }
}

#[test]
fn needs_gpu_terrain_uploads_once_per_hash() {
    let gpu = match ludion_render_graph::Gpu::request() {
        Ok(gpu) => gpu,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED the terrain upload test: no GPU adapter");
            return;
        }
        Err(d) => panic!("gpu request failed: {d:?}"),
    };
    let (device, queue) = (gpu.device(), gpu.queue());
    let first = draw_of(&grid([77, 53], 1.0), Vec3::ZERO);
    let mut terrain = TerrainGpu::new(device);
    assert_eq!(terrain.index_count(), patch_indices().len() as u32);
    terrain.prepare(&gpu, &first).expect("prepared");
    terrain.prepare(&gpu, &first).expect("prepared");
    assert_eq!(terrain.uploads(), 1);

    let height = terrain.height_view().expect("prepared").texture();
    let row = (77u32 * 4).div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("terrain readback"),
        size: u64::from(row * 53),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        height.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(53),
            },
        },
        height.size(),
    );
    queue.submit(Some(encoder.finish()));
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the device polls");
    rx.recv().expect("map callback").expect("the buffer maps");
    let back: Vec<u32> = buffer
        .slice(..)
        .get_mapped_range()
        .expect("mapped range")
        .chunks_exact(row as usize)
        .flat_map(|line| line[..77 * 4].chunks_exact(4))
        .map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")))
        .collect();
    let want: Vec<u32> = first.heights().iter().map(|h| h.to_bits()).collect();
    assert_eq!(back, want);

    let normal = terrain.normal_view().expect("prepared").texture();
    assert_eq!(normal.format(), wgpu::TextureFormat::Rg16Float);
    let tree = terrain.tree().expect("prepared");
    let patches = select(tree, Vec3::ZERO, Vec3::ZERO, None);
    let instances = terrain.write_patches(device, queue, &patches);
    assert!(instances.size() >= std::mem::size_of_val(patches.as_slice()) as u64);
    assert_eq!(
        terrain.index_buffer().size(),
        2 * u64::from(terrain.index_count())
    );
    assert_eq!(PATCH_ATTRIBUTES[1].offset, 16);
    assert_eq!(PATCH_ATTRIBUTES[2].offset, 32);

    terrain
        .prepare(&gpu, &draw_of(&grid([77, 53], 0.75), Vec3::ZERO))
        .expect("prepared");
    assert_eq!(terrain.uploads(), 2);
}

/// Sines of several lengths and a sharp ridge: concave and convex at every level's stride.
fn rough(size: [u32; 2], f: impl Fn(f32, f32) -> f32, hash: u64) -> TerrainDraw {
    let [sx, sz] = size;
    let heights: Vec<f32> = (0..sz)
        .flat_map(|iz| (0..sx).map(move |ix| (ix, iz)))
        .map(|(ix, iz)| f(ix as f32, iz as f32))
        .collect();
    TerrainDraw::new(
        size,
        1.0,
        Vec3::ZERO,
        heights.into(),
        vec![[0.0, 1.0, 0.0]; (sx * sz) as usize].into(),
        [0.5; 3],
        0.8,
        hash,
    )
    .expect("a valid terrain")
}

#[test]
fn terrain_shadow_caster_never_rises_above_the_ground() {
    let [sx, sz] = [90, 71];
    let draw = rough(
        [sx, sz],
        |x, z| {
            3.0 * (x * 0.31).sin() * (z * 0.23).cos() + 0.8 * (x * 1.3 + z * 0.9).sin()
                - 0.4 * (x - z - 11.0).abs().min(9.0)
        },
        1,
    );
    let tree = TerrainTree::new(&draw);
    assert!(tree.level_count() >= 3);
    let local = |i: u32, side: u32| -((side - 1) as f32) / 2.0 + i as f32;
    let mut worst_drop = 0.0f32;
    for level in 1..tree.level_count() {
        let width = PATCH_QUADS << level;
        let [nx, nz] = tree.nodes(level);
        for node in (0..nz).flat_map(|z| (0..nx).map(move |x| [x, z])) {
            let drop = tree.drop_of(level, node);
            worst_drop = worst_drop.max(drop);
            let corners = tree.drop_corners(level, node);
            assert!(corners.iter().all(|&c| c >= drop), "{corners:?} < {drop}");
            let patches = [TerrainPatchRaw {
                cell: [node[0] * width, node[1] * width, level, 0],
                morph: [0.0; 4],
                drop: corners,
                rise: [0.0; 4],
                rise_coarse: [0.0; 4],
            }];
            let caster = Surface {
                draw: &draw,
                ring: None,
                eye: Vec3::ZERO,
                patches: &patches,
            };
            let [x0, z0, x1, z1] = rect(draw.size(), &patches[0]);
            for iz in z0..=z1 {
                for ix in x0..=x1 {
                    let drawn = caster.height(local(ix, sx), local(iz, sz));
                    let fine = draw.heights()[(iz * sx + ix) as usize];
                    assert!(
                        drawn <= fine + 1e-4,
                        "level {level} node {node:?} point ({ix}, {iz}): {drawn} above {fine}"
                    );
                }
            }
        }
    }
    assert!(worst_drop > 0.5, "the field barely strays: {worst_drop}");
}

/// An orthographic map `2 * extent` metres square, looking along `direction` at the origin.
fn shadow_box(direction: Vec3, extent: f32) -> Mat4 {
    let dir = direction.normalize();
    let up = if dir.y.abs() > 0.999 {
        Vec3::Z
    } else {
        Vec3::Y
    };
    Mat4::orthographic_rh(-extent, extent, -extent, extent, 0.0, 20000.0)
        * Mat4::look_to_rh(-dir * 10000.0, dir, up)
}

fn select_shadow(tree: &TerrainTree, light_space: Mat4) -> Vec<TerrainPatchRaw> {
    let mut out = Vec::new();
    tree.select_shadow_into(Vec3::ZERO, light_space, &mut out);
    out
}

#[test]
fn terrain_shadow_drop_is_zero_on_a_plane() {
    let draw = rough([129, 97], |x, z| 2.0 + 0.25 * x + 0.5 * z, 2);
    let tree = TerrainTree::new(&draw);
    for level in 0..tree.level_count() {
        let [nx, nz] = tree.nodes(level);
        for node in (0..nz).flat_map(|z| (0..nx).map(move |x| [x, z])) {
            assert_eq!(
                tree.drop_of(level, node),
                0.0,
                "level {level} node {node:?}"
            );
        }
    }
    let patches = select_shadow(&tree, shadow_box(Vec3::NEG_Y, 4000.0));
    assert!(!patches.is_empty());
    assert!(
        patches
            .iter()
            .all(|p| p.morph == [0.0; 4] && p.drop == [0.0; 4])
    );
}

#[test]
fn terrain_shadow_selection_is_one_level_under_the_cap() {
    let draw = draw_of(&grid([1025, 1025], 1.0), Vec3::ZERO);
    let tree = TerrainTree::new(&draw);
    let level_of = |light_space: Mat4| {
        let patches = select_shadow(&tree, light_space);
        assert!(!patches.is_empty() && patches.len() <= SHADOW_MAX_PATCHES);
        let first = patches[0];
        for patch in &patches {
            assert_eq!(patch.cell[2], first.cell[2], "one level per map");
            assert_eq!(patch.morph, [0.0; 4]);
        }
        first.cell[2]
    };
    let levels = [40.0, 300.0, 4000.0].map(|extent| level_of(shadow_box(Vec3::NEG_Y, extent)));
    assert_eq!(levels[0], 0);
    assert!(levels.is_sorted() && levels[2] > levels[0], "{levels:?}");
    // A box 256 m wide would draw level 0; a grazing sun stretches it over the whole grid, and the
    // cap coarsens it.
    let grazing = level_of(shadow_box(Vec3::new(1.0, -0.02, 0.0), 128.0));
    assert!(grazing > 0, "the cap never coarsened");
}

#[test]
fn terrain_shadow_drop_lowers_the_mirrored_vertex() {
    let draw = draw_of(&grid([17, 17], 1.0), Vec3::ZERO);
    let at = |drop: f32, vi: u32| {
        let patch = TerrainPatchRaw {
            cell: [0; 4],
            morph: [0.0; 4],
            drop: [drop; 4],
            rise: [0.0; 4],
            rise_coarse: [0.0; 4],
        };
        vertex(&draw, &patch, Vec3::ZERO, vi)
    };
    for vi in 0..N * N {
        let (here, lowered) = (at(0.0, vi), at(3.0, vi));
        assert_eq!(lowered, Vec3::new(here.x, here.y - 3.0, here.z));
    }
}

#[test]
fn terrain_shadow_drop_is_continuous_across_patches() {
    let draw = rough(
        [513, 513],
        |x, z| 3.0 * (x * 0.31).sin() * (z * 0.23).cos() + 0.01 * x * (z * 0.07).sin(),
        3,
    );
    let patches = select_shadow(&draw.tree(), shadow_box(Vec3::NEG_Y, 200.0));
    assert!(patches.iter().all(|p| p.cell[2] == 1), "level 1");
    let mut sloped = 0;
    for (a, b, axis) in neighbours(draw.size(), &patches) {
        sloped += usize::from(a.drop != b.drop);
        for i in 0..N {
            let at = |g: u32| if axis == 0 { i * N + g } else { g * N + i };
            let (far, near) = (at(PATCH_QUADS), at(0));
            assert_eq!(
                vertex(&draw, &a, Vec3::ZERO, far),
                vertex(&draw, &b, Vec3::ZERO, near),
                "{:?} beside {:?}, vertex {i}",
                a.cell,
                b.cell
            );
        }
    }
    assert!(sloped > 100, "only {sloped} seams between unequal drops");
}

#[test]
fn terrain_shadow_drop_stays_local_at_a_cascade_boundary() {
    const CLIFF_X: u32 = 501;
    let draw = rough(
        [513, 129],
        |x, z| {
            let hills = 2.0 * (x * 0.02).sin() * (z * 0.03).cos();
            let cliff = if x >= CLIFF_X as f32 { 30.0 } else { 0.0 };
            hills + cliff
        },
        4,
    );
    let tree = draw.tree();
    // Each caster vertex's height, keyed on where it stands.
    let casters = |extent: f32| {
        let patches = select_shadow(&tree, shadow_box(Vec3::NEG_Y, extent));
        let level = patches[0].cell[2];
        let heights: BTreeMap<(u32, u32), (f32, f32)> = patches
            .iter()
            .flat_map(|patch| (0..N * N).map(|vi| vertex(&draw, patch, Vec3::ZERO, vi)))
            .map(|v| ((v.x.to_bits(), v.z.to_bits()), (v.x, v.y)))
            .collect();
        (level, heights)
    };
    let (fine_level, fine) = casters(200.0);
    let (coarse_level, coarse) = casters(400.0);
    assert!(fine_level < coarse_level, "{fine_level} {coarse_level}");
    let node = (PATCH_QUADS << coarse_level) as f32;
    let cliff_node = [(CLIFF_X - 1) / (PATCH_QUADS << coarse_level), 0];
    assert!(tree.drop_of(coarse_level, cliff_node) > 5.0);
    let limit = CLIFF_X as f32 - 256.0 - 2.0 * node;
    let mut shared = 0;
    for (at, &(x, y)) in &coarse {
        let Some(&(_, other)) = fine.get(at) else {
            continue;
        };
        if x < limit {
            shared += 1;
            assert!((y - other).abs() <= 0.25, "x {x}: {y} against {other}");
        }
    }
    assert!(shared > 1000, "only {shared} shared vertices");
}

#[test]
fn terrain_tree_is_built_once_per_value() {
    let draw = draw_of(&grid([77, 53], 1.0), Vec3::ZERO);
    let first = draw.tree();
    assert!(Arc::ptr_eq(&first, &draw.tree()));
    assert!(Arc::ptr_eq(&first, &draw.clone().tree()));
}

#[test]
fn needs_gpu_terrain_reuploads_when_the_spacing_changes() {
    let gpu = match ludion_render_graph::Gpu::request() {
        Ok(gpu) => gpu,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED the terrain spacing test: no GPU adapter");
            return;
        }
        Err(d) => panic!("gpu request failed: {d:?}"),
    };
    let draw = |spacing: f32| {
        TerrainDraw::new(
            [2, 2],
            spacing,
            Vec3::ZERO,
            vec![0.0; 4].into(),
            vec![[0.0, 1.0, 0.0]; 4].into(),
            [0.5; 3],
            0.8,
            7,
        )
        .expect("a valid terrain")
    };
    let mut terrain = TerrainGpu::new(gpu.device());
    terrain.prepare(&gpu, &draw(1.0)).expect("prepared");
    terrain.prepare(&gpu, &draw(0.5)).expect("prepared");
    assert_eq!(terrain.uploads(), 2);
}

/// A 2×2 ground of `layers` layers, all its weight on layer 0.
fn layered(layers: usize) -> TerrainDraw {
    let ground = TerrainDraw::new(
        [2, 2],
        1.0,
        Vec3::ZERO,
        vec![0.0; 4].into(),
        vec![[0.0, 1.0, 0.0]; 4].into(),
        [0.5; 3],
        0.8,
        7,
    )
    .expect("a valid terrain");
    let layer = ground.layers()[0];
    let weights = vec![[255, 0, 0, 0, 0, 0, 0, 0]; 4];
    ground
        .with_layers(vec![layer; layers], weights.into(), 1)
        .expect("valid layers")
}

fn source(side: u32, hash: u64) -> MapImage {
    MapImage::Source(Arc::new(TextureImage {
        width: side,
        height: side,
        rgba: vec![255; (side * side * 4) as usize],
        hash,
        filter_linear: true,
        premultiplied_on_load: false,
        mean: [1.0; 4],
    }))
}

fn cooked(side: u32, srgb: bool) -> MapImage {
    let blocks = (side / 4 * side / 4) as usize;
    MapImage::Cooked(Arc::new(CookedMap {
        key: 5,
        image: ludion_assets::cooked::CompressedImage {
            format: ludion_assets::cooked::CompressedFormat::Bc7,
            srgb,
            width: side,
            height: side,
            levels: vec![vec![0; blocks * 16]],
            mean: [1.0; 4],
        },
    }))
}

fn maps(albedo: Option<MapImage>, surface: Option<MapImage>) -> TerrainLayerMaps {
    TerrainLayerMaps {
        albedo,
        surface,
        tiling: 0.25,
        projection: TerrainProjection::Top,
        normal_scale: 1.0,
        occlusion_strength: 1.0,
    }
}

#[test]
fn terrain_layer_maps_refuse_mismatches() {
    let refused = |entries: Vec<TerrainLayerMaps>| {
        layered(2)
            .with_layer_maps(entries)
            .expect_err("refused maps")
    };
    let coded = |error: TerrainDrawError| {
        assert_eq!(
            error.code(),
            Some(ludion_core::codes::code::TERRAIN_LAYER_MAPS),
            "{error}"
        );
        error
    };
    let none = || maps(None, None);

    assert_eq!(
        refused(vec![none()]),
        TerrainDrawError::Length {
            field: "layer maps",
            expected: 2,
            got: 1
        }
    );
    let size = refused(vec![
        maps(Some(source(4, 1)), None),
        maps(None, Some(source(8, 2))),
    ]);
    assert_eq!(
        coded(size),
        TerrainDrawError::LayerMapSize {
            layer: 1,
            map: "surface",
            size: [8, 8],
            expected: [4, 4]
        }
    );
    let mixed = refused(vec![
        maps(Some(source(4, 1)), None),
        maps(Some(cooked(4, true)), None),
    ]);
    assert_eq!(
        coded(mixed),
        TerrainDrawError::LayerMapEncoding {
            layer: 1,
            map: "albedo"
        }
    );
    let linear = refused(vec![maps(Some(cooked(4, false)), None), none()]);
    assert_eq!(
        coded(linear),
        TerrainDrawError::LayerMapEncoding {
            layer: 0,
            map: "albedo"
        }
    );
    // The two arrays need not share an encoding.
    layered(2)
        .with_layer_maps(vec![
            maps(Some(cooked(4, true)), Some(source(4, 1))),
            none(),
        ])
        .expect("one encoding per array");
    let flat = TerrainLayerMaps {
        tiling: 0.0,
        ..none()
    };
    let tiling = refused(vec![none(), flat]);
    assert_eq!(tiling, TerrainDrawError::LayerMaps { index: 1 });
    assert_eq!(tiling.code(), None);
}

#[test]
fn terrain_layer_maps_refuse_oversize() {
    let wide = MAX_TEXTURE_DIMENSION_2D + 1;
    let image = MapImage::Source(Arc::new(TextureImage {
        width: wide,
        height: 1,
        rgba: vec![255; (wide * 4) as usize],
        hash: 1,
        filter_linear: true,
        premultiplied_on_load: false,
        mean: [1.0; 4],
    }));
    let error = layered(1)
        .with_layer_maps(vec![maps(Some(image), None)])
        .expect_err("refused maps");
    assert_eq!(
        error,
        TerrainDrawError::LayerMapTooLarge {
            layer: 0,
            map: "albedo",
            size: [wide, 1]
        }
    );
    assert_eq!(
        error.code(),
        Some(ludion_core::codes::code::TERRAIN_LAYER_MAPS)
    );
}

#[test]
fn terrain_layer_maps_refuse_a_truncated_cooked_level() {
    let MapImage::Cooked(map) = cooked(4, true) else {
        unreachable!("cooked() builds a cooked map")
    };
    let mut map = CookedMap::clone(&map);
    map.image.levels[0].pop();
    let error = layered(1)
        .with_layer_maps(vec![maps(Some(MapImage::Cooked(Arc::new(map))), None)])
        .expect_err("refused maps");
    assert_eq!(
        error,
        TerrainDrawError::LayerMapEncoding {
            layer: 0,
            map: "albedo"
        }
    );
}

#[test]
fn terrain_layer_maps_reset_by_with_layers() {
    let draw = layered(1)
        .with_layer_maps(vec![maps(Some(source(4, 1)), None)])
        .expect("valid maps");
    assert_eq!(draw.layer_maps().len(), 1);
    assert_ne!(draw.maps_hash(), 0);
    let layer = draw.layers()[0];
    let weights = vec![[255, 0, 0, 0, 0, 0, 0, 0]; 4];
    let draw = draw
        .with_layers(vec![layer], weights.into(), 2)
        .expect("valid layers");
    assert!(draw.layer_maps().is_empty());
    assert_eq!(draw.maps_hash(), 0);
}

#[test]
fn terrain_far_refuses_each_bad_input() {
    let up = [0.0, 1.0, 0.0];
    let far = |size: [u32; 2], spacing: f32| {
        let points = size[0] as usize * size[1] as usize;
        TerrainFar::new(
            size,
            spacing,
            vec![0.0; points].into(),
            vec![up; points].into(),
            1,
        )
    };
    assert_eq!(far([1, 2], 8.0), Err(TerrainDrawError::Size([1, 2])));
    assert_eq!(far([2, 2], 0.0), Err(TerrainDrawError::Spacing(0.0)));
    assert!(matches!(
        TerrainFar::new([2, 2], 8.0, vec![0.0; 3].into(), vec![up; 4].into(), 1),
        Err(TerrainDrawError::Length {
            field: "heights",
            ..
        })
    ));
    assert_eq!(
        TerrainFar::new(
            [2, 2],
            8.0,
            vec![0.0, f32::NAN, 0.0, 0.0].into(),
            vec![up; 4].into(),
            1
        ),
        Err(TerrainDrawError::Height { index: 1 })
    );
    let ring = far([5, 5], 8.0).expect("valid");
    let weigh = |weights: Vec<[u8; 8]>| ring.clone().with_weights(weights.into(), 3);
    assert!(matches!(
        weigh(vec![[255, 0, 0, 0, 0, 0, 0, 0]; 24]),
        Err(TerrainDrawError::Length {
            field: "weights",
            ..
        })
    ));
    assert_eq!(
        weigh(vec![[254, 0, 0, 0, 0, 0, 0, 0]; 25]),
        Err(TerrainDrawError::Weights { index: 0 })
    );
    let second = weigh(vec![[0, 255, 0, 0, 0, 0, 0, 0]; 25]).expect("valid");
    assert_eq!((second.weights_hash(), second.content_hash()), (3, 1));

    let ground = draw_of(&grid([17, 17], 1.0), Vec3::ZERO);
    let refused =
        |draw: &TerrainDraw, far: TerrainFar, expected: &str| match draw.clone().with_far(far) {
            Err(TerrainDrawError::Far(reason)) => {
                assert!(reason.contains(expected), "{reason}");
            }
            other => panic!("{expected}: {other:?}"),
        };
    refused(&ground, far([40, 40], 0.5).expect("valid"), "finer");
    refused(&ground, far([3, 2], 8.0).expect("valid"), "smaller");
    // 16 cells inside 8208 m at 1 m.
    refused(&ground, far([1027, 3], 8.0).expect("valid"), "shrink the");
    refused(&ground, second.clone(), "no layer");

    let layer = ground.layers()[0];
    let two = |draw: TerrainDraw| {
        draw.with_layers(
            vec![layer; 2],
            vec![[255, 0, 0, 0, 0, 0, 0, 0]; 289].into(),
            1,
        )
        .expect("valid")
    };
    let ringed = two(ground).with_far(second).expect("two layers");
    assert!(ringed.far().is_some() && ringed.extended_tree().is_some());
    let cleared = two(ringed);
    assert!(cleared.far().is_none() && cleared.extended_tree().is_none());
}

#[test]
fn the_far_seam_has_no_step() {
    for size in [[17, 17], [77, 53]] {
        for spacing in SPACINGS {
            let plain = draw_of(&grid(size, spacing), Vec3::ZERO);
            let far = far_of(&plain, RING, FAR_SPACING);
            let draw = plain.with_far(far).expect("the ring fits");
            let far = draw.far().expect("ringed");
            let tree = draw.extended_tree().expect("ringed");
            let r = tree.offset();
            let h = |q: [u32; 2]| extended_height(&draw, far, r, q);
            let band = FAR_BLEND_CELLS * far.spacing();
            let last = [r[0] + size[0] - 1, r[1] + size[1] - 1];
            // The far height alone: the same function over ground that is nowhere near the blend.
            let h_far = |q: [u32; 2]| {
                let local = |axis: usize| {
                    -((size[axis] - 1) as f32) * spacing / 2.0
                        + (q[axis] as i32 - r[axis] as i32) as f32 * spacing
                };
                bilinear(far, local(0), local(1))
            };
            let mut checked = 0;
            for axis in 0..2 {
                let other = 1 - axis;
                for along in r[other]..=last[other] {
                    for (edge, outward) in [(r[axis], -1i32), (last[axis], 1)] {
                        let mut q = [0; 2];
                        q[axis] = edge;
                        q[other] = along;
                        let walkable =
                            draw.heights()[((q[1] - r[1]) * size[0] + (q[0] - r[0])) as usize];
                        assert_eq!(h(q).to_bits(), walkable.to_bits(), "edge {q:?}");
                        let mut out = q;
                        out[axis] = edge.checked_add_signed(outward).expect("padded");
                        let step = (h(out) - walkable).abs();
                        let bound = (h_far(out) - walkable).abs() * spacing / band + 1e-4;
                        assert!(step <= bound, "{out:?}: {step} > {bound}");
                        checked += 1;
                    }
                }
            }
            assert!(checked > 0);
            let beyond = (band / spacing).ceil() as u32;
            assert!(r[0] > beyond && r[1] > beyond);
            for q in [
                [r[0] - beyond, r[1]],
                [last[0] + beyond, last[1] / 2],
                [r[0], r[1] - beyond],
                [last[0], last[1] + beyond],
                [0, 0],
            ] {
                assert!((h(q) - h_far(q)).abs() <= 1e-4, "{q:?}");
            }
        }
    }
}

/// A plane's unit normal for gradient `g` in metres.
fn plane_normal(g: [f32; 2]) -> [f32; 3] {
    Vec3::new(-g[0], 1.0, -g[1]).normalize().into()
}

#[test]
fn the_far_seam_normal_is_the_gradient_of_the_drawn_height() {
    // Two planes, so every gradient in the band is exact and a central difference of the drawn
    // height is its true slope away from the ramp's kinks.
    let (g_walk, g_far) = ([0.3, 0.1], [-0.2, 0.4]);
    let size = [41, 33];
    let spacing = 1.0;
    let at = |side: u32, i: u32| (i as f32 - (side - 1) as f32 / 2.0) * spacing;
    let heights: Vec<f32> = (0..size[1])
        .flat_map(|iz| {
            (0..size[0]).map(move |ix| g_walk[0] * at(size[0], ix) + g_walk[1] * at(size[1], iz))
        })
        .collect();
    let normals = vec![plane_normal(g_walk); heights.len()];
    let plain = TerrainDraw::new(
        size,
        spacing,
        Vec3::ZERO,
        heights.into(),
        normals.into(),
        [0.5; 3],
        0.8,
        11,
    )
    .expect("a valid terrain");
    let far_spacing = 8.0;
    let far_size = [
        ((size[0] - 1) as f32 * spacing / far_spacing).ceil() as u32 + 2 * 20,
        ((size[1] - 1) as f32 * spacing / far_spacing).ceil() as u32 + 2 * 20,
    ];
    let far_at = |side: u32, i: u32| (i as f32 - (side - 1) as f32 / 2.0) * far_spacing;
    let far_heights: Vec<f32> = (0..far_size[1])
        .flat_map(|iz| {
            (0..far_size[0]).map(move |ix| {
                g_far[0] * far_at(far_size[0], ix) + g_far[1] * far_at(far_size[1], iz) + 6.0
            })
        })
        .collect();
    let far_normals = vec![plane_normal(g_far); far_heights.len()];
    let far = TerrainFar::new(
        far_size,
        far_spacing,
        far_heights.into(),
        far_normals.into(),
        12,
    )
    .expect("a valid ring");
    let draw = plain.with_far(far).expect("the ring fits");
    let far = draw.far().expect("ringed");
    let r = draw.extended_tree().expect("ringed").offset();
    let h = |q: [i32; 2]| extended_height(&draw, far, r, q.map(|v| v as u32));
    let band = (FAR_BLEND_CELLS * far.spacing() / spacing) as i32;
    let last = [
        r[0] as i32 + size[0] as i32 - 1,
        r[1] as i32 + size[1] as i32 - 1,
    ];
    let first = [r[0] as i32, r[1] as i32];
    let mut checked = 0;
    // Points a few steps out on each side, along each edge, and past each corner off the diagonal.
    let mut points = Vec::new();
    for out in [1, 2, band / 2, band - 2] {
        for along in [first[1] + 3, (first[1] + last[1]) / 2, last[1] - 3] {
            points.push([first[0] - out, along]);
            points.push([last[0] + out, along]);
        }
        for along in [first[0] + 3, (first[0] + last[0]) / 2, last[0] - 3] {
            points.push([along, first[1] - out]);
            points.push([along, last[1] + out]);
        }
    }
    for (dx, dz) in [(3, 1), (1, 3)] {
        points.push([first[0] - dx, first[1] - dz]);
        points.push([last[0] + dx, last[1] + dz]);
    }
    for q in points {
        let derived = extended_normal(&draw, far, r, q.map(|v| v as u32));
        let slope = |axis: usize| {
            let (mut lo, mut hi) = (q, q);
            lo[axis] -= 1;
            hi[axis] += 1;
            (h(hi) - h(lo)) / (2.0 * spacing)
        };
        let expected = Vec3::new(-slope(0), 1.0, -slope(1)).normalize();
        assert!(
            (derived - expected).length() < 1e-3,
            "{q:?}: {derived} vs {expected}"
        );
        checked += 1;
    }
    assert!(checked > 40);
}

/// The fine ground at world `(x, z)` on the collider's diagonal, or `None` off the walkable square.
fn fine_ground(draw: &TerrainDraw, x: f32, z: f32) -> Option<f32> {
    let [sx, sz] = draw.size();
    let spacing = draw.spacing();
    let origin = draw.origin();
    let u = (x - origin.x) / spacing + (sx - 1) as f32 / 2.0;
    let v = (z - origin.z) / spacing + (sz - 1) as f32 / 2.0;
    let eps = 1e-3;
    if u < -eps || v < -eps || u > (sx - 1) as f32 + eps || v > (sz - 1) as f32 + eps {
        return None;
    }
    let (u, v) = (u.clamp(0.0, (sx - 1) as f32), v.clamp(0.0, (sz - 1) as f32));
    let (iu, iv) = ((u as u32).min(sx - 2), (v as u32).min(sz - 2));
    let (fx, fz) = (u - iu as f32, v - iv as f32);
    let h = |x: u32, z: u32| draw.heights()[(z * sx + x) as usize];
    // The cell splits from (iu, iv + 1) to (iu + 1, iv).
    Some(if fx + fz <= 1.0 {
        let ha = h(iu, iv);
        ha + fx * (h(iu + 1, iv) - ha) + fz * (h(iu, iv + 1) - ha)
    } else {
        let hd = h(iu + 1, iv + 1);
        hd + (1.0 - fx) * (h(iu, iv + 1) - hd) + (1.0 - fz) * (h(iu + 1, iv) - hd)
    })
}

/// Checks, between vertices as the rasterizer interpolates them, that each patch triangle's height
/// plus its rise reaches the fine ground: at its centroid, its edge midpoints and, on grids small
/// enough to walk, every whole point under it. A triangle with a vertex part-way through its morph
/// is left to the vertex check: its surface is neither level's, and on the test grid's cliff it
/// strays from both by more than any drop. Returns how many coarse patches were checked.
fn check_rise_lifts_onto_the_ground(surface: &Surface<'_>, case: &str) -> u32 {
    let draw = surface.draw;
    let [sx, sz] = draw.size();
    let walk_points = sx * sz <= 5000;
    let spacing = draw.spacing();
    let origin = draw.origin();
    let mut coarse = 0;
    for patch in surface.patches {
        coarse += u32::from(patch.cell[2] >= 2);
        let vertices: Vec<(Vec3, f32)> = (0..N * N)
            .map(|vi| (surface.vertex(patch, vi), surface.rise(patch, vi)))
            .collect();
        let unmorphed = TerrainPatchRaw {
            morph: [0.0; 4],
            ..*patch
        };
        let stride = spacing * (1u32 << patch.cell[2]) as f32;
        let part_way: Vec<bool> = (0..N * N)
            .map(|vi| {
                let moved = surface.vertex(&unmorphed, vi) - vertices[vi as usize].0;
                let moved = moved.x.abs().max(moved.z.abs());
                moved > 1e-4 && moved < stride - 1e-4
            })
            .collect();
        for (vi, (at, rise)) in vertices.iter().enumerate() {
            if let Some(ground) = fine_ground(draw, at.x, at.z) {
                assert!(
                    at.y + rise >= ground - 5e-4,
                    "{case}: patch {:?} vertex {vi}: {} < {ground}",
                    patch.cell,
                    at.y + rise
                );
            }
        }
        for triangle in patch_indices().chunks_exact(3) {
            if triangle.iter().any(|&vi| part_way[vi as usize]) {
                continue;
            }
            let [a, b, c] = [0, 1, 2].map(|i| vertices[triangle[i] as usize]);
            let (e1, e2) = (b.0 - a.0, c.0 - a.0);
            let area = e1.x * e2.z - e1.z * e2.x;
            if area.abs() < 1e-6 {
                continue;
            }
            let mut weights = vec![
                [1.0 / 3.0; 3],
                [0.5, 0.5, 0.0],
                [0.0, 0.5, 0.5],
                [0.5, 0.0, 0.5],
            ];
            if walk_points {
                let lo = a.0.min(b.0).min(c.0);
                let hi = a.0.max(b.0).max(c.0);
                let index = |v: f32, o: f32, side: u32| (v - o) / spacing + (side - 1) as f32 / 2.0;
                let (x0, x1) = (index(lo.x, origin.x, sx).ceil(), index(hi.x, origin.x, sx));
                let (z0, z1) = (index(lo.z, origin.z, sz).ceil(), index(hi.z, origin.z, sz));
                for iz in (z0.max(0.0) as u32)..=(z1.max(0.0) as u32) {
                    for ix in (x0.max(0.0) as u32)..=(x1.max(0.0) as u32) {
                        let x = origin.x + (ix as f32 - (sx - 1) as f32 / 2.0) * spacing;
                        let z = origin.z + (iz as f32 - (sz - 1) as f32 / 2.0) * spacing;
                        let (px, pz) = (x - a.0.x, z - a.0.z);
                        let w1 = (px * e2.z - pz * e2.x) / area;
                        let w2 = (e1.x * pz - e1.z * px) / area;
                        if w1 >= -1e-5 && w2 >= -1e-5 && w1 + w2 <= 1.0 + 1e-5 {
                            weights.push([1.0 - w1 - w2, w1, w2]);
                        }
                    }
                }
            }
            for [wa, wb, wc] in weights {
                let at = wa * a.0 + wb * b.0 + wc * c.0;
                let Some(ground) = fine_ground(draw, at.x, at.z) else {
                    continue;
                };
                let lifted = at.y + wa * a.1 + wb * b.1 + wc * c.1;
                // f32 positions on the 40 m cliff move the ground by about 1e-4 per 3e-6 m.
                assert!(
                    lifted >= ground - 5e-4,
                    "{case}: patch {:?} at ({}, {}): {lifted} < {ground}",
                    patch.cell,
                    at.x,
                    at.z
                );
            }
        }
    }
    coarse
}

#[test]
fn the_rise_lifts_every_camera_vertex_onto_the_fine_ground() {
    let mut coarse = 0;
    every_case(|draw, eye, patches, case| {
        let surface = Surface {
            draw,
            ring: None,
            eye,
            patches,
        };
        coarse += check_rise_lifts_onto_the_ground(&surface, case);
    });
    every_extended_case(|surface, case| coarse += check_rise_lifts_onto_the_ground(surface, case));
    assert!(coarse > 0, "no coarse patch was checked");
}

#[test]
fn the_rise_is_continuous_across_patch_edges() {
    let mut joined = 0;
    let mut check = |surface: &Surface<'_>, case: &str| {
        let (spacing, origin) = (surface.draw.spacing(), surface.draw.origin());
        for (a, b, axis) in neighbours(surface.size(), surface.patches) {
            // The vertices on the shared edge: `a`'s last row or column and `b`'s first.
            // Odd vertices morph along the edge, so only the even ones sit where the grid has them.
            let along = |vi: u32| [vi % N, vi / N][axis];
            let even = |vi: u32| [vi % N, vi / N][1 - axis].is_multiple_of(2);
            for va in (0..N * N).filter(|&vi| along(vi) == N - 1 && even(vi)) {
                let pa = surface.vertex(&a, va);
                for vb in (0..N * N).filter(|&vi| along(vi) == 0 && even(vi)) {
                    let pb = surface.vertex(&b, vb);
                    if (pa.x - pb.x).abs() > 1e-4 || (pa.z - pb.z).abs() > 1e-4 {
                        continue;
                    }
                    // Vertices past the grid collapse onto its edge, several to one point.
                    let [sx, sz] = surface.size();
                    let half = [(sx - 1) as f32, (sz - 1) as f32].map(|n| n * spacing / 2.0);
                    if (pa.x - origin.x).abs() >= half[0] - 1e-3
                        || (pa.z - origin.z).abs() >= half[1] - 1e-3
                    {
                        continue;
                    }
                    let (ra, rb) = (surface.rise(&a, va), surface.rise(&b, vb));
                    assert!(
                        (ra - rb).abs() <= 1e-4,
                        "{case}: {:?} beside {:?} at ({}, {}): {ra} vs {rb}",
                        a.cell,
                        b.cell,
                        pa.x,
                        pa.z
                    );
                    joined += u32::from(a.cell[2] != b.cell[2]);
                }
            }
        }
    };
    every_case(|draw, eye, patches, case| {
        let surface = Surface {
            draw,
            ring: None,
            eye,
            patches,
        };
        check(&surface, case);
    });
    every_extended_case(|surface, case| check(surface, case));
    assert!(joined > 0, "no 2:1 edge was checked");
}

/// The far grid's bilinear height at local `(x, z)`, clamped to its edge.
fn bilinear(far: &TerrainFar, x: f32, z: f32) -> f32 {
    let [sx, sz] = far.size();
    let at = |v: f32, side: u32| {
        let c = ((v + (side - 1) as f32 * far.spacing() / 2.0) / far.spacing())
            .clamp(0.0, (side - 1) as f32);
        let i = (c as u32).min(side - 2);
        (i, c - i as f32)
    };
    let ((ix, fx), (iz, fz)) = (at(x, sx), at(z, sz));
    let h = |x: u32, z: u32| far.heights()[(z * sx + x) as usize];
    let near = h(ix, iz) * (1.0 - fx) + h(ix + 1, iz) * fx;
    let next = h(ix, iz + 1) * (1.0 - fx) + h(ix + 1, iz + 1) * fx;
    near * (1.0 - fz) + next * fz
}

#[test]
fn extended_bounds_hold_every_drawn_vertex() {
    every_extended_case(|surface, case| {
        let (_, tree) = surface.ring.expect("ringed");
        for patch in surface.patches {
            let [x, z, level, _] = patch.cell;
            let width = PATCH_QUADS << level;
            let [low, high] = tree.bounds_of(level, [x / width, z / width]);
            for vi in 0..N * N {
                let y = surface.vertex(patch, vi).y;
                assert!(
                    y >= low - 1e-4 && y <= high + 1e-4,
                    "{case}: {y} outside {low}..{high} in patch {:?}",
                    patch.cell
                );
            }
        }
    });
}

#[test]
fn a_terrain_without_a_ring_selects_as_before() {
    every_case(|draw, eye, patches, case| {
        assert!(draw.extended_tree().is_none(), "{case}");
        assert_eq!(
            select(&draw.tree(), Vec3::ZERO, eye, None),
            patches,
            "{case}"
        );
    });
    // A ring leaves the walkable tree, which the shadow maps draw, as it was.
    let plain = draw_of(&grid([130, 7], 1.0), Vec3::ZERO);
    let far = far_of(&plain, RING, FAR_SPACING);
    let ringed = plain.clone().with_far(far).expect("the ring fits");
    for eye in eyes(&plain) {
        assert_eq!(
            select(&ringed.tree(), Vec3::ZERO, eye, None),
            select(&TerrainTree::new(&plain), Vec3::ZERO, eye, None)
        );
    }
}

#[test]
fn terrain_far_design_case_counts() {
    let plain = draw_of(&grid([1025, 1025], 1.0), Vec3::ZERO);
    let far = far_of(&plain, 1000.0, 8.0);
    assert_eq!(far.size(), [379, 379]);
    let draw = plain.with_far(far).expect("the ring fits");
    let tree = draw.extended_tree().expect("ringed");
    assert_eq!(tree.size(), [3025, 3025]);
    for (name, x) in [("centre", 0.0), ("edge", 512.0)] {
        let ix = (x + 512.0) as u32;
        let eye = Vec3::new(x, draw.heights()[(512 * 1025 + ix) as usize] + 2.0, 0.0);
        let patches = select(&tree, Vec3::ZERO, eye, None).len() as u32;
        eprintln!(
            "{name}: {patches} patches, {} vertices, {} triangles",
            patches * N * N,
            patches * PATCH_QUADS * PATCH_QUADS * 2
        );
        assert!(patches < 2000, "{name}: {patches}");
    }
}

#[test]
fn terrain_surface_height_is_the_nearest_level() {
    let origin = Vec3::new(7.0, 3.0, -5.0);
    let size = [21, 13];
    let draw = draw_of(&grid(size, 0.75), origin);
    for node_z in (0..size[1] - 1).step_by(PATCH_QUADS as usize) {
        for node_x in (0..size[0] - 1).step_by(PATCH_QUADS as usize) {
            let patch = TerrainPatchRaw {
                cell: [node_x, node_z, 0, 0],
                morph: [0.0; 4],
                drop: [0.0; 4],
                rise: [0.0; 4],
                rise_coarse: [0.0; 4],
            };
            for vi in 0..N * N {
                let v = vertex(&draw, &patch, Vec3::ZERO, vi);
                let h = draw
                    .surface_height(v.x, v.z)
                    .expect("a vertex is on the ground");
                assert!((h - v.y).abs() <= 1e-4, "{v}: {h}");
            }
        }
    }
    assert_eq!(draw.surface_height(origin.x + 7.6, origin.z), None);
    assert_eq!(draw.surface_height(origin.x, origin.z - 4.6), None);
}

#[test]
fn terrain_surface_height_splits_on_the_collider_diagonal() {
    let draw = TerrainDraw::new(
        [2, 2],
        2.0,
        Vec3::new(0.0, 10.0, 0.0),
        vec![0.0, 1.0, 2.0, 7.0].into(),
        vec![[0.0, 1.0, 0.0]; 4].into(),
        [0.5; 3],
        0.8,
        1,
    )
    .expect("a valid terrain");
    // (0.25, 0.25) of the cell: 0 + 0.25 * 1 + 0.25 * 2.
    assert_eq!(draw.surface_height(-0.5, -0.5), Some(10.75));
    // (0.75, 0.75): 7 + 0.25 * (2 - 7) + 0.25 * (1 - 7).
    assert_eq!(draw.surface_height(0.5, 0.5), Some(14.25));
}

/// First-frame CPU cost of the lazy tree builds at 1025²: `cargo nextest run -p ludion-renderer
/// --release --run-ignored only -E 'test(=terrain::tests::terrain_tree_build_cost)'`.
#[test]
#[ignore = "a timing measurement: run it in release"]
// A measurement, never on the sim path.
#[allow(clippy::disallowed_methods)]
fn terrain_tree_build_cost() {
    fn median_ms(mut run: impl FnMut()) -> f64 {
        let mut times: Vec<f64> = (0..5)
            .map(|_| {
                let start = std::time::Instant::now();
                run();
                start.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        times.sort_by(f64::total_cmp);
        times[2]
    }
    let hills = |x: f32, z: f32| {
        12.0 * (x * 0.05).sin() * (z * 0.04).cos() + 3.0 * (x * 0.31 + z * 0.17).sin()
    };
    let plain = rough([1025, 1025], hills, 31);
    let far = far_of(&plain, 1000.0, 8.0);
    let new = median_ms(|| {
        std::hint::black_box(TerrainTree::new(&plain));
    });
    let extended = median_ms(|| {
        std::hint::black_box(TerrainTree::extended(&plain, &far));
    });
    eprintln!(
        "tree build, 1025^2 at 1 m: new {new:.1} ms, extended (1 km ring at 8 m) {extended:.1} ms"
    );
}
