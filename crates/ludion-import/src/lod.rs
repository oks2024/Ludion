//! Generated mesh LOD levels: meshoptimizer's `simplify` over a base mesh document.

use std::collections::{BTreeMap, BTreeSet};

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::glam::DMat3;
use ludion_scene::{
    MAX_MESH_LODS, MeshDocument, MeshLodRef, MeshSkin, MeshSurfaces, check_lod_level,
};
use meshopt::{SimplifyOptions, VertexDataAdapter, simplify, simplify_sloppy, typed_to_bytes};

use crate::diagnostics::{level_not_reduced, node_matrix_zero_scale};
use crate::skin::{SkinBinding, world, zero_scale_axis};
use crate::{Inputs, LodSpec, MeshArtifact, State, mesh_reference, named};

/// The relative error `simplify` may spend reaching the target (a fraction of the mesh's extent).
/// Recorded here because it shapes every generated level.
pub const SIMPLIFY_TARGET_ERROR: f32 = 1e-2;

/// The relative error the last two passes may spend: loose enough that a coarse level reaches its
/// target on a mesh the bounded passes cannot collapse.
pub const SLOPPY_TARGET_ERROR: f32 = 1.0;

/// Simplifies `base` to about `ratio` of its triangles (`ratio` in (0, 1), exclusive) and returns the
/// level as a document with no `lods`.
///
/// Vertices are welded only where every attribute is bit-identical, so a faceted base without
/// `normals` collapses like a smooth one while a UV or normal seam keeps one vertex per side. The
/// simplifier is handed that indexing: it collapses a seam along itself, and every surviving corner
/// keeps its own side's normal, uv, tangent, emissive, metallic, porosity, roughness, skin weights
/// and bone indices. Four passes are tried in order, each taking over when the one before leaves
/// more than 10% above the target: seam-preserving, then permissive (collapses may cross a seam, so
/// a texture may smear on the triangles beside it), then permissive again at the loose error bound,
/// which still collapses edge by edge, then `simplify_sloppy`, which ignores topology
/// and runs over position-welded vertices, so there every corner takes the attributes of the first
/// base vertex at its position. From each pass's result, a flat triangle is dropped, and so is one
/// that repeats an earlier one, corner positions and winding alike: the two sides of a collapsed seam
/// would otherwise draw twice in one plane.
///
/// A collapse across a seam can leave a triangle whose corners sit in different UV islands, which
/// would sample a stripe across the atlas. Such a triangle is moved whole into the island most of
/// its corners can reach: a corner takes the vertex of that island at its position, or, when the
/// island has none there, keeps its position, normal and skin and takes the uv and tangent of the
/// island's nearest vertex, so the texture stretches locally instead.
/// The level is indexed, its vertices in first-use order. A base without `normals` gives a level
/// without, which the loader computes flat. `joints` are the base's. The result may sit above the
/// target when no pass reaches it. A pass that leaves no triangle is passed over for the one before,
/// and when every pass does, the result is the base: a level is empty only if its base is.
#[must_use]
pub fn simplify_level(base: &MeshDocument, ratio: f64) -> MeshDocument {
    let positions: Vec<f32> = base.positions.iter().map(|&p| p as f32).collect();
    let target = triangle_target(base, ratio);
    let welded = weld_identical(base);
    let at_position = first_at_position(&positions);
    let over = |kept: &[u32]| kept.len() > target + target / 10;

    // The last pass result that draws anything. The next pass runs while this one is over.
    let mut kept = Vec::new();
    let mut keep = |result: Vec<u32>| {
        let drawn = drawable(&result, &at_position);
        if !drawn.is_empty() {
            kept = drawn;
        }
        over(&result)
    };
    match VertexDataAdapter::new(typed_to_bytes(&positions), 12, 0) {
        Ok(adapter) => {
            let pass = |options, error| simplify(&welded, &adapter, target, error, options, None);
            if keep(pass(SimplifyOptions::None, SIMPLIFY_TARGET_ERROR))
                && keep(pass(SimplifyOptions::Permissive, SIMPLIFY_TARGET_ERROR))
                && keep(pass(SimplifyOptions::Permissive, SLOPPY_TARGET_ERROR))
            {
                let shadow: Vec<u32> = base
                    .indices
                    .iter()
                    .map(|&index| at_position[index as usize])
                    .collect();
                keep(simplify_sloppy(
                    &shadow,
                    &adapter,
                    target,
                    SLOPPY_TARGET_ERROR,
                    None,
                ));
            }
        }
        Err(_) => {
            keep(welded);
        }
    }
    if kept.is_empty() {
        return MeshDocument {
            lods: Vec::new(),
            surfaces: None,
            ..base.clone()
        };
    }

    let islands = base
        .uvs
        .as_ref()
        .map(|uvs| Islands::of(base, uvs, &at_position));
    // A level vertex is a pair: the base vertex giving position, normal, scalars and skin, and the
    // one giving uv and tangent.
    let mut slot_of: BTreeMap<[u32; 2], u32> = BTreeMap::new();
    let mut rows: Vec<usize> = Vec::new();
    let mut charts: Vec<usize> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    for tri in kept.chunks_exact(3) {
        let corners = [tri[0], tri[1], tri[2]];
        let pairs = match &islands {
            Some(islands) => islands.in_one_island(corners, &positions),
            None => corners.map(|vertex| [vertex, vertex]),
        };
        for pair in pairs {
            let slot = *slot_of.entry(pair).or_insert_with(|| {
                rows.push(pair[0] as usize);
                charts.push(pair[1] as usize);
                (rows.len() - 1) as u32
            });
            indices.push(slot);
        }
    }

    let gather_f64 = |values: &Option<Vec<f64>>, width: usize| {
        values.as_ref().map(|values| gather(values, &rows, width))
    };
    let gather_chart = |values: &Option<Vec<f64>>, width: usize| {
        values.as_ref().map(|values| gather(values, &charts, width))
    };
    MeshDocument {
        positions: gather(&base.positions, &rows, 3),
        normals: gather_f64(&base.normals, 3),
        uvs: gather_chart(&base.uvs, 2),
        tangents: gather_chart(&base.tangents, 4),
        emissive: gather_f64(&base.emissive, 1),
        metallic: gather_f64(&base.metallic, 1),
        porosity: gather_f64(&base.porosity, 1),
        roughness: gather_f64(&base.roughness, 1),
        skin: base.skin.as_ref().map(|skin| MeshSkin {
            joints: skin.joints.clone(),
            weights: gather(&skin.weights, &rows, 4),
            bone_indices: gather(&skin.bone_indices, &rows, 4),
        }),
        lods: Vec::new(),
        // The caller derives a level's tags with `level_surfaces`; a carried base run would not
        // match the level's triangles.
        surfaces: None,
        indices,
        ..base.clone()
    }
}

