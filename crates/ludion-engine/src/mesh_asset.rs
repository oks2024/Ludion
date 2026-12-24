//! Loading a `Mesh.shape: asset` document into renderer-ready [`MeshData`].
//!
//! A mesh asset is a strict-YAML `meshes/*.mesh.yaml` document ([`ludion_scene::check_mesh`]).
//! This module is the engine-side seam that turns one into the plain vertex data the renderer
//! consumes: read the bytes ([`ludion_assets`]), parse + validate ([`ludion_scene`]), then narrow
//! `f64`→`f32` and — when the document omits `normals` — compute **faceted** normals as a pure
//! function of positions + indices. The renderer never sees YAML; `ludion-scene` never sees a wgpu
//! type; both invariants hold because the decode lives here, engine-side.
//!
//! The texture maps a document references are the one part that needs the filesystem, so they are
//! [`load`]'s half, not [`decode`]'s: a document alone cannot say what its PNGs contain.

use std::sync::Arc;

use ludion_assets::cooked::ColorSpace;
use ludion_core::codes::code;
use ludion_core::collections::StableMap;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::glam::{DMat4, DQuat, DVec3, Mat4, Quat, Vec3};
use ludion_renderer::{
    DEFAULT_POROSITY, MapImage, MeshData, MeshLod, MeshTexture, MeshTextures, SkinJoint,
    TextureImage, TextureWrap,
};
use ludion_scene::{AlphaMode, MeshDocument, MeshSkin, TextureRef};

use crate::asset_cache::{SourceFiles, fold_source_hashes};

/// The tangent frame `(+X, handedness +1)` a vertex wears when the document authors none, mirroring
/// the renderer's own default.
const DEFAULT_TANGENT: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

/// The skin weights `(1, 0, 0, 0)` an unskinned vertex wears, mirroring the renderer's own default.
const DEFAULT_WEIGHTS: [f32; 4] = [1.0, 0.0, 0.0, 0.0];

/// The bone indices `(0, 0, 0, 0)` an unskinned vertex wears, mirroring the renderer's own default.
const DEFAULT_BONES: [u32; 4] = [0, 0, 0, 0];

/// Reads, validates, and decodes the mesh document at `root`/`rel` into [`MeshData`].
///
/// # Errors
/// - `L1101` if the file, or one of its texture PNGs, cannot be read.
/// - `L1102` if a texture PNG is not decodable.
/// - `L1110` if the bytes are not valid UTF-8 text, or the document is structurally malformed.
/// - `L1111` if the document's vertex/index data is inconsistent.
///
/// All diagnostics carry a JSON Pointer into the *mesh document*; the caller ([`extract`](crate::extract))
/// re-points them at the referencing `Mesh` component.
pub(crate) fn load(
    root: ludion_assets::AssetRoot<'_>,
    rel: &str,
) -> Result<MeshData, Vec<Diagnostic>> {
    let (doc, hash) = read_document(root, rel)?;
    let levels = read_levels(root, rel, &doc)?;
    // One decode per path whatever the roles asking for it.
    let mut decoded: StableMap<String, Arc<TextureImage>> = StableMap::new();
    assemble(rel, &doc, hash, &levels, &mut |path, _, _| {
        let path = path.to_string();
        if !decoded.contains_key(&path) {
            decoded.insert(path.clone(), decode_map(root, &path)?);
        }
        let image = Arc::clone(decoded.get(&path).expect("just decoded"));
        let source_hash = image.hash;
        Ok((MapImage::Source(image), source_hash))
    })
    .map(|(data, _)| data)
}

/// The `L1860` of the mesh at `rel` and of each of its levels that no GPU buffer holds.
pub(crate) fn over_limit(rel: &str, doc: &MeshDocument, levels: &[LevelSource]) -> Vec<Diagnostic> {
    let base = (format!("`{rel}`"), doc);
    let coarser = levels.iter().enumerate().map(|(index, level)| {
        let subject = format!("level {} of `{rel}` (`{}`)", index + 1, level.rel);
        (subject, &level.doc)
    });
    std::iter::once(base)
        .chain(coarser)
        .filter_map(|(subject, doc)| {
            let vertices = (doc.positions.len() / 3) as u64;
            crate::mesh_limit::check(&subject, vertices, doc.indices.len() as u64).err()
        })
        .collect()
}

/// A mesh read to be drawn: [`read_document`] and [`read_levels`], refused if [`over_limit`]. [`load`]
/// stays unchecked, as what it serves never reaches the GPU.
///
/// # Errors
/// [`read_document`]'s, [`read_levels`]'s, and `L1860`.
pub(crate) fn read_drawn(
    root: ludion_assets::AssetRoot<'_>,
    rel: &str,
) -> Result<(MeshDocument, u64, Vec<LevelSource>), Vec<Diagnostic>> {
    let (doc, hash) = read_document(root, rel)?;
    let levels = read_levels(root, rel, &doc)?;
    let oversize = over_limit(rel, &doc, &levels);
    if oversize.is_empty() {
        Ok((doc, hash, levels))
    } else {
        Err(oversize)
    }
}

/// Resolves one mesh map, by its resolved project-relative path and colour role, to its image and
/// the content hash of the PNG file it came from (the image's own identity is the cook key for a
/// cooked map). The third argument is the `alpha_mode: mask` cutoff, set on the base-colour map only:
/// a cooked copy is keyed by it.
pub(crate) type MapResolver<'a> =
    dyn FnMut(&str, ColorSpace, Option<f32>) -> Result<(MapImage, u64), Diagnostic> + 'a;

/// One coarser level of a mesh's chain, read and checked against its base but not yet decoded.
pub(crate) struct LevelSource {
    /// The level document's `root`-relative path.
    pub(crate) rel: String,
    pub(crate) doc: MeshDocument,
    pub(crate) hash: u64,
    pub(crate) screen_size: f32,
}

