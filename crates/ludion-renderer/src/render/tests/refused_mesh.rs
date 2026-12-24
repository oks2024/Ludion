//! A mesh over the buffer limit draws nothing and moves no other mesh.

use super::lod_maps::{assert_green, assert_red, chain, draw, mapped_quad, pixel, split_map};
use super::*;
use crate::mesh::MeshVertex;
use crate::render::RefusedMesh;
use crate::scene::SunData;

/// A fixed count over the vertex limit, divisible by the quad's four corners.
const VERTICES: usize = 3_145_728;
/// The model scale that draws a quad under the chain's switch size.
const SMALL: f32 = 0.2;
const LARGE: f32 = 0.6;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];

/// Pixels at the centres of the three places.
const LEFT: (u32, u32) = (14, 24);
const RIGHT: (u32, u32) = (50, 24);
const BOTTOM: (u32, u32) = (32, 47);

/// A quad's corners repeated to [`VERTICES`], every per-vertex list full, with its own map.
fn oversized_quad() -> MeshData {
    let hash = 0x1A9_0400;
    let mut mesh = mapped_quad(hash, split_map(hash + 0x10, RED, RED), false, 0.0);
    let copies = VERTICES / 4;
    mesh.positions = mesh.positions.repeat(copies);
    mesh.normals = mesh.normals.repeat(copies);
    mesh.colors = mesh.colors.repeat(copies);
    mesh.materials = mesh.materials.repeat(copies);
    mesh.porosity = mesh.porosity.repeat(copies);
    mesh.uvs = mesh.uvs.repeat(copies);
    mesh.tangents = mesh.tangents.repeat(copies);
    mesh.weights = mesh.weights.repeat(copies);
    mesh.bone_indices = mesh.bone_indices.repeat(copies);
    mesh
}

fn at(scene: &RenderScene, asset: usize, (x, y): (f32, f32), scale: f32) -> MeshInstance {
    let mut instance = scene.meshes[0];
    instance.shape = MeshShape::Asset(asset);
    instance.model =
        Mat4::from_translation(Vec3::new(x, y, 0.0)) * Mat4::from_scale(Vec3::splat(scale));
    instance
}

/// The oversized mesh at the left, a red quad at the right, and at the bottom a green quad whose one
/// level is the oversized mesh.
fn three_places(oversized: &Arc<MeshData>, bottom_scale: f32) -> RenderScene {
    let red = mapped_quad(0x1A9_0500, split_map(0x1A9_0510, RED, RED), false, 0.0);
    let green = mapped_quad(0x1A9_0600, split_map(0x1A9_0610, GREEN, GREEN), false, 0.0);
    let mut scene = cooked_map_scene(red.clone());
    scene.post = Some(exact_post());
    let direction = Vec3::new(0.2, -0.3, -1.0).normalize();
    scene.sun = Some(SunData {
        direction,
        color: Vec3::ONE,
        light_space: Mat4::orthographic_rh(-3.0, 3.0, -3.0, 3.0, 0.1, 10.0)
            * Mat4::look_at_rh(-direction * 5.0, Vec3::ZERO, Vec3::Y),
        bias: 0.002,
        angular_radius: 0.0,
        cascades: None,
    });
    scene.mesh_assets = vec![
        oversized.clone(),
        Arc::new(red),
        chain(green, (**oversized).clone()),
    ];
    let instances = vec![
        at(&scene, 0, (-0.7, 0.3), 0.3),
        at(&scene, 1, (0.7, 0.3), 0.3),
        at(&scene, 2, (0.0, -0.6), bottom_scale),
    ];
    scene.meshes = instances.into();
    scene
}

#[test]
fn needs_gpu_a_refused_mesh_leaves_the_others_in_place() {
    let Some(renderer) = renderer_or_skip("a_refused_mesh_leaves_the_others_in_place") else {
        return;
    };
    let limit = renderer.gpu.device().limits().max_buffer_size;
    let bytes = (VERTICES * size_of::<MeshVertex>()) as u64;
    assert!(
        limit < bytes,
        "this device takes a {limit} byte buffer, so {bytes} bytes prove nothing"
    );
    let oversized = Arc::new(oversized_quad());

    let mut warm = RenderScene::empty((64, 64));
    warm.prewarm = vec![oversized.clone()];
    draw(&renderer, &warm);
    assert_eq!(renderer.uploads().mesh_maps, 1, "the refused mesh's map");

    let scene = three_places(&oversized, SMALL);
    let image = draw(&renderer, &scene);
    assert_eq!(
        renderer.uploads().mesh_maps,
        3,
        "red and green only: the oversized map is uploaded once"
    );
    assert!(renderer.gpu.take_fault().is_none());
    let mut alone = scene.clone();
    alone.meshes = vec![scene.meshes[1]].into();
    let without = draw(&renderer, &alone);
    let shows = |(x, y): (u32, u32), image: &RenderedImage| pixel(image, x, y);
    assert_red(shows(RIGHT, &image), "the good mesh in its place");
    assert_eq!(
        shows(LEFT, &image),
        shows(LEFT, &without),
        "the refused mesh"
    );
    if renderer.draws_lod_levels() {
        assert_eq!(
            shows(BOTTOM, &image),
            shows(BOTTOM, &without),
            "the refused level"
        );
    }
    let refused = |hash, level| RefusedMesh {
        hash,
        level,
        vertices: VERTICES as u64,
        indices: 6,
    };
    assert_eq!(
        renderer.refused_meshes(),
        [refused(oversized.hash, 0), refused(0x1A9_0600, 1)]
    );
    let large = draw(&renderer, &three_places(&oversized, LARGE));
    assert_green(shows(BOTTOM, &large), "the base above the switch size");

    draw(&renderer, &RenderScene::empty((64, 64)));
    assert!(renderer.refused_meshes().is_empty());
}