/// The triangles of `indices` that draw something: none with two corners at one position, and of
/// those that repeat each other, corner positions and winding alike, the first.
fn drawable(indices: &[u32], at_position: &[u32]) -> Vec<u32> {
    let mut seen: BTreeSet<[u32; 3]> = BTreeSet::new();
    let mut drawn = Vec::new();
    for tri in indices.chunks_exact(3) {
        let mut placed = [0, 1, 2].map(|corner| at_position[tri[corner] as usize]);
        if placed[0] == placed[1] || placed[1] == placed[2] || placed[0] == placed[2] {
            continue;
        }
        let lowest = (0..3).min_by_key(|&corner| placed[corner]).unwrap_or(0);
        placed.rotate_left(lowest);
        if seen.insert(placed) {
            drawn.extend_from_slice(tri);
        }
    }
    drawn
}

/// The UV islands of a base mesh: vertices joined by a triangle, or sharing a position and a uv.
struct Islands {
    /// The island of every base vertex, named by its lowest vertex.
    of_vertex: Vec<u32>,
    /// The base vertices at each position, ascending, under the position's first vertex.
    at: BTreeMap<u32, Vec<u32>>,
    /// The base vertices of each island, ascending.
    members: BTreeMap<u32, Vec<u32>>,
    at_position: Vec<u32>,
}

impl Islands {
    fn of(base: &MeshDocument, uvs: &[f64], at_position: &[u32]) -> Islands {
        let vertex_count = at_position.len();
        let mut parent: Vec<u32> = (0..vertex_count as u32).collect();
        fn root(parent: &mut [u32], mut v: u32) -> u32 {
            while parent[v as usize] != v {
                parent[v as usize] = parent[parent[v as usize] as usize];
                v = parent[v as usize];
            }
            v
        }
        // The lower root wins, so an island is named by its lowest vertex.
        let join = |parent: &mut [u32], a: u32, b: u32| {
            let (a, b) = (root(parent, a), root(parent, b));
            parent[a.max(b) as usize] = a.min(b);
        };
        for tri in base.indices.chunks_exact(3) {
            join(&mut parent, tri[0], tri[1]);
            join(&mut parent, tri[1], tri[2]);
        }
        let mut same_texel: BTreeMap<(u32, [u64; 2]), u32> = BTreeMap::new();
        for v in 0..vertex_count {
            let key = (
                at_position[v],
                [uvs[v * 2].to_bits(), uvs[v * 2 + 1].to_bits()],
            );
            let first = *same_texel.entry(key).or_insert(v as u32);
            join(&mut parent, first, v as u32);
        }
        let of_vertex: Vec<u32> = (0..vertex_count as u32)
            .map(|v| root(&mut parent, v))
            .collect();
        let mut at: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut members: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for v in 0..vertex_count {
            at.entry(at_position[v]).or_default().push(v as u32);
            members.entry(of_vertex[v]).or_default().push(v as u32);
        }
        Islands {
            of_vertex,
            at,
            members,
            at_position: at_position.to_vec(),
        }
    }

    /// The base vertices at `vertex`'s position.
    fn here(&self, vertex: u32) -> &[u32] {
        &self.at[&self.at_position[vertex as usize]]
    }

    /// The triangle's corners as `[position source, uv source]` pairs, all three uv sources in one
    /// island. A triangle already in one island is returned as it is.
    fn in_one_island(&self, corners: [u32; 3], positions: &[f32]) -> [[u32; 2]; 3] {
        let island = |vertex: u32| self.of_vertex[vertex as usize];
        if island(corners[0]) == island(corners[1]) && island(corners[1]) == island(corners[2]) {
            return corners.map(|vertex| [vertex, vertex]);
        }
        // The island reaching the most corners; among equals, the one a corner already sits in,
        // then the lowest.
        let reached = |candidate: u32| {
            corners
                .iter()
                .filter(|&&corner| self.here(corner).iter().any(|&v| island(v) == candidate))
                .count()
        };
        let candidates: BTreeSet<u32> = corners
            .iter()
            .flat_map(|&corner| self.here(corner).iter().map(|&v| island(v)))
            .collect();
        let chosen = candidates
            .into_iter()
            .max_by_key(|&candidate| {
                let kept = corners.iter().any(|&corner| island(corner) == candidate);
                (reached(candidate), kept, std::cmp::Reverse(candidate))
            })
            .unwrap_or_else(|| island(corners[0]));
        corners.map(|corner| {
            if island(corner) == chosen {
                return [corner, corner];
            }
            match self.here(corner).iter().find(|&&v| island(v) == chosen) {
                Some(&twin) => [twin, twin],
                None => [corner, self.nearest(chosen, corner, positions)],
            }
        })
    }