/// Reads every level `doc` (the mesh at `rel`) chains, resolving each path against `rel`'s directory
/// as a texture path is, and checks it against `doc` ([`ludion_scene::check_lod_level`]). Empty
/// for a mesh without `lods`.
///
/// # Errors
/// Every level's failure, re-pointed at `/lods/N/mesh` and naming the level: the read errors
/// (`L1101`, `L1110`, `L1111`) of its file, `L1395` for a level that chains further, `L1396`
/// for one that does not match its base.
pub(crate) fn read_levels(
    root: ludion_assets::AssetRoot<'_>,
    rel: &str,
    doc: &MeshDocument,
) -> Result<Vec<LevelSource>, Vec<Diagnostic>> {
    let mut levels = Vec::with_capacity(doc.lods.len());
    let mut errors = Vec::new();
    for (index, lod) in doc.lods.iter().enumerate() {
        let level_rel = ludion_core::paths::sibling(rel, &lod.mesh);
        let pointer = format!("/lods/{index}/mesh");
        match read_document(root, &level_rel) {
            Ok((level, hash)) => {
                let found = ludion_scene::check_lod_level(doc, &level, index);
                if found.is_empty() {
                    levels.push(LevelSource {
                        rel: level_rel,
                        doc: level,
                        hash,
                        screen_size: lod.screen_size as f32,
                    });
                } else {
                    errors.extend(found);
                }
            }
            Err(faults) => errors.extend(faults.into_iter().map(|mut fault| {
                fault.message = format!(
                    "level {} of `{rel}` (`{level_rel}`): {}",
                    index + 1,
                    fault.message
                );
                fault.with_path(pointer.clone())
            })),
        }
    }
    if errors.is_empty() {
        Ok(levels)
    } else {
        Err(errors)
    }
}

/// Builds a document's [`MeshData`] — [`decode`], its texture maps bound through `resolve`, and the
/// map identities folded into [`MeshData::hash`] so an edited PNG, or a switch between a map and its
/// cooked copy, re-keys the GPU mesh (and its material bind group) even when the document is
/// untouched — and **every file it read** with its content hash: the mesh document first, then each
/// distinct texture PNG, as `root`-relative paths. That list is the mesh's reload dependency set
/// ([`crate::asset_cache`]).
///
/// `levels` are the chain's coarser levels ([`read_levels`]), each built the same way and attached as
/// [`MeshData::lods`]; their files join the dependency set and their hashes the base's, so an edit to
/// a level re-keys the base.
pub(crate) fn assemble(
    rel: &str,
    doc: &MeshDocument,
    doc_hash: u64,
    levels: &[LevelSource],
    resolve: &mut MapResolver<'_>,
) -> Result<(MeshData, SourceFiles), Vec<Diagnostic>> {
    let (mut data, mut sources) = assemble_one(rel, doc, doc_hash, resolve)?;
    if levels.is_empty() {
        return Ok((data, sources));
    }
    let mut hashes = Vec::with_capacity(levels.len());
    for level in levels {
        let (built, files) = assemble_one(&level.rel, &level.doc, level.hash, resolve)?;
        hashes.push(built.hash);
        for file in files {
            if !sources.contains(&file) {
                sources.push(file);
            }
        }
        data.lods.push(MeshLod {
            mesh: Arc::new(built),
            screen_size: level.screen_size,
        });
    }
    data.hash = fold_source_hashes(data.hash, &hashes);
    Ok((data, sources))
}

/// [`assemble`] for one document, without its chain.
fn assemble_one(
    rel: &str,
    doc: &MeshDocument,
    doc_hash: u64,
    resolve: &mut MapResolver<'_>,
) -> Result<(MeshData, SourceFiles), Vec<Diagnostic>> {
    let mut data = decode(doc, doc_hash);
    let (textures, files, identities) = bind_textures(rel, doc, resolve)?;
    data.base_color_mean = textures
        .as_ref()
        .and_then(|set| set.base_color.as_ref())
        .map_or([1.0; 4], |map| map.image.mean());
    data.textures = textures;
    data.hash = fold_source_hashes(doc_hash, &identities);
    let sources = std::iter::once((rel.to_string(), doc_hash))
        .chain(files)
        .collect();
    Ok((data, sources))
}

/// Decodes the PNG at `root`/`resolved` as a mesh map.
///
/// Mesh maps are never premultiplied: the sprite path's premultiply is a blending convention, and a
/// metallic-roughness or normal map has no alpha to weight by.
///
/// # Errors
/// `L1101`/`L1102` if the file cannot be read or decoded.
pub(crate) fn decode_map(
    root: ludion_assets::AssetRoot<'_>,
    resolved: &str,
) -> Result<Arc<TextureImage>, Diagnostic> {
    map_from_bytes(&ludion_assets::load_bytes(root, resolved)?, resolved)
}

/// [`decode_map`] over PNG bytes already read; `label` names the file in a decode diagnostic.
pub(crate) fn map_from_bytes(
    bytes: &ludion_assets::AssetBytes,
    label: &str,
) -> Result<Arc<TextureImage>, Diagnostic> {
    let (width, height, rgba) = ludion_assets::decode_png(&bytes.bytes, label)?;
    let mean = ludion_assets::srgb_mean(&rgba);
    Ok(Arc::new(TextureImage {
        width,
        height,
        rgba,
        hash: bytes.hash,
        // A mesh map is sampled trilinear whatever this says; linear is the honest value.
        filter_linear: true,
        premultiplied_on_load: false,
        mean,
    }))
}

/// The distinct `(resolved map path, colour role, mask cutoff)` triples `doc` (the mesh at `rel`)
/// references, in slot order.
pub(crate) fn map_paths(rel: &str, doc: &MeshDocument) -> Vec<(String, ColorSpace, Option<f32>)> {
    let mut paths: Vec<(String, ColorSpace, Option<f32>)> = Vec::new();
    for (_, reference, space, cutoff) in texture_slots(doc) {
        let Some(reference) = reference else {
            continue;
        };
        let resolved = (
            ludion_core::paths::sibling(rel, &reference.path),
            space,
            cutoff,
        );
        if !paths.contains(&resolved) {
            paths.push(resolved);
        }
    }
    paths
}

