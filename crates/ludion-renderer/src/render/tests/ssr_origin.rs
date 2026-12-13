//! Screen-space reflections far from the world origin: moving the whole world, or crossing the
//! distance where the reflection passes turn camera-relative, must not change the picture.

use super::*;
use crate::{GiData, ProbeData, ProbeVolume, WorldVoxelGrid};

/// A box reflection probe over the left half of the scene, the sky fill keeping the right, and a GI
/// volume whose sky visibility a ceiling over the right half varies: both look a position up in the
/// world, so both move with `world`.
fn light_fill(scene: &mut RenderScene, world: Vec3) {
    scene.probes = vec![ProbeData {
        entity: ludion_core::ids::EntityId::new(1, 0),
        position: world + Vec3::new(-6.0, 2.0, 0.0),
        world_position: world + Vec3::new(-6.0, 2.0, 0.0),
        rotation: ludion_core::math::glam::Quat::IDENTITY,
        volume: ProbeVolume::Box {
            extent: Vec3::new(5.0, 3.0, 5.0),
        },
        blend: 0.5,
        priority: 0,
    }];
    let extent = [32u32, 8, 16];
    let cells =
        || (0..extent[2]).flat_map(|_| (0..extent[1]).flat_map(|y| (0..32).map(move |x| (x, y))));
    let origin = world + Vec3::new(-16.0, -1.0, -8.0);
    let total = cells().count();
    let grid = WorldVoxelGrid {
        origin,
        cell_size: 1.0,
        extent,
        occupancy: cells()
            .map(|(x, y)| y == 0 || (y == 7 && x >= 16))
            .collect(),
        albedo: vec![[0.8; 4]; total],
        emissive: vec![0.0; total],
        hash: 0,
    };
    scene.voxel = Some(Arc::new(grid.sealed()));
    scene.gi = Some(GiData {
        probe_spacing: 2.0,
        normal_bias: 0.5,
        sky_visibility: 1.0,
        bounce: 0.0,
        count: [17, 5, 9],
        origin,
        span: Vec3::new(32.0, 8.0, 16.0),
    });
}

const SIZE: (u32, u32) = (320, 192);

/// A metal floor of `roughness` carrying chrome spheres and pillars, whose curved and upright faces
/// are where a trace from a coarse position shows. `world` moves all of it, `strafe` only the camera.
fn frame(renderer: &Renderer, roughness: f32, world: Vec3, strafe: f32) -> RenderedImage {
    let size = FrameSize::native(SIZE.0, SIZE.1);
    let mut scene = RenderScene::empty(size.render);
    scene.post = Some(PostData {
        ssr: 1.0,
        ..exact_post()
    });
    scene.environment = Some(test_env());
    let moved = world + Vec3::new(strafe, 0.0, 0.0);
    let eye = Vec3::new(0.0, 5.5, 13.0) + moved;
    scene.camera = crate::scene::RenderCamera {
        view: Mat4::look_at_rh(eye, Vec3::new(0.0, 0.77, 0.0) + moved, Vec3::Y),
        projection: Mat4::perspective_rh(45.0_f32.to_radians(), 5.0 / 3.0, 0.1, 100.0),
        position: eye,
    };
    let mut floor = ground(50.0);
    floor.material = [roughness, 1.0, 0.0];
    let mut meshes = vec![floor];
    for i in -2..=2 {
        let x = i as f32 * 3.0;
        let mut sphere = cube(
            Vec3::new(x, 1.2, -1.0),
            Vec3::splat(1.2),
            [0.95, 0.95, 1.0, 1.0],
        );
        sphere.shape = MeshShape::Sphere;
        sphere.material = [0.05, 1.0, 0.0];
        meshes.push(sphere);
        let color = [[0.9, 0.15, 0.2, 1.0], [0.95, 0.8, 0.15, 1.0]][(i & 1) as usize];
        meshes.push(cube(
            Vec3::new(x + 1.5, 1.25, 1.0),
            Vec3::new(1.0, 2.5, 1.0),
            color,
        ));
    }
    for mesh in &mut meshes {
        mesh.model = Mat4::from_translation(world) * mesh.model;
    }
    scene.meshes = meshes.into();
    light_fill(&mut scene, world);
    renderer.render(&scene, size).expect("render")
}

/// How many pixels differ by more than 8 in a channel, and the largest difference.
fn changed(a: &RenderedImage, b: &RenderedImage) -> (usize, u8) {
    let mut count = 0;
    let mut max = 0;
    for (p, q) in a.rgba.chunks_exact(4).zip(b.rgba.chunks_exact(4)) {
        let delta = (0..3).map(|c| p[c].abs_diff(q[c])).max().unwrap_or(0);
        max = max.max(delta);
        count += usize::from(delta > 8);
    }
    (count, max)
}

/// Pixels a translated world may move by: the forward depth keeps the world-space matrices, so a
/// geometry edge can land one pixel over.
const TRANSLATED_BUDGET: usize = (SIZE.0 * SIZE.1) as usize / 2000;

#[test]
fn needs_gpu_ssr_is_the_same_far_from_the_origin() {
    let Some(renderer) = skip_or_renderer("ssr_is_the_same_far_from_the_origin") else {
        return;
    };
    let near = frame(&renderer, 0.02, Vec3::ZERO, 0.0);
    for distance in [128.0, 512.0, 2048.0] {
        let far = frame(&renderer, 0.02, Vec3::new(distance, 0.0, distance), 0.0);
        let (count, max) = changed(&near, &far);
        eprintln!("ssr at {distance} m: {count} pixels changed, max delta {max}");
        assert!(
            count <= TRANSLATED_BUDGET,
            "at {distance} m the reflection differs in {count} pixels (max delta {max}), over the \
             budget of {TRANSLATED_BUDGET}"
        );
    }
}

#[test]
fn needs_gpu_ssr_crossing_the_camera_relative_line_is_invisible() {
    let Some(renderer) = skip_or_renderer("ssr_crossing_the_camera_relative_line") else {
        return;
    };
    let line = crate::ssr_trace::CAMERA_RELATIVE_BEYOND;
    for roughness in [0.02, 0.55] {
        let at = |x: f32, strafe: f32| frame(&renderer, roughness, Vec3::new(x, 0.0, 0.0), strafe);
        // Same picture but for the matrices: the camera at the line, and just past it.
        let (count, max) = changed(&at(line, 0.0), &at(line + 1.0 / 64.0, 0.0));
        eprintln!(
            "roughness {roughness}, across the line: {count} pixels changed, max delta {max}"
        );
        assert!(
            count <= TRANSLATED_BUDGET,
            "roughness {roughness}: the line shows in {count} pixels (max delta {max})"
        );
        // A 1 cm camera step across the line changes no more than one well inside it.
        let step = |x: f32| changed(&at(x, -0.005), &at(x, 0.005));
        let (inside, across) = (step(line / 2.0), step(line));
        eprintln!("roughness {roughness}, 1 cm step: inside {inside:?}, across {across:?}");
        assert!(
            across.0 <= inside.0 + TRANSLATED_BUDGET,
            "roughness {roughness}: the step across the line changes {} pixels, inside {}",
            across.0,
            inside.0
        );
    }
}