    /// The vertex of `island` closest to `vertex`, the lowest among equals.
    fn nearest(&self, island: u32, vertex: u32, positions: &[f32]) -> u32 {
        let at = |v: u32| &positions[v as usize * 3..v as usize * 3 + 3];
        let target = at(vertex);
        let mut best = (f32::INFINITY, vertex);
        for &member in &self.members[&island] {
            let p = at(member);
            let (dx, dy, dz) = (p[0] - target[0], p[1] - target[1], p[2] - target[2]);
            let distance = dx * dx + dy * dy + dz * dz;
            if distance < best.0 {
                best = (distance, member);
            }
        }
        best.1
    }
}

/// For every vertex, the first vertex at a bit-identical position.
fn first_at_position(positions: &[f32]) -> Vec<u32> {
    let mut first_at: BTreeMap<[u32; 3], u32> = BTreeMap::new();
    positions
        .chunks_exact(3)
        .enumerate()
        .map(|(v, p)| {
            *first_at
                .entry([p[0].to_bits(), p[1].to_bits(), p[2].to_bits()])
                .or_insert(v as u32)
        })
        .collect()
}

/// `base.indices` with every vertex replaced by the first one whose whole attribute row is
/// bit-identical to its own.
fn weld_identical(base: &MeshDocument) -> Vec<u32> {
    let vertex_count = base.positions.len() / 3;
    let mut columns: Vec<(&[f64], usize)> = vec![(&base.positions, 3)];
    for (values, width) in [
        (&base.normals, 3),
        (&base.uvs, 2),
        (&base.tangents, 4),
        (&base.emissive, 1),
        (&base.metallic, 1),
        (&base.porosity, 1),
        (&base.roughness, 1),
    ] {
        if let Some(values) = values {
            columns.push((values, width));
        }
    }
    let mut first_at: BTreeMap<Vec<u64>, u32> = BTreeMap::new();
    let canonical: Vec<u32> = (0..vertex_count)
        .map(|v| {
            let mut key: Vec<u64> = Vec::new();
            for (values, width) in &columns {
                key.extend(
                    values[v * width..(v + 1) * width]
                        .iter()
                        .map(|x| x.to_bits()),
                );
            }
            if let Some(skin) = &base.skin {
                key.extend(skin.weights[v * 4..(v + 1) * 4].iter().map(|x| x.to_bits()));
                key.extend(
                    skin.bone_indices[v * 4..(v + 1) * 4]
                        .iter()
                        .map(|&bone| u64::from(bone)),
                );
            }
            *first_at.entry(key).or_insert(v as u32)
        })
        .collect();
    base.indices
        .iter()
        .map(|&index| canonical[index as usize])
        .collect()
}

/// The `width`-wide rows of `values` at `rows`, in that order.
fn gather<T: Copy>(values: &[T], rows: &[usize], width: usize) -> Vec<T> {
    rows.iter()
        .flat_map(|&row| values[row * width..(row + 1) * width].iter().copied())
        .collect()
}

fn chain_error(detail: impl Into<String>, help: impl Into<String>) -> Diagnostic {
    Diagnostic::new(code::MESH_LOD_CHAIN, detail.into()).with_help(help.into())
}

/// Checks the requested levels: at most [`MAX_MESH_LODS`], each `screen_size` finite, above zero and
/// strictly below the previous one, each `ratio` in (0, 1), and either every level or none carrying
/// a `ratio` (one source per chain).
///
/// # Errors
/// `L1395` naming the first offending level.
pub fn validate_specs(specs: &[LodSpec]) -> Result<(), Diagnostic> {
    if specs.len() > MAX_MESH_LODS {
        return Err(chain_error(
            format!(
                "{} LOD levels requested; a mesh chains at most {MAX_MESH_LODS} coarser levels",
                specs.len()
            ),
            "keep the first three `--lod` / `lod` entries",
        ));
    }
    let mut previous = f64::INFINITY;
    for (index, spec) in specs.iter().enumerate() {
        let n = index + 1;
        if !(spec.screen_size.is_finite() && spec.screen_size > 0.0 && spec.screen_size < previous)
        {
            return Err(chain_error(
                format!(
                    "LOD level {n} has screen size {}; screen sizes must be finite, above zero and \
                     strictly decreasing",
                    spec.screen_size
                ),
                "list the levels from the finest to the coarsest, e.g. `--lod 0.5 --lod 0.25`",
            ));
        }
        previous = spec.screen_size;
        if let Some(ratio) = spec.ratio
            && !(ratio > 0.0 && ratio < 1.0)
        {
            return Err(chain_error(
                format!(
                    "LOD level {n} has ratio {ratio}; a ratio is a fraction of the base's triangles in (0, 1)"
                ),
                "use e.g. `--lod 0.25:0.5` to keep half of the triangles below a quarter of the screen",
            ));
        }
    }
    let with_ratio = specs.iter().filter(|spec| spec.ratio.is_some()).count();
    if with_ratio != 0 && with_ratio != specs.len() {
        return Err(chain_error(
            "some LOD levels carry a ratio and some do not",
            "give every level a ratio (generated levels) or none (thresholds for the glTF's authored `_LOD<n>` nodes)",
        ));
    }
    Ok(())
}