/// Reads and validates the mesh document at `root`/`rel`, returning it with its bytes' content hash.
pub(crate) fn read_document(
    root: ludion_assets::AssetRoot<'_>,
    rel: &str,
) -> Result<(MeshDocument, u64), Vec<Diagnostic>> {
    with_mesh_source(root, rel, ludion_scene::check_mesh)
}

/// Loads `root`/`rel`, decodes it as UTF-8 and hands the text to `read` without copying it, returning
/// what `read` made with the bytes' content hash.
pub(crate) fn with_mesh_source<T>(
    root: ludion_assets::AssetRoot<'_>,
    rel: &str,
    read: impl FnOnce(&str) -> Result<T, Vec<Diagnostic>>,
) -> Result<(T, u64), Vec<Diagnostic>> {
    let bytes = ludion_assets::load_bytes(root, rel).map_err(|diagnostic| vec![diagnostic])?;
    let source = std::str::from_utf8(&bytes.bytes).map_err(|_| {
        vec![
            Diagnostic::new(
                code::MESH_DOCUMENT_STRUCTURE,
                format!("mesh asset `{rel}` is not valid UTF-8 text"),
            )
            .with_help("a mesh document is a strict-YAML text file (`meshes/*.mesh.yaml`)"),
        ]
    })?;
    Ok((read(source)?, bytes.hash))
}

