use std::collections::BTreeMap;
use std::sync::Arc;

use ludion_core::math::glam::{Mat4, Vec3};
use ludion_render_graph::MAX_TEXTURE_DIMENSION_2D;
use ludion_terrain::HeightGrid;

use super::gpu::{PATCH_ATTRIBUTES, TerrainGpu, signed_unit_f16};
use super::mirror::{patch_indices, vertex};
use super::tree::{TerrainPatchRaw, TerrainTree};
use super::{
    PATCH_QUADS, SHADOW_MAX_PATCHES, TerrainDraw, TerrainDrawError, TerrainLayer, TerrainLayerMaps,
    TerrainProjection,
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

/// The cells a patch covers: `[x0, z0, x1, z1]` in points.
fn rect(draw: &TerrainDraw, patch: &TerrainPatchRaw) -> [u32; 4] {
    let [x, z, level, _] = patch.cell;
    let width = PATCH_QUADS << level;
    let [sx, sz] = draw.size();
    [x, z, (x + width).min(sx - 1), (z + width).min(sz - 1)]
}

/// The surface the patches draw, evaluated on the CPU.
struct Surface<'a> {
    draw: &'a TerrainDraw,
    eye: Vec3,
    patches: &'a [TerrainPatchRaw],
}

impl Surface<'_> {
    fn patch_at(&self, x: f32, z: f32) -> &TerrainPatchRaw {
        let [sx, sz] = self.draw.size();
        let spacing = self.draw.spacing();
        let origin = self.draw.origin();
        let at = |ix: u32, side: u32| -((side - 1) as f32 * spacing) / 2.0 + ix as f32 * spacing;
        self.patches
            .iter()
            .find(|patch| {
                let [x0, z0, x1, z1] = rect(self.draw, patch);
                let (x, z) = (x - origin.x, z - origin.z);
                (at(x0, sx)..=at(x1, sx)).contains(&x) && (at(z0, sz)..=at(z1, sz)).contains(&z)
            })
            .expect("the point lies on the terrain")
    }

    /// The drawn height at world `(x, z)`, from the morphed triangle holding it.
    fn height(&self, x: f32, z: f32) -> f32 {
        let patch = self.patch_at(x, z);
        let vertices: Vec<Vec3> = (0..N * N)
            .map(|vi| vertex(self.draw, patch, self.eye, vi))
            .collect();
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

#[test]
fn selection_covers_every_cell_exactly_once() {
    every_case(|draw, _, patches, case| {
        let [sx, sz] = draw.size();
        let mut count = vec![0u8; ((sx - 1) * (sz - 1)) as usize];
        for patch in patches {
            let [x0, z0, x1, z1] = rect(draw, patch);
            for z in z0..z1 {
                for x in x0..x1 {
                    count[(z * (sx - 1) + x) as usize] += 1;
                }
            }
        }
        assert!(count.iter().all(|&c| c == 1), "{case}");
    });
}

/// Every pair of patches sharing an edge segment: `(a, b, axis)`, with `a`'s far side on `axis`
/// (0 = x, 1 = z) touching `b`'s near side.
fn neighbours(
    draw: &TerrainDraw,
    patches: &[TerrainPatchRaw],
) -> Vec<(TerrainPatchRaw, TerrainPatchRaw, usize)> {
    let mut out = Vec::new();
    for a in patches {
        let ra = rect(draw, a);
        for b in patches {
            let rb = rect(draw, b);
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

#[test]
fn neighbouring_patches_differ_by_at_most_one_level() {
    every_case(|draw, _, patches, case| {
        for (a, b, _) in neighbours(draw, patches) {
            assert!(
                a.cell[2].abs_diff(b.cell[2]) <= 1,
                "{case}: {:?} beside {:?}",
                a.cell,
                b.cell
            );
        }
    });
}

#[test]
fn a_finer_edge_lies_on_the_coarser_edge() {
    let mut seams = 0;
    every_case(|draw, eye, patches, case| {
        for (a, b, axis) in neighbours(draw, patches) {
            if a.cell[2] == b.cell[2] {
                continue;
            }
            // `a`'s side is the far one (g = 16), `b`'s the near one (g = 0).
            let side = |patch: &TerrainPatchRaw, at: u32| -> Vec<Vec3> {
                (0..N)
                    .map(|i| {
                        let vi = if axis == 0 { i * N + at } else { at * N + i };
                        vertex(draw, patch, eye, vi)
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
    });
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

#[test]
fn the_nearest_level_is_the_collision_surface() {
    let spacing = 0.75;
    let grid = grid([77, 53], spacing);
    let draw = draw_of(&grid, Vec3::ZERO);
    let tree = TerrainTree::new(&draw);
    let eye = Vec3::new(1.7, 2.0, -0.9);
    let patches = select(&tree, Vec3::ZERO, eye, None);
    let surface = Surface {
        draw: &draw,
        eye,
        patches: &patches,
    };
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
            }];
            let caster = Surface {
                draw: &draw,
                eye: Vec3::ZERO,
                patches: &patches,
            };
            let [x0, z0, x1, z1] = rect(&draw, &patches[0]);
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
    for (a, b, axis) in neighbours(&draw, &patches) {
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