/// Adds a generated level per spec to every mesh in `meshes`, after its base, as
/// `meshes/<base>.lod<n>.mesh.yaml`, and lists them in the base's `lods`. A base with no triangles
/// gets no levels. A level that misses its ratio or repeats the one before is noted in `notes`
/// (`L1247`). `specs` all carry a ratio ([`validate_specs`] and the caller guarantee it).
///
/// # Errors
/// `L1395` if a level's file name is already taken.
pub(crate) fn generate_levels(
    meshes: Vec<MeshArtifact>,
    specs: &[LodSpec],
    notes: &mut Vec<Diagnostic>,
) -> Result<Vec<MeshArtifact>, Vec<Diagnostic>> {
    let ratios: Vec<f64> = specs
        .iter()
        .map(|spec| spec.ratio.expect("generation runs only for ratio specs"))
        .collect();
    let taken: BTreeSet<String> = meshes.iter().map(|mesh| mesh.rel_path.clone()).collect();
    let mut out = Vec::new();
    for mut base in meshes {
        let (dir, stem) = split_path(&base.rel_path);
        let mut levels: Vec<MeshArtifact> = Vec::new();
        if !base.doc.indices.is_empty() {
            for (index, (spec, ratio)) in specs.iter().zip(&ratios).enumerate() {
                let (file, rel_path) = level_names(&dir, &stem, index + 1);
                if taken.contains(&rel_path) {
                    return Err(vec![name_taken(&rel_path)]);
                }
                let mut doc = simplify_level(&base.doc, *ratio);
                doc.name = Some(file.trim_end_matches(".mesh.yaml").to_string());
                let before = levels.last().map_or(&base.doc, |level| &level.doc);
                notes.extend(level_shortfall(&rel_path, &base.doc, before, &doc, *ratio));
                base.doc.lods.push(MeshLodRef {
                    mesh: file,
                    screen_size: spec.screen_size,
                });
                doc.surfaces =
                    level_surfaces(base.doc.surfaces.as_ref().map(|s| &s.names[..]), &doc);
                levels.push(MeshArtifact { rel_path, doc });
            }
        }
        out.push(base);
        out.extend(levels);
    }
    Ok(out)
}

/// The `L1247` for a level that repeats the one before it or keeps more triangles than asked.
fn level_shortfall(
    path: &str,
    base: &MeshDocument,
    before: &MeshDocument,
    level: &MeshDocument,
    ratio: f64,
) -> Option<Diagnostic> {
    let (count, of) = (level.triangle_count(), base.triangle_count());
    if level.indices == before.indices && level.positions == before.positions {
        return Some(level_not_reduced(format!(
            "LOD level `{path}` is the same as the level before it ({count} triangles, ratio {ratio})"
        )));
    }
    let target = triangle_target(base, ratio);
    (level.indices.len() > target + target / 10).then(|| {
        level_not_reduced(format!(
            "LOD level `{path}` keeps {count} of {of} triangles, above its ratio {ratio}"
        ))
    })
}

/// The index count a level at `ratio` aims for.
fn triangle_target(base: &MeshDocument, ratio: f64) -> usize {
    ((ratio * base.indices.len() as f64).round() as usize / 3 * 3).max(3)
}

/// The tags of a document drawn from `names`: one run over all of its triangles, or `None` when it is
/// untagged or has no triangles (a zero-count run is `L1696`).
pub(crate) fn level_surfaces(names: Option<&[String]>, doc: &MeshDocument) -> Option<MeshSurfaces> {
    let names = names?;
    let count = doc.triangle_count();
    (count > 0).then(|| MeshSurfaces {
        names: names.to_vec(),
        runs: vec![[
            u32::try_from(count).expect("a mesh's triangle count fits its u32 indices"),
            0,
        ]],
    })
}

/// `L1396` when an authored level's surface tags differ from its base's.
fn surfaces_mismatch(
    base: Option<&MeshSurfaces>,
    level: Option<&MeshSurfaces>,
    path: &str,
    index: usize,
) -> Option<Diagnostic> {
    let names = |s: Option<&MeshSurfaces>| s.map(|s| s.names.clone());
    let show = |s: &Option<Vec<String>>| {
        s.as_ref()
            .map_or_else(|| "untagged".to_owned(), |n| format!("[{}]", n.join(", ")))
    };
    let (base, level) = (names(base), names(level));
    (base != level).then(|| {
        Diagnostic::new(
            code::MESH_LOD_LEVEL_MISMATCH,
            format!(
                "level {} `{path}` of this mesh differs from the base in `surfaces`: {} against {}",
                index + 1,
                show(&base),
                show(&level)
            ),
        )
        .with_path(format!("/lods/{index}/mesh"))
        .with_help(
            "give the level's material the same `ludion_surface` custom property as the base's, or none on both",
        )
    })
}

fn name_taken(rel_path: &str) -> Diagnostic {
    chain_error(
        format!("the LOD level file `{rel_path}` is already a mesh of this import"),
        "rename the colliding node in the authoring tool",
    )
}

fn split_path(rel_path: &str) -> (String, String) {
    let (dir, file) = rel_path.rsplit_once('/').unwrap_or(("", rel_path));
    (
        dir.to_string(),
        file.trim_end_matches(".mesh.yaml").to_string(),
    )
}

fn level_names(dir: &str, stem: &str, n: usize) -> (String, String) {
    let file = format!("{stem}.lod{n}.mesh.yaml");
    (file.clone(), format!("{dir}/{file}"))
}

/// An authored level's number and the mesh path each of its primitives resolved to.
type LevelPaths = (usize, Vec<Option<String>>);

/// One authored level: glTF node `node` is level `level` (1-based) of the mesh on node `base`.
pub(crate) struct AuthoredLevel {
    pub node: usize,
    pub base: usize,
    pub level: usize,
}