/// The five texture slots in the document's canonical order, each paired with its own JSON Pointer
/// and its colour role: colour (base colour, emissive) is sRGB, a measurement linear — the split
/// the renderer's `material_maps` samples with. The last element is the mask cutoff, set on the
/// base-colour slot only.
#[allow(clippy::type_complexity)]
fn texture_slots(
    doc: &MeshDocument,
) -> [(&'static str, Option<&TextureRef>, ColorSpace, Option<f32>); 5] {
    let maps = &doc.textures;
    let cutoff = mask_cutoff(doc);
    [
        (
            "/base_color_texture",
            maps.base_color.as_ref(),
            ColorSpace::Srgb,
            cutoff,
        ),
        (
            "/metallic_roughness_texture",
            maps.metallic_roughness.as_ref(),
            ColorSpace::Linear,
            None,
        ),
        (
            "/normal_texture",
            maps.normal.as_ref(),
            ColorSpace::Linear,
            None,
        ),
        (
            "/occlusion_texture",
            maps.occlusion.as_ref(),
            ColorSpace::Linear,
            None,
        ),
        (
            "/emissive_texture",
            maps.emissive.as_ref(),
            ColorSpace::Srgb,
            None,
        ),
    ]
}

/// The document's `alpha_mode: mask` cutoff, `None` for an opaque mesh.
fn mask_cutoff(doc: &MeshDocument) -> Option<f32> {
    match doc.alpha_mode {
        AlphaMode::Mask { cutoff } => Some(cutoff as f32),
        AlphaMode::Opaque | AlphaMode::Blend => None,
    }
}

/// Binds the PNG behind every texture map `doc`, the mesh at `rel`, references — each fetched through
/// `resolve` — as the renderer's [`MeshTextures`]. `None` when the document references no map and no mask —
/// the renderer's signal to take the untextured arithmetic exactly. A map-less `mask` mesh still
/// binds a set (every map `None`), since the cutoff rides it.
///
/// A reference's `path` resolves **relative to the mesh document's own directory** — the rule a
/// sculpt part's `path` and an assembly's `file:` parts follow — through the same
/// [`ludion_assets`] seam a scene's loose `texture:` PNG takes from its content root. Each distinct
/// path is asked for once however many slots name it, and the slots that name it share one `Arc`.
///
/// Also returns the files it read — one `(resolved path, PNG content hash)` per distinct authored
/// path, in slot order — for the caller's dependency list, and the identity of each distinct
/// `(path, image)` in slot order (the PNG hash for a source map, the cook key for a cooked one) for
/// the hash fold.
///
/// # Errors
/// `L1101`/`L1102` for a map that cannot be read or decoded — **every** failing map, not just the
/// first, each re-pointed at its own document key so the author sees the whole list in one pass.
#[allow(clippy::type_complexity)]
fn bind_textures(
    rel: &str,
    doc: &MeshDocument,
    resolve: &mut MapResolver<'_>,
) -> Result<(Option<MeshTextures>, SourceFiles, Vec<u64>), Vec<Diagnostic>> {
    let maps = &doc.textures;
    let slots = texture_slots(doc);
    let alpha_cutoff = mask_cutoff(doc);
    if slots.iter().all(|(_, reference, ..)| reference.is_none()) {
        let set = alpha_cutoff.map(|cutoff| MeshTextures {
            base_color: None,
            metallic_roughness: None,
            normal: None,
            occlusion: None,
            emissive: None,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            alpha_cutoff: Some(cutoff),
        });
        return Ok((set, Vec::new(), Vec::new()));
    }

    // Keyed by the authored path and role: `None` records a map already reported as failing, so a
    // second slot naming it neither re-reads it nor duplicates its diagnostic.
    let mut images: StableMap<(String, ColorSpace, Option<u32>), Option<MapImage>> =
        StableMap::new();
    let mut errors = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    let mut files: SourceFiles = Vec::new();
    let mut identities: Vec<(String, u64)> = Vec::new();
    let mut resolved: [Option<MeshTexture>; 5] = Default::default();
    for (index, (key, reference, space, cutoff)) in slots.iter().enumerate() {
        let Some(reference) = reference else {
            continue;
        };
        let image_key = (reference.path.clone(), *space, cutoff.map(f32::to_bits));
        if !images.contains_key(&image_key) {
            let resolved_path = ludion_core::paths::sibling(rel, &reference.path);
            let image = if failed.contains(&resolved_path) {
                None
            } else {
                match resolve(&resolved_path, *space, *cutoff) {
                    Ok((image, source_hash)) => {
                        if !files.iter().any(|(path, _)| *path == resolved_path) {
                            files.push((resolved_path.clone(), source_hash));
                        }
                        let identity = (resolved_path, image.identity());
                        if !identities.contains(&identity) {
                            identities.push(identity);
                        }
                        Some(image)
                    }
                    Err(diagnostic) => {
                        errors.push(diagnostic.with_path(*key));
                        failed.push(resolved_path);
                        None
                    }
                }
            };
            images.insert(image_key.clone(), image);
        }
        resolved[index] = images
            .get(&image_key)
            .and_then(Option::as_ref)
            .map(|image| MeshTexture {
                image: image.clone(),
                wrap: wrap(reference.wrap),
            });
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let identities = identities
        .into_iter()
        .map(|(_, identity)| identity)
        .collect();

    let [base_color, metallic_roughness, normal, occlusion, emissive] = resolved;
    let textures = MeshTextures {
        base_color,
        metallic_roughness,
        normal,
        occlusion,
        emissive,
        // glTF's per-map scalars ride the set, not the map: the identity `1` when the map is absent.
        normal_scale: maps.normal.as_ref().map_or(1.0, |r| r.factor as f32),
        occlusion_strength: maps.occlusion.as_ref().map_or(1.0, |r| r.factor as f32),
        alpha_cutoff,
    };
    Ok((Some(textures), files, identities))
}

/// Maps a document's sampler wrap mode to the renderer's — the same three glTF modes, 1:1.
fn wrap(mode: ludion_scene::TextureWrap) -> TextureWrap {
    match mode {
        ludion_scene::TextureWrap::Repeat => TextureWrap::Repeat,
        ludion_scene::TextureWrap::Clamp => TextureWrap::Clamp,
        ludion_scene::TextureWrap::Mirror => TextureWrap::Mirror,
    }
}

/// Narrows a validated [`MeshDocument`] to renderer [`MeshData`], computing faceted normals when the
/// document carries none. `hash` is the source bytes' content hash (the GPU mesh-cache key).
///
/// Pure: `textures` stays `None`, since binding a map means reading a PNG — [`load`] fills it.
pub(crate) fn decode(doc: &MeshDocument, hash: u64) -> MeshData {
    let positions: Vec<f32> = doc.positions.iter().map(|&p| p as f32).collect();
    let indices = doc.indices.clone();
    let normals = match &doc.normals {
        Some(normals) => normals.iter().map(|&n| n as f32).collect(),
        None => compute_faceted_normals(&positions, &indices),
    };
    // Asset meshes carry no per-vertex color: fill opaque white so `vertex_color × instance_color`
    // is exactly the instance color (`Mesh.color`) — the whole point of the one-pipeline layout.
    let vertex_count = positions.len() / 3;
    let colors = vec![1.0_f32; vertex_count * 4];
    // Per-vertex material: authored channels narrow f64→f32, unauthored channels take the default
    // material. `authored_material` is set iff the document authors any of the four lists
    // (`porosity` included) — the extract-time selector between these values and the `Mesh`
    // component's fields.
    let authored_material = doc.roughness.is_some()
        || doc.metallic.is_some()
        || doc.emissive.is_some()
        || doc.porosity.is_some();
    let channel = |list: &Option<Vec<f64>>, v: usize, default: f32| {
        list.as_ref().map_or(default, |values| values[v] as f32)
    };
    let mut materials = Vec::with_capacity(vertex_count * 3);
    for v in 0..vertex_count {
        materials.push(channel(&doc.roughness, v, 1.0));
        materials.push(channel(&doc.metallic, v, 0.0));
        materials.push(channel(&doc.emissive, v, 0.0));
    }
    let porosity: Vec<f32> = (0..vertex_count)
        .map(|v| channel(&doc.porosity, v, DEFAULT_POROSITY))
        .collect();
    // Texture coordinates narrow f64→f32 when authored; a document with none fills `(0, 0)`.
    let uvs: Vec<f32> = match &doc.uvs {
        Some(uvs) => uvs.iter().map(|&uv| uv as f32).collect(),
        None => vec![0.0; vertex_count * 2],
    };
    // A tangent frame is imported, never derived here: glTF carries the one the authoring tool
    // built, and a normal map is only meaningful against that frame. A document with none takes the
    // default.
    let tangents: Vec<f32> = match &doc.tangents {
        Some(tangents) => tangents.iter().map(|&t| t as f32).collect(),
        None => DEFAULT_TANGENT.repeat(vertex_count),
    };
    // A skin's weights/indices are imported, never derived: they come from the authoring tool's
    // rig. A document with none takes the unskinned default.
    let (weights, bone_indices, skin_joints): (Vec<f32>, Vec<u32>, Vec<SkinJoint>) = match &doc.skin
    {
        Some(skin) => (
            skin.weights.iter().map(|&w| w as f32).collect(),
            skin.bone_indices.clone(),
            decode_skin_joints(skin),
        ),
        None => (
            DEFAULT_WEIGHTS.repeat(vertex_count),
            DEFAULT_BONES.repeat(vertex_count),
            Vec::new(),
        ),
    };
    MeshData {
        positions,
        normals,
        colors,
        materials,
        porosity,
        uvs,
        tangents,
        weights,
        bone_indices,
        skin_joints,
        textures: None,
        authored_material,
        base_color_mean: [1.0; 4],
        rim: doc.rim.as_ref().map(crate::extract::doc_rim_lane),
        blend: doc.alpha_mode == AlphaMode::Blend,
        double_sided: doc.double_sided,
        indices,
        hash,
        lods: Vec::new(),
    }
}

/// Narrows a [`MeshSkin`]'s joints to renderer [`SkinJoint`]s: `rest_local` is each joint's own bind
/// TRS (mirrors [`MeshSkin::rest_model_matrices`]'s per-joint `local`, narrowed here instead of
/// composed with a parent), `rest` is [`MeshSkin::rest_palette`] (`rest_model × inverse_bind`,
/// already `f64`-composed).
pub(crate) fn decode_skin_joints(skin: &MeshSkin) -> Vec<SkinJoint> {
    let narrow = |m: [f64; 16]| Mat4::from_cols_array(&m.map(|v| v as f32));
    skin.joints
        .iter()
        .zip(
            skin.rest_palette()
                .expect("a validated skin is parent-first"),
        )
        .map(|(joint, rest)| {
            let rest_local = DMat4::from_scale_rotation_translation(
                DVec3::from_array(joint.rest.scale),
                DQuat::from_array(joint.rest.rotation),
                DVec3::from_array(joint.rest.translation),
            );
            SkinJoint {
                name: joint.name.clone(),
                parent: joint.parent,
                rest_local: narrow(rest_local.to_cols_array()),
                rest_translation: Vec3::from_array(joint.rest.translation.map(|v| v as f32)),
                rest_rotation: Quat::from_array(joint.rest.rotation.map(|v| v as f32)),
                rest_scale: Vec3::from_array(joint.rest.scale.map(|v| v as f32)),
                inverse_bind: narrow(joint.inverse_bind),
                rest: narrow(rest),
            }
        })
        .collect()
}

/// Computes flat faceted normals for an indexed triangle mesh — a pure function of `positions`
/// (3 floats per vertex) and `indices` (a triangle list).
///
/// Each triangle's area-weighted geometric normal is accumulated into its three vertices, then each
/// vertex normal is normalized. For faceted low-poly content (vertices duplicated per face, the way
/// the built-in primitives and hand-authored crystal meshes are wound) every vertex belongs to a
/// single face, so its normal is exactly that face's normal. Deterministic:
/// the accumulation order is index order, and every op is plain `f32` arithmetic.
///
/// Assumes already-validated input (`positions.len()` a multiple of 3, indices in range) — the
/// caller runs [`ludion_scene::check_mesh`] first.
pub(crate) fn compute_faceted_normals(positions: &[f32], indices: &[u32]) -> Vec<f32> {
    let vertex_count = positions.len() / 3;
    let point = |i: u32| {
        let base = i as usize * 3;
        Vec3::new(positions[base], positions[base + 1], positions[base + 2])
    };

    let mut accum = vec![Vec3::ZERO; vertex_count];
    for tri in indices.chunks_exact(3) {
        let (a, b, c) = (point(tri[0]), point(tri[1]), point(tri[2]));
        let face = (b - a).cross(c - a); // area-weighted (un-normalized) face normal
        for &index in tri {
            accum[index as usize] += face;
        }
    }

    let mut normals = vec![0.0_f32; positions.len()];
    for (vertex, n) in accum.iter().enumerate() {
        let unit = n.normalize_or_zero();
        normals[vertex * 3] = unit.x;
        normals[vertex * 3 + 1] = unit.y;
        normals[vertex * 3 + 2] = unit.z;
    }
    normals
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A single CCW triangle in the XY plane has a +Z faceted normal on all three vertices.
    #[test]
    fn single_triangle_normal_is_the_face_normal() {
        let positions = vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let indices = vec![0, 1, 2];
        let normals = compute_faceted_normals(&positions, &indices);
        assert_eq!(normals, vec![0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
    }

    /// Winding flips the normal: a CW triangle points −Z.
    #[test]
    fn winding_flips_the_normal() {
        let positions = vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0];
        let indices = vec![0, 1, 2];
        let normals = compute_faceted_normals(&positions, &indices);
        assert_eq!(&normals[0..3], &[0.0, 0.0, -1.0]);
    }

    /// A vertex shared by two coplanar faces keeps the shared plane's normal, and every normal is
    /// unit length. Faceted content that duplicates vertices per face never hits this averaging path.
    #[test]
    fn shared_vertices_average_and_stay_unit_length() {
        // A quad in the XY plane as two triangles sharing an edge — all faces face +Z.
        let positions = vec![
            0.0, 0.0, 0.0, // 0
            1.0, 0.0, 0.0, // 1
            1.0, 1.0, 0.0, // 2
            0.0, 1.0, 0.0, // 3
        ];
        let indices = vec![0, 1, 2, 0, 2, 3];
        let normals = compute_faceted_normals(&positions, &indices);
        for chunk in normals.chunks_exact(3) {
            let n = Vec3::new(chunk[0], chunk[1], chunk[2]);
            assert!((n.length() - 1.0).abs() < 1e-6, "normals are unit length");
            assert!(
                (n.z - 1.0).abs() < 1e-6,
                "coplanar faces keep the +Z normal"
            );
        }
    }

    /// `decode` narrows f64→f32 and fills normals from the pure function when the document has none.
    #[test]
    fn decode_computes_normals_when_absent() {
        let doc = MeshDocument {
            positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            normals: None,
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        let data = decode(&doc, 0x1234);
        assert_eq!(data.hash, 0x1234);
        assert_eq!(
            data.normals,
            vec![0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0]
        );
    }

    /// `decode` always fills opaque-white per-vertex colors, 4 per vertex — the invariant that lets
    /// asset meshes share the one mesh pipeline with `vertex_color × instance_color` exact.
    #[test]
    fn decode_fills_opaque_white_colors() {
        let doc = MeshDocument {
            positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            normals: None,
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        let data = decode(&doc, 0);
        assert_eq!(data.colors.len(), data.positions.len() / 3 * 4);
        assert!(data.colors.iter().all(|&c| c == 1.0));
    }

    /// `decode` copies an authored tangent frame verbatim (narrowed) — a frame is imported from the
    /// authoring tool, never rebuilt — and falls back to the `(+X, +1)` default when there is none.
    #[test]
    fn decode_keeps_authored_tangents_and_defaults_otherwise() {
        let authored: Vec<f32> = vec![
            0.0, 1.0, 0.0, 1.0, //
            0.0, 1.0, 0.0, -1.0, //
            0.0, 0.0, 1.0, 1.0,
        ];
        let doc = MeshDocument {
            positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            tangents: Some(authored.iter().map(|&t| f64::from(t)).collect()),
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        assert_eq!(decode(&doc, 0).tangents, authored);

        let untangented = MeshDocument {
            tangents: None,
            ..doc
        };
        assert_eq!(decode(&untangented, 0).tangents, DEFAULT_TANGENT.repeat(3));
    }

    /// An authored `porosity` list narrows per vertex and alone makes the document author a material;
    /// without it every vertex takes 0.5 and the document authors none.
    #[test]
    fn decode_carries_porosity_and_selects_the_vertex_material() {
        let doc = MeshDocument {
            positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        let bare = decode(&doc, 0);
        assert_eq!(bare.porosity, vec![DEFAULT_POROSITY; 3]);
        assert!(!bare.authored_material);
        let porous = MeshDocument {
            porosity: Some(vec![0.0, 0.25, 1.0]),
            ..doc
        };
        let data = decode(&porous, 0);
        assert_eq!(data.porosity, vec![0.0, 0.25, 1.0]);
        assert!(data.authored_material, "porosity alone authors a material");
    }

    /// `decode` preserves authored normals verbatim (narrowed), never recomputing.
    #[test]
    fn decode_keeps_authored_normals() {
        let doc = MeshDocument {
            positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            normals: Some(vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        let data = decode(&doc, 0);
        assert_eq!(
            data.normals,
            vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
        );
    }

    /// `decode` narrows a skinned document's weights/indices verbatim; an unskinned document takes
    /// the unskinned defaults.
    #[test]
    fn decode_narrows_skin_weights_and_defaults_when_unskinned() {
        use ludion_scene::{JointRest, MeshJoint, MeshSkin};

        let joint = MeshJoint {
            name: "root".to_string(),
            parent: None,
            rest: JointRest {
                translation: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            },
            inverse_bind: {
                let mut m = [0.0; 16];
                for i in 0..4 {
                    m[i * 4 + i] = 1.0;
                }
                m
            },
        };
        let doc = MeshDocument {
            positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            skin: Some(MeshSkin {
                joints: vec![joint],
                weights: vec![
                    1.0, 0.0, 0.0, 0.0, // v0
                    0.5, 0.5, 0.0, 0.0, // v1
                    0.0, 0.0, 1.0, 0.0, // v2
                ],
                bone_indices: vec![
                    0, 0, 0, 0, // v0
                    0, 0, 0, 0, // v1
                    0, 0, 0, 0, // v2
                ],
            }),
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        let data = decode(&doc, 0);
        assert_eq!(
            data.weights,
            vec![
                1.0, 0.0, 0.0, 0.0, //
                0.5, 0.5, 0.0, 0.0, //
                0.0, 0.0, 1.0, 0.0,
            ]
        );
        assert_eq!(data.bone_indices, vec![0; 12]);
        assert_eq!(data.skin_joints.len(), 1);
        assert_eq!(data.skin_joints[0].rest, Mat4::IDENTITY);

        let unskinned = MeshDocument { skin: None, ..doc };
        let unskinned_data = decode(&unskinned, 0);
        assert_eq!(unskinned_data.weights, DEFAULT_WEIGHTS.repeat(3));
        assert_eq!(unskinned_data.bone_indices, DEFAULT_BONES.repeat(3));
        assert!(unskinned_data.skin_joints.is_empty());
    }

    /// A 1×1 RGBA PNG's bytes, `red` distinguishing one file's content hash from another's.
    fn png(red: u8) -> Vec<u8> {
        ludion_assets::encode_png(1, 1, &[red, 20, 30, 255]).expect("a 1x1 RGBA PNG encodes")
    }

    /// A one-triangle mesh document carrying `uvs` and `tangents` — both required before a texture,
    /// respectively a normal map, validates — plus whatever texture keys `textures` spells.
    fn textured_doc(textures: &str) -> String {
        let list = |key: &str, values: &[f64]| {
            let mut out = format!("{key}:\n");
            for value in values {
                out.push_str(&format!("  - {value:?}\n"));
            }
            out
        };
        format!(
            "format: 1\nkind: mesh\n{}{}{}{textures}indices:\n  - 0\n  - 1\n  - 2\n",
            list("positions", &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            list("uvs", &[0.0, 0.0, 1.0, 0.0, 0.0, 1.0]),
            list(
                "tangents",
                &[
                    1.0, 0.0, 0.0, 1.0, //
                    1.0, 0.0, 0.0, -1.0, //
                    1.0, 0.0, 0.0, 1.0,
                ],
            ),
        )
    }

    /// Lays out a project root the way a glTF import does — `meshes/x.mesh.yaml` beside a sibling
    /// `textures/` folder, which is why a reference reads `../textures/…` — and returns it.
    /// The decoded image of a source map.
    fn source_image(image: &MapImage) -> &Arc<TextureImage> {
        match image {
            MapImage::Source(image) => image,
            MapImage::Cooked(_) => panic!("expected a source map"),
        }
    }

    fn project(test: &str, doc: &str, textures: &[(&str, Vec<u8>)]) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("ludion-mesh-maps-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("meshes")).unwrap();
        std::fs::create_dir_all(dir.join("textures")).unwrap();
        std::fs::write(dir.join("meshes/x.mesh.yaml"), doc).unwrap();
        for (name, bytes) in textures {
            std::fs::write(dir.join("textures").join(name), bytes).unwrap();
        }
        dir
    }

    /// `load` resolves each reference against the *mesh document's own directory*, decodes it once
    /// per distinct path, and carries the wrap mode and both glTF scalars onto the renderer set.
    #[test]
    fn load_binds_texture_maps_sharing_one_image_per_path() {
        let keys = "base_color_texture:\n  path: ../textures/t.png\n\
                    normal_texture:\n  path: ../textures/n.png\n  wrap: clamp\n  scale: 0.75\n\
                    occlusion_texture:\n  path: ../textures/t.png\n  strength: 0.5\n";
        let base = png(10);
        let dir = project(
            "bind",
            &textured_doc(keys),
            &[("t.png", base.clone()), ("n.png", png(200))],
        );

        let data = load(
            ludion_assets::AssetRoot::content(&dir),
            "meshes/x.mesh.yaml",
        )
        .expect("a textured mesh loads");
        let textures = data.textures.expect("the document references maps");
        let base_color = textures
            .base_color
            .as_ref()
            .expect("the base-color map is bound");
        let base_image = source_image(&base_color.image);
        assert_eq!(base_image.hash, ludion_assets::content_hash(&base));
        assert_eq!((base_image.width, base_image.height), (1, 1));
        assert!(base_image.filter_linear);
        assert_eq!(base_color.wrap, TextureWrap::Repeat);
        let normal = textures.normal.as_ref().expect("the normal map is bound");
        assert_eq!(normal.wrap, TextureWrap::Clamp);
        assert_eq!(textures.normal_scale, 0.75);
        assert_eq!(textures.occlusion_strength, 0.5);
        assert!(textures.metallic_roughness.is_none());
        assert!(textures.emissive.is_none());
        // Two slots naming one path decode once and share the `Arc`; a different path does not.
        let occlusion = textures
            .occlusion
            .as_ref()
            .expect("the occlusion map is bound");
        assert!(Arc::ptr_eq(base_image, source_image(&occlusion.image)));
        assert!(!Arc::ptr_eq(base_image, source_image(&normal.image)));
        // The authored vertex data the maps are sampled against rides through.
        assert_eq!(data.uvs, vec![0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
        assert_eq!(data.tangents[7], -1.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every unreadable map is reported, not just the first, each at its own document key — and a
    /// path named twice is reported once.
    #[test]
    fn load_reports_every_missing_texture_once() {
        let keys = "base_color_texture:\n  path: ../textures/missing.png\n\
                    normal_texture:\n  path: ../textures/absent.png\n\
                    occlusion_texture:\n  path: ../textures/missing.png\n";
        let dir = project("missing", &textured_doc(keys), &[]);

        let errors = load(
            ludion_assets::AssetRoot::content(&dir),
            "meshes/x.mesh.yaml",
        )
        .expect_err("a missing map fails the load");
        assert_eq!(errors.len(), 2, "one diagnostic per distinct failing path");
        assert!(errors.iter().all(|d| d.code == code::ASSET_FILE_IO));
        assert_eq!(errors[0].path.as_deref(), Some("/base_color_texture"));
        assert!(errors[0].message.contains("textures/missing.png"));
        assert_eq!(errors[1].path.as_deref(), Some("/normal_texture"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The base-colour map's linear mean reaches `MeshData`; a mesh with only a normal map stays white.
    #[test]
    fn load_stores_the_base_color_maps_mean() {
        let keys = "base_color_texture:\n  path: ../textures/t.png\n";
        let dir = project("mean", &textured_doc(keys), &[("t.png", png(128))]);
        let data = load(
            ludion_assets::AssetRoot::content(&dir),
            "meshes/x.mesh.yaml",
        )
        .expect("a textured mesh loads");
        let want = [
            ludion_assets::decode_srgb(128),
            ludion_assets::decode_srgb(20),
            ludion_assets::decode_srgb(30),
            1.0,
        ];
        assert_eq!(
            data.base_color_mean.map(f32::to_bits),
            want.map(f32::to_bits)
        );
        let _ = std::fs::remove_dir_all(&dir);

        let keys = "normal_texture:\n  path: ../textures/n.png\n";
        let dir = project("mean-normal", &textured_doc(keys), &[("n.png", png(128))]);
        let data = load(
            ludion_assets::AssetRoot::content(&dir),
            "meshes/x.mesh.yaml",
        )
        .expect("a normal-mapped mesh loads");
        assert_eq!(data.base_color_mean, [1.0; 4]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A document referencing no map binds none: `textures: None` is the renderer's signal to take
    /// the untextured arithmetic exactly.
    #[test]
    fn load_of_an_untextured_mesh_binds_no_textures() {
        let dir = project("untextured", &textured_doc(""), &[]);
        let data = load(
            ludion_assets::AssetRoot::content(&dir),
            "meshes/x.mesh.yaml",
        )
        .expect("an untextured mesh loads");
        assert!(data.textures.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A mask document's cutoff rides the bound set, with or without a base map.
    #[test]
    fn load_carries_the_mask_cutoff() {
        let keys = "base_color_texture:\n  path: ../textures/t.png\n\
                    alpha_mode: mask\nalpha_cutoff: 0.3\n";
        let dir = project("mask", &textured_doc(keys), &[("t.png", png(128))]);
        let data = load(
            ludion_assets::AssetRoot::content(&dir),
            "meshes/x.mesh.yaml",
        )
        .expect("a textured mask loads");
        let textures = data.textures.expect("the document references a map");
        assert_eq!(textures.alpha_cutoff, Some(0.3));
        let _ = std::fs::remove_dir_all(&dir);

        let dir = project("mask-bare", &textured_doc("alpha_mode: mask\n"), &[]);
        let data = load(
            ludion_assets::AssetRoot::content(&dir),
            "meshes/x.mesh.yaml",
        )
        .expect("a map-less mask loads");
        let textures = data.textures.expect("a mask binds a set even without maps");
        assert!(textures.base_color.is_none() && textures.normal.is_none());
        assert!(textures.metallic_roughness.is_none() && textures.occlusion.is_none());
        assert!(textures.emissive.is_none());
        assert_eq!(textures.alpha_cutoff, Some(0.5));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `double_sided` narrows onto `MeshData` untouched; a plain document is single-sided.
    #[test]
    fn decode_carries_double_sided() {
        let doc = MeshDocument {
            positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        assert!(!decode(&doc, 0).double_sided);
        let both = MeshDocument {
            double_sided: true,
            ..doc
        };
        assert!(decode(&both, 0).double_sided);
    }

    fn write_levels(dir: &std::path::Path, files: &[(&str, String)]) {
        for (name, text) in files {
            std::fs::write(dir.join("meshes").join(name), text).unwrap();
        }
    }

    const CHAIN: &str = "lods:\n  - mesh: x.lod1.mesh.yaml\n    screen_size: 0.25\n  \
                         - mesh: x.lod2.mesh.yaml\n    screen_size: 0.1\n";

    #[test]
    fn load_attaches_the_levels_of_a_chain() {
        let dir = project("lods", &textured_doc(CHAIN), &[]);
        write_levels(
            &dir,
            &[
                ("x.lod1.mesh.yaml", textured_doc("")),
                ("x.lod2.mesh.yaml", textured_doc("")),
            ],
        );
        let data = load(
            ludion_assets::AssetRoot::content(&dir),
            "meshes/x.mesh.yaml",
        )
        .expect("a chain loads");
        assert_eq!(data.lods.len(), 2);
        assert_eq!(data.lods[0].screen_size, 0.25);
        assert_eq!(data.lods[1].screen_size, 0.1);
        assert!(data.lods.iter().all(|lod| lod.mesh.lods.is_empty()));
        // The chain re-keys the base: editing a level changes the base's hash.
        let before = data.hash;
        write_levels(
            &dir,
            &[(
                "x.lod2.mesh.yaml",
                textured_doc("").replacen("  - 1.0\n", "  - 2.0\n", 1),
            )],
        );
        let edited = load(
            ludion_assets::AssetRoot::content(&dir),
            "meshes/x.mesh.yaml",
        )
        .expect("the edited chain loads");
        assert_ne!(edited.hash, before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn load_errors(test: &str, base: &str, files: &[(&str, String)]) -> Vec<Diagnostic> {
        let dir = project(test, base, &[]);
        write_levels(&dir, files);
        let errors = load(
            ludion_assets::AssetRoot::content(&dir),
            "meshes/x.mesh.yaml",
        )
        .expect_err("the chain is refused");
        let _ = std::fs::remove_dir_all(&dir);
        errors
    }

    #[test]
    fn a_missing_level_is_reported_with_its_path() {
        let errors = load_errors(
            "lod-missing",
            &textured_doc(CHAIN),
            &[("x.lod1.mesh.yaml", textured_doc(""))],
        );
        assert!(errors.iter().any(|d| d.message.contains("level 2 of")
            && d.message.contains("x.lod2.mesh.yaml")
            && d.path.as_deref() == Some("/lods/1/mesh")));
    }

    #[test]
    fn a_mismatched_level_names_the_key() {
        let level = textured_doc("double_sided: true\n");
        let errors = load_errors(
            "lod-mismatch",
            &textured_doc(CHAIN),
            &[
                ("x.lod1.mesh.yaml", level),
                ("x.lod2.mesh.yaml", textured_doc("")),
            ],
        );
        assert!(
            errors
                .iter()
                .any(|d| d.code == code::MESH_LOD_LEVEL_MISMATCH
                    && d.message.contains("double_sided")
                    && d.message.contains("x.lod1.mesh.yaml"))
        );
    }

    #[test]
    fn a_nested_chain_is_refused() {
        let nested = textured_doc("lods:\n  - mesh: x.lod2.mesh.yaml\n    screen_size: 0.1\n");
        let errors = load_errors(
            "lod-nested",
            &textured_doc(CHAIN),
            &[
                ("x.lod1.mesh.yaml", nested),
                ("x.lod2.mesh.yaml", textured_doc("")),
            ],
        );
        assert!(errors.iter().any(|d| d.code == code::MESH_LOD_CHAIN));
    }

    #[test]
    fn a_base_or_level_no_buffer_holds_is_named() {
        let small = ludion_scene::check_mesh(
            "format: 1\nkind: mesh\npositions:\n  - 0\n  - 0\n  - 0\n  - 1\n  - 0\n  - 0\n  - 0\n  - 1\n  - 0\nindices:\n  - 0\n  - 1\n  - 2\n",
        )
        .expect("a triangle");
        let mut large = small.clone();
        let vertices = ludion_renderer::max_mesh_vertices() as usize + 1;
        large.positions = vec![0.0; vertices * 3];
        let level = |doc: &MeshDocument| LevelSource {
            rel: "m1.mesh.yaml".to_string(),
            doc: doc.clone(),
            hash: 0,
            screen_size: 0.5,
        };
        let named = |found: Vec<Diagnostic>, subject: &str| {
            assert_eq!(found.len(), 1, "{found:?}");
            assert_eq!(found[0].code, code::MESH_TOO_LARGE);
            assert!(
                found[0].message.starts_with(subject),
                "{}",
                found[0].message
            );
        };
        assert!(over_limit("m.mesh.yaml", &small, &[level(&small)]).is_empty());
        named(
            over_limit("m.mesh.yaml", &large, &[level(&small)]),
            "`m.mesh.yaml`",
        );
        named(
            over_limit("m.mesh.yaml", &small, &[level(&large)]),
            "level 1 of `m.mesh.yaml` (`m1.mesh.yaml`)",
        );
    }
}