/// Finds the `<stem>_LOD<n>` sibling nodes (`n` in 1..=3) and the node each one is a level of: the
/// node named `<stem>` or `<stem>_LOD0`. Names that merely end in `_LOD<non-number>` are ordinary
/// nodes. Returned sorted by base node, then level.
///
/// # Errors
/// `L1395` for a level with no base, a level or base without a mesh, a level with children, a level
/// above 3, a repeated level, a gap in a base's levels, or a level mesh also worn by another node.
pub(crate) fn authored_levels(nodes: &[gltf::Node]) -> Result<Vec<AuthoredLevel>, Vec<Diagnostic>> {
    let mut found: Vec<(usize, String, usize)> = Vec::new();
    for node in nodes {
        let Some(name) = node.name() else { continue };
        let Some((stem, digits)) = name.rsplit_once("_LOD") else {
            continue;
        };
        let Ok(n) = digits.parse::<usize>() else {
            continue;
        };
        if digits.len() > 1 && digits.starts_with('0') || n == 0 {
            continue;
        }
        if n > MAX_MESH_LODS {
            return Err(vec![chain_error(
                format!(
                    "node `{name}` is LOD level {n}; a mesh chains at most {MAX_MESH_LODS} coarser levels"
                ),
                "merge or drop the coarsest levels in the authoring tool",
            )]);
        }
        found.push((node.index(), stem.to_string(), n));
    }
    let mut levels: Vec<AuthoredLevel> = Vec::new();
    let mut errors = Vec::new();
    for (node_index, stem, n) in &found {
        let node = &nodes[*node_index];
        let label = node.name().unwrap_or_default();
        let base = nodes.iter().find(|candidate| {
            candidate.name() == Some(stem.as_str())
                || candidate
                    .name()
                    .is_some_and(|name| name.strip_prefix(stem.as_str()) == Some("_LOD0"))
        });
        let Some(base) = base else {
            errors.push(chain_error(
                format!("node `{label}` is a LOD level but no node `{stem}` (or `{stem}_LOD0`) exists"),
                "name the finest mesh `<name>` or `<name>_LOD0` beside its `_LOD1` .. `_LOD3` siblings",
            ));
            continue;
        };
        if node.mesh().is_none() || base.mesh().is_none() {
            errors.push(chain_error(
                format!("LOD node `{label}` and its base `{stem}` must both carry a mesh"),
                "give every node of the chain a mesh",
            ));
            continue;
        }
        if node.children().len() > 0 {
            errors.push(chain_error(
                format!("LOD node `{label}` has child nodes, which an import would drop"),
                "move the children under the base node",
            ));
            continue;
        }
        levels.push(AuthoredLevel {
            node: *node_index,
            base: base.index(),
            level: *n,
        });
    }
    levels.sort_by_key(|level| (level.base, level.level));
    let mut chains: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for level in &levels {
        chains.entry(level.base).or_default().push(level.level);
    }
    for (base, wanted) in &chains {
        let expected: Vec<usize> = (1..=wanted.len()).collect();
        if *wanted != expected {
            errors.push(chain_error(
                format!(
                    "the LOD levels of `{}` are {wanted:?}; levels must be 1, 2, 3 in order, with no gap or repeat",
                    nodes[*base].name().unwrap_or_default()
                ),
                "add the missing `_LOD<n>` node or renumber the levels",
            ));
        }
    }
    let mut base_meshes: BTreeMap<usize, usize> = BTreeMap::new();
    for base in chains.keys() {
        let mesh = nodes[*base].mesh().expect("checked above").index();
        if let Some(other) = base_meshes.insert(mesh, *base) {
            errors.push(chain_error(
                format!(
                    "nodes `{}` and `{}` share one mesh but each has its own LOD levels",
                    nodes[other].name().unwrap_or("?"),
                    nodes[*base].name().unwrap_or("?")
                ),
                "give each node with LOD levels its own mesh",
            ));
        }
    }
    let level_meshes: BTreeSet<usize> = levels
        .iter()
        .filter_map(|level| nodes[level.node].mesh().map(|mesh| mesh.index()))
        .collect();
    for node in nodes {
        let is_level = levels.iter().any(|level| level.node == node.index());
        if !is_level
            && let Some(mesh) = node.mesh()
            && level_meshes.contains(&mesh.index())
        {
            errors.push(chain_error(
                format!(
                    "node `{}` wears a mesh that is also a LOD level",
                    node.name().unwrap_or("?")
                ),
                "give each LOD level node its own mesh",
            ));
        }
    }
    if errors.is_empty() {
        Ok(levels)
    } else {
        Err(errors)
    }
}

/// How far a level's world rotation and scale may sit from its base's, relative to the base's.
const LEVEL_TRANSFORM_TOLERANCE: f64 = 1e-4;

/// A level draws with its base's transform, so another rotation or scale would be lost. The
/// position is free: levels are often laid side by side. A skinned mesh takes its joints' transforms.
fn check_level_transform(
    nodes: &[gltf::Node],
    parent_of: &[Option<usize>],
    level: &AuthoredLevel,
) -> Result<(), Vec<Diagnostic>> {
    let (node, base) = (&nodes[level.node], &nodes[level.base]);
    if node.skin().is_some() || base.skin().is_some() {
        return Ok(());
    }
    let linear = |index| DMat3::from_mat4(world(index, nodes, parent_of)).to_cols_array();
    let (own, wanted) = (linear(level.node), linear(level.base));
    let size = wanted.iter().fold(0.0_f64, |max, v| max.max(v.abs()));
    let same = own
        .iter()
        .zip(&wanted)
        .all(|(a, b)| (a - b).abs() <= LEVEL_TRANSFORM_TOLERANCE * size);
    if same {
        return Ok(());
    }
    if let Some(axis) = zero_scale_axis(node) {
        let offender = named("node", node.index(), node.name());
        return Err(vec![node_matrix_zero_scale(&offender, axis)]);
    }
    Err(vec![chain_error(
        format!(
            "LOD node `{}` has another world rotation or scale than its base `{}`, and a level draws with the base's",
            node.name().unwrap_or("?"),
            base.name().unwrap_or("?")
        ),
        "apply the transform on both (Blender: Ctrl+A, Rotation & Scale), then re-export",
    )])
}

/// Imports the mesh of every authored level node and chains them under their bases: each level
/// primitive `i` becomes `meshes/<base primitive i>.lod<n>.mesh.yaml` and is listed in that base
/// document's `lods`. `specs` supply the screen sizes (one per level, no ratios) or, empty,
/// `0.5^n` does.
///
/// # Errors
/// `L1395` for a threshold count that differs from a chain's levels, a level whose primitive count,
/// world rotation or world scale differs from its base's, or a name collision; `L1396` for a level that does not match its base.
pub(crate) fn attach_authored_levels(
    nodes: &[gltf::Node],
    parent_of: &[Option<usize>],
    levels: &[AuthoredLevel],
    bindings: &BTreeMap<usize, SkinBinding>,
    specs: &[LodSpec],
    inputs: &Inputs,
    state: &mut State,
) -> Result<(), Vec<Diagnostic>> {
    // Import each level's primitives first (the shared material path), remembering where they went.
    let mut chains: BTreeMap<usize, Vec<LevelPaths>> = BTreeMap::new();
    for level in levels {
        check_level_transform(nodes, parent_of, level)?;
        let mesh = nodes[level.node]
            .mesh()
            .expect("checked by authored_levels");
        let skin = bindings.get(&mesh.index());
        let mut paths = Vec::new();
        for primitive in mesh.primitives() {
            let reference = mesh_reference(&mesh, &primitive, skin, inputs, state)?;
            paths.push(reference.map(|reference| reference.path));
        }
        chains
            .entry(level.base)
            .or_default()
            .push((level.level, paths));
    }
    for (base, per_level) in chains {
        let base_mesh = nodes[base].mesh().expect("checked by authored_levels");
        let base_label = nodes[base].name().unwrap_or("?").to_string();
        if !specs.is_empty() && specs.len() != per_level.len() {
            return Err(vec![chain_error(
                format!(
                    "`{base_label}` has {} authored LOD levels but {} `--lod` / `lod` thresholds were given",
                    per_level.len(),
                    specs.len()
                ),
                "give one threshold per authored level, or none for the default 0.5^n",
            )]);
        }
        let expected = base_mesh.primitives().len();
        if let Some((level, paths)) = per_level.iter().find(|(_, paths)| paths.len() > expected) {
            return Err(vec![chain_error(
                format!(
                    "LOD level {level} of `{base_label}` has {} primitives, but the base has {expected}",
                    paths.len()
                ),
                "give every level the same primitives (one per material) as the base",
            )]);
        }
        for primitive in base_mesh.primitives() {
            let Some(base_path) = state
                .primitives
                .get(&(base_mesh.index(), primitive.index()))
                .cloned()
                .flatten()
                .map(|reference| reference.path)
            else {
                continue;
            };
            let base_at = state
                .meshes
                .iter()
                .position(|mesh| mesh.rel_path == base_path)
                .expect("a resolved primitive has an artifact");
            let (dir, stem) = split_path(&base_path);
            let mut refs: Vec<MeshLodRef> = Vec::new();
            let mut moved: Vec<MeshArtifact> = Vec::new();
            for (level, paths) in &per_level {
                let Some(Some(level_path)) = paths.get(primitive.index()) else {
                    return Err(vec![chain_error(
                        format!(
                            "LOD level {level} of `{base_label}` has no primitive {} to match the base's",
                            primitive.index()
                        ),
                        "give every level the same primitives (one per material) as the base",
                    )]);
                };
                let from = state
                    .meshes
                    .iter()
                    .position(|mesh| &mesh.rel_path == level_path)
                    .expect("a resolved primitive has an artifact");
                let mut artifact = state.meshes.remove(from);
                let (file, rel_path) = level_names(&dir, &stem, *level);
                artifact.rel_path = rel_path;
                artifact.doc.name = Some(file.trim_end_matches(".mesh.yaml").to_string());
                refs.push(MeshLodRef {
                    mesh: file,
                    screen_size: specs
                        .get(level - 1)
                        .map_or_else(|| 0.5_f64.powi(*level as i32), |spec| spec.screen_size),
                });
                moved.push(artifact);
            }
            for (index, level) in moved.iter().enumerate() {
                if let Some(taken) = state
                    .meshes
                    .iter()
                    .find(|mesh| mesh.rel_path == level.rel_path)
                {
                    return Err(vec![name_taken(&taken.rel_path)]);
                }
                let base_at = state
                    .meshes
                    .iter()
                    .position(|mesh| mesh.rel_path == base_path)
                    .unwrap_or(base_at);
                let base = &mut state.meshes[base_at];
                base.doc.lods.clone_from(&refs);
                let mut found = check_lod_level(&base.doc, &level.doc, index);
                found.extend(surfaces_mismatch(
                    base.doc.surfaces.as_ref(),
                    level.doc.surfaces.as_ref(),
                    &refs[index].mesh,
                    index,
                ));
                if !found.is_empty() {
                    return Err(found);
                }
            }
            state.meshes.extend(moved);
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use ludion_scene::{JointRest, MeshJoint};

    use super::*;

    /// A `n × n` quad grid (2·n² triangles) with every attribute and a two-joint skin whose weights
    /// and indices vary per vertex, with a mild bump so the simplifier has something to keep.
    fn grid(n: usize) -> MeshDocument {
        let side = n + 1;
        let mut positions = Vec::new();
        let mut uvs = Vec::new();
        let mut weights = Vec::new();
        let mut bones = Vec::new();
        for y in 0..side {
            for x in 0..side {
                let (fx, fy) = (x as f64 / n as f64, y as f64 / n as f64);
                positions.extend([fx, fy, 0.05 * (fx * 6.0).sin() * (fy * 5.0).cos()]);
                uvs.extend([fx, fy]);
                weights.extend([1.0 - fx, fx, 0.0, 0.0]);
                bones.extend([0, 1, 0, 0]);
            }
        }
        let mut indices = Vec::new();
        for y in 0..n {
            for x in 0..n {
                let a = (y * side + x) as u32;
                let (b, c, d) = (a + 1, a + side as u32, a + side as u32 + 1);
                indices.extend([a, b, c, b, d, c]);
            }
        }
        let vertices = side * side;
        let joint = |name: &str, parent| MeshJoint {
            name: name.into(),
            parent,
            rest: JointRest {
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
            },
            inverse_bind: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
        };
        MeshDocument {
            name: Some("grid".into()),
            normals: Some((0..vertices).flat_map(|_| [0.0, 0.0, 1.0]).collect()),
            uvs: Some(uvs),
            tangents: Some((0..vertices).flat_map(|_| [1.0, 0.0, 0.0, 1.0]).collect()),
            emissive: Some(vec![0.0; vertices]),
            metallic: Some(vec![0.25; vertices]),
            porosity: Some(vec![0.75; vertices]),
            roughness: Some((0..vertices).map(|v| v as f64 / vertices as f64).collect()),
            skin: Some(MeshSkin {
                joints: vec![joint("root", None), joint("tip", Some(0))],
                weights,
                bone_indices: bones,
            }),
            positions,
            indices,
            ..MeshDocument::default()
        }
    }

    #[test]
    fn a_level_has_fewer_triangles_and_only_in_range_indices() {
        let base = grid(16);
        let level = simplify_level(&base, 0.25);
        let vertices = (level.positions.len() / 3) as u32;
        assert!(level.indices.len() <= base.indices.len() / 2);
        assert!(!level.indices.is_empty() && level.indices.len().is_multiple_of(3));
        assert!(level.indices.iter().all(|&i| i < vertices));
        assert!(level.lods.is_empty());
        ludion_scene::check_mesh(&ludion_scene::emit_mesh(&level)).expect("a valid level");
    }

    /// The grid with every triangle given its own three vertices (a faceted base).
    fn faceted(base: &MeshDocument) -> MeshDocument {
        let rows: Vec<usize> = base.indices.iter().map(|&i| i as usize).collect();
        let skin = base.skin.as_ref().unwrap();
        MeshDocument {
            positions: gather(&base.positions, &rows, 3),
            normals: None,
            uvs: base.uvs.as_ref().map(|v| gather(v, &rows, 2)),
            tangents: base.tangents.as_ref().map(|v| gather(v, &rows, 4)),
            emissive: base.emissive.as_ref().map(|v| gather(v, &rows, 1)),
            metallic: base.metallic.as_ref().map(|v| gather(v, &rows, 1)),
            porosity: base.porosity.as_ref().map(|v| gather(v, &rows, 1)),
            roughness: base.roughness.as_ref().map(|v| gather(v, &rows, 1)),
            skin: Some(MeshSkin {
                joints: skin.joints.clone(),
                weights: gather(&skin.weights, &rows, 4),
                bone_indices: gather(&skin.bone_indices, &rows, 4),
            }),
            indices: (0..rows.len() as u32).collect(),
            ..base.clone()
        }
    }

    #[test]
    fn a_faceted_base_reaches_its_target_and_shares_its_corners() {
        let base = faceted(&grid(16));
        let level = simplify_level(&base, 0.25);
        assert!(level.indices.len() as f64 <= base.indices.len() as f64 * 0.3);
        assert!(!level.indices.is_empty() && level.indices.len().is_multiple_of(3));
        assert!(level.positions.len() / 3 < level.indices.len());
        assert!(level.normals.is_none());
        ludion_scene::check_mesh(&ludion_scene::emit_mesh(&level)).expect("a valid level");
    }

    /// The grid cut into two UV charts along the column `x = n / 2`: the vertices on the cut are
    /// duplicated, and the right-hand chart's uvs are offset by `(2, 0)`.
    fn seamed(n: usize) -> MeshDocument {
        let mut base = grid(n);
        let side = n + 1;
        let cut = n / 2;
        let rows: Vec<usize> = (0..side).map(|y| y * side + cut).collect();
        let first_copy = (base.positions.len() / 3) as u32;
        let skin = base.skin.as_mut().unwrap();
        base.positions
            .extend(gather(&base.positions.clone(), &rows, 3));
        for values in [&mut base.normals, &mut base.uvs, &mut base.tangents] {
            let values = values.as_mut().unwrap();
            let width = values.len() / (side * side);
            values.extend(gather(&values.clone(), &rows, width));
        }
        for values in [
            &mut base.emissive,
            &mut base.metallic,
            &mut base.porosity,
            &mut base.roughness,
        ] {
            let values = values.as_mut().unwrap();
            values.extend(gather(&values.clone(), &rows, 1));
        }
        skin.weights.extend(gather(&skin.weights.clone(), &rows, 4));
        skin.bone_indices
            .extend(gather(&skin.bone_indices.clone(), &rows, 4));
        // Triangles right of the cut take the copies, and the whole right chart moves in uv.
        for tri in base.indices.chunks_exact_mut(3) {
            let right = tri.iter().any(|&i| i as usize % side > cut);
            if right {
                for index in tri {
                    if *index as usize % side == cut {
                        *index = first_copy + (*index as usize / side) as u32;
                    }
                }
            }
        }
        let uvs = base.uvs.as_mut().unwrap();
        for v in 0..uvs.len() / 2 {
            let column = if v < side * side { v % side } else { cut + 1 };
            if column > cut {
                uvs[v * 2] += 2.0;
            }
        }
        base
    }

    #[test]
    fn a_uv_seam_keeps_each_side_in_its_own_chart() {
        let base = seamed(16);
        let level = simplify_level(&base, 0.25);
        assert!(level.indices.len() as f64 <= base.indices.len() as f64 * 0.3);
        let uvs = level.uvs.as_ref().unwrap();
        for tri in level.indices.chunks_exact(3) {
            let right = tri.iter().filter(|&&i| uvs[i as usize * 2] >= 2.0).count();
            assert!(right == 0 || right == 3, "a triangle spans both charts");
        }
        ludion_scene::check_mesh(&ludion_scene::emit_mesh(&level)).expect("a valid level");
    }

    #[test]
    fn a_faceted_base_with_its_own_normal_per_corner_still_reaches_its_target() {
        let mut base = faceted(&grid(16));
        // One distinct normal per triangle, so no two corners at a position weld.
        let normals: Vec<f64> = (0..base.indices.len() / 3)
            .flat_map(|t| [[t as f64 * 1e-3, 0.0, 1.0]; 3])
            .flatten()
            .collect();
        base.normals = Some(normals);
        let level = simplify_level(&base, 0.25);
        assert!(level.indices.len() as f64 <= base.indices.len() as f64 * 0.3);
        assert!(!level.indices.is_empty());
        ludion_scene::check_mesh(&ludion_scene::emit_mesh(&level)).expect("a valid level");
    }

    #[test]
    fn no_level_draws_one_triangle_twice() {
        for ratio in [0.5, 0.25, 0.02] {
            let level = simplify_level(&seamed(16), ratio);
            let mut drawn = BTreeSet::new();
            for tri in level.indices.chunks_exact(3) {
                let mut placed = [0, 1, 2].map(|corner| {
                    let v = tri[corner] as usize;
                    [0, 1, 2].map(|axis| level.positions[v * 3 + axis].to_bits())
                });
                let lowest = (0..3).min_by_key(|&corner| placed[corner]).unwrap();
                placed.rotate_left(lowest);
                assert!(drawn.insert(placed), "ratio {ratio} repeats a triangle");
            }
        }
    }

    #[test]
    fn no_triangle_spans_two_uv_islands_at_any_ratio() {
        for ratio in [0.5, 0.25, 0.1, 0.02] {
            let level = simplify_level(&seamed(16), ratio);
            let uvs = level.uvs.as_ref().unwrap();
            for tri in level.indices.chunks_exact(3) {
                let right = tri.iter().filter(|&&i| uvs[i as usize * 2] >= 2.0).count();
                assert!(
                    right == 0 || right == 3,
                    "ratio {ratio}: a triangle spans both charts"
                );
            }
        }
    }

    #[test]
    fn a_level_never_carries_more_vertices_than_its_base() {
        for base in [grid(16), faceted(&grid(16)), seamed(16)] {
            let level = simplify_level(&base, 0.25);
            assert!(level.positions.len() < base.positions.len());
        }
    }

    #[test]
    fn a_smooth_base_keeps_each_corners_normal() {
        let mut base = grid(16);
        let normals: Vec<f64> = (0..base.positions.len() / 3)
            .flat_map(|v| [v as f64 * 0.01, 0.0, 1.0])
            .collect();
        base.normals = Some(normals.clone());
        let level = simplify_level(&base, 0.25);
        let kept = level.normals.as_ref().expect("a smooth base gives normals");
        assert_eq!(kept.len(), level.positions.len());
        for (v, position) in level.positions.chunks(3).enumerate() {
            let source = (0..base.positions.len() / 3)
                .find(|&s| base.positions[s * 3..s * 3 + 3] == *position)
                .expect("a corner sits at a base position");
            assert_eq!(kept[v * 3..v * 3 + 3], normals[source * 3..source * 3 + 3]);
        }
        ludion_scene::check_mesh(&ludion_scene::emit_mesh(&level)).expect("a valid level");
    }

    #[test]
    fn a_skinned_corner_carries_its_canonical_source_vertexs_data() {
        let base = faceted(&grid(16));
        let level = simplify_level(&base, 0.25);
        let (base_skin, skin) = (base.skin.as_ref().unwrap(), level.skin.as_ref().unwrap());
        assert_eq!(skin.joints, base_skin.joints);
        let (base_uvs, uvs) = (base.uvs.as_ref().unwrap(), level.uvs.as_ref().unwrap());
        for (v, position) in level.positions.chunks(3).enumerate() {
            let source = (0..base.positions.len() / 3)
                .find(|&s| base.positions[s * 3..s * 3 + 3] == *position)
                .expect("a corner sits at a base position");
            assert_eq!(
                skin.weights[v * 4..v * 4 + 4],
                base_skin.weights[source * 4..source * 4 + 4]
            );
            assert_eq!(
                skin.bone_indices[v * 4..v * 4 + 4],
                base_skin.bone_indices[source * 4..source * 4 + 4]
            );
            assert_eq!(uvs[v * 2..v * 2 + 2], base_uvs[source * 2..source * 2 + 2]);
        }
    }

    #[test]
    fn a_level_keeps_the_authored_porosity_one_value_per_corner() {
        let base = faceted(&grid(16));
        let level = simplify_level(&base, 0.25);
        let porosity = level.porosity.as_ref().expect("porosity gathered");
        assert_eq!(porosity.len(), level.positions.len() / 3);
        assert!(porosity.iter().all(|&p| p == 0.75));
        ludion_scene::check_mesh(&ludion_scene::emit_mesh(&level)).expect("a valid level");
    }

    #[test]
    fn the_sloppy_fallback_reaches_a_target_the_plain_pass_cannot() {
        let base = faceted(&grid(16));
        let level = simplify_level(&base, 0.02);
        let target = (0.02 * base.indices.len() as f64) as usize;
        assert!(level.indices.len() <= target + target / 10 + 3 * 4);
    }

    #[test]
    fn a_base_without_triangles_gets_no_levels_and_the_others_still_do() {
        let empty = MeshDocument {
            positions: vec![0.0; 3],
            ..MeshDocument::default()
        };
        let artifact = |path: &str, doc: MeshDocument| MeshArtifact {
            rel_path: path.into(),
            doc,
        };
        let specs = [LodSpec {
            screen_size: 0.25,
            ratio: Some(0.5),
        }];
        let out = generate_levels(
            vec![
                artifact("meshes/a.mesh.yaml", empty),
                artifact("meshes/b.mesh.yaml", grid(8)),
            ],
            &specs,
            &mut Vec::new(),
        )
        .unwrap();
        let paths: Vec<&str> = out.iter().map(|m| m.rel_path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "meshes/a.mesh.yaml",
                "meshes/b.mesh.yaml",
                "meshes/b.lod1.mesh.yaml"
            ]
        );
        assert!(out[0].doc.lods.is_empty());
        assert_eq!(out[1].doc.lods.len(), 1);
    }

    #[test]
    fn two_runs_emit_identical_bytes() {
        let base = grid(16);
        let emit = || ludion_scene::emit_mesh(&simplify_level(&base, 0.1));
        assert_eq!(emit(), emit());
    }
}
