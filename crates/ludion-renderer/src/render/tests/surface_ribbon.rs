//! Surface ribbons: GPU tests over synthetic chunks.

use super::*;
use crate::graph::PostChain;
use crate::surface_ribbon::chunk_anchor;
use crate::{RibbonChunk, RibbonSample, SurfaceRibbonInstance};

const W: u32 = 1920;
const H: u32 = 1080;
const GREY: [f32; 4] = [0.2, 0.2, 0.2, 1.0];
const MARK: [f32; 4] = [0.02, 0.02, 0.025, 1.0];

fn sample(position: Vec3, normal: Vec3) -> RibbonSample {
    RibbonSample {
        position,
        normal,
        strength: 1.0,
    }
}

fn instance(chunk: RibbonChunk, width: f32, color: [f32; 4]) -> SurfaceRibbonInstance {
    SurfaceRibbonInstance {
        chunk: Arc::new(chunk),
        open: false,
        width,
        color,
        roughness: Some(1.0),
    }
}

/// A straight mark on flat ground from `x = -4` to `4`, in two chunks that join at `x = 0`.
fn joined(color: [f32; 4]) -> Vec<SurfaceRibbonInstance> {
    let at = |i: i32| sample(Vec3::new(i as f32, 0.0, 0.0), Vec3::Y);
    let chunk = |id, from: i32, to: i32| {
        RibbonChunk::new(
            id,
            (from..=to).map(at).collect(),
            (from > -4).then(|| at(from - 1)),
            (to < 4).then(|| at(to + 1)),
        )
    };
    vec![
        instance(chunk(1, -4, 0), 1.0, color),
        instance(chunk(2, 0, 4), 1.0, color),
    ]
}

fn camera(eye: Vec3, target: Vec3, up: Vec3) -> crate::scene::RenderCamera {
    crate::scene::RenderCamera {
        view: Mat4::look_at_rh(eye, target, up),
        projection: Mat4::perspective_rh(
            60.0_f32.to_radians(),
            crate::scene::aspect_ratio((W, H)),
            0.1,
            1000.0,
        ),
        position: eye,
    }
}

/// A grey ground under a sun, seen from straight above.
fn flat_scene() -> RenderScene {
    let mut scene = RenderScene::empty((W, H));
    scene.post = Some(exact_post());
    scene.ambient = [0.2; 3];
    scene.camera = camera(Vec3::new(0.0, 8.0, 0.0), Vec3::ZERO, Vec3::NEG_Z);
    let mut floor = ground(100.0);
    floor.color = GREY;
    floor.cast_shadows = false;
    scene.meshes = vec![floor].into();
    scene.sun = Some(test_sun(Vec3::new(-0.3, -0.9, 0.3), Vec3::ONE, 0.002));
    scene
}

fn render(renderer: &Renderer, scene: &RenderScene) -> RenderedImage {
    renderer
        .render(scene, FrameSize::native(W, H))
        .expect("render")
}

/// The pixel that shows `point`.
fn pixel_of(scene: &RenderScene, point: Vec3) -> (u32, u32) {
    let ndc = (scene.camera.projection * scene.camera.view).project_point3(point);
    (
        ((ndc.x * 0.5 + 0.5) * W as f32) as u32,
        ((0.5 - ndc.y * 0.5) * H as f32) as u32,
    )
}

fn rgb(image: &RenderedImage, (x, y): (u32, u32)) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [image.rgba[i], image.rgba[i + 1], image.rgba[i + 2]]
}

fn near(a: [u8; 3], b: [u8; 3], tolerance: u8) -> bool {
    a.iter().zip(b).all(|(&a, b)| a.abs_diff(b) <= tolerance)
}

#[test]
fn surface_ribbon_anchor_subtraction_is_exact_across_a_join() {
    let at = |x: f32| sample(Vec3::new(x, 1.3, -977.7), Vec3::Y);
    let first = RibbonChunk::new(1, vec![at(95.1), at(96.3)], None, Some(at(97.9)));
    let second = RibbonChunk::new(2, vec![at(96.3), at(97.9)], Some(at(95.1)), None);
    let (a, b) = (chunk_anchor(&first), chunk_anchor(&second));
    assert_ne!(a, b, "the two chunks have their own anchors");
    for p in [95.1, 96.3, 97.9].map(|x| at(x).position) {
        assert_eq!(p - a + a, p);
        assert_eq!(p - b + b, p);
    }
}

#[test]
fn surface_ribbon_alone_schedules_the_lit_decals_and_no_ribbon_keeps_the_chain() {
    let mut scene = flat_scene();
    let bare = PostChain::for_scene(&scene);
    assert!(!bare.lit_decals);
    scene.surface_ribbons = joined(MARK);
    let marked = PostChain::for_scene(&scene);
    assert!(marked.lit_decals && !marked.decal_receivers && !marked.decals);
}

#[test]
fn needs_gpu_surface_ribbon_joints_match_the_middle_of_a_segment() {
    let Some(renderer) = skip_or_renderer("surface_ribbon_joints") else {
        return;
    };
    let mut scene = flat_scene();
    let mut color = MARK;
    color[3] = 0.5;
    scene.surface_ribbons = joined(color);
    let image = render(&renderer, &scene);
    // Every column of the centre line, through the joints at whole metres and the chunk join at 0.
    let (from, row) = pixel_of(&scene, Vec3::new(-3.0, 0.0, 0.0));
    let (to, _) = pixel_of(&scene, Vec3::new(3.0, 0.0, 0.0));
    for x in from..=to {
        // The sun's lobe moves along the line, so each column is held against the next one.
        let (here, next) = (rgb(&image, (x, row)), rgb(&image, (x + 1, row)));
        assert!(near(here, next, 1), "column {x}: {here:?} then {next:?}");
    }
    scene.surface_ribbons.clear();
    let bare = render(&renderer, &scene);
    assert!(!near(rgb(&image, (from, row)), rgb(&bare, (from, row)), 8));
}

#[test]
fn needs_gpu_surface_ribbon_opaque_paint_matches_a_mesh_of_that_colour() {
    let Some(renderer) = skip_or_renderer("surface_ribbon_opaque") else {
        return;
    };
    let color = [0.1, 0.3, 0.6, 1.0];
    let mut painted = flat_scene();
    painted.surface_ribbons = joined(color);
    let mut meshed = flat_scene();
    let mut patch = ground(1.0);
    patch.model = Mat4::from_translation(Vec3::new(0.0, 0.001, 0.0))
        * Mat4::from_scale(Vec3::new(8.0, 1.0, 1.0));
    patch.color = color;
    meshed.meshes = vec![meshed.meshes[0], patch].into();
    let at = pixel_of(&painted, Vec3::new(1.5, 0.0, 0.0));
    let (got, want) = (
        rgb(&render(&renderer, &painted), at),
        rgb(&render(&renderer, &meshed), at),
    );
    assert!(near(got, want, 2), "painted {got:?}, meshed {want:?}");
}

#[test]
fn needs_gpu_surface_ribbon_shifts_with_the_origin_and_strength_zero_paints_nothing() {
    let Some(renderer) = skip_or_renderer("surface_ribbon_origin") else {
        return;
    };
    let mut scene = flat_scene();
    let bare = render(&renderer, &scene);
    scene.surface_ribbons = joined(MARK);
    let home = render(&renderer, &scene);
    assert_ne!(home.rgba, bare.rgba);

    let shift = Vec3::new(1024.0, 0.0, -1024.0);
    let mut away = scene.clone();
    away.origin = shift;
    for ribbon in &mut away.surface_ribbons {
        let chunk = Arc::make_mut(&mut ribbon.chunk);
        chunk.id += 10;
        chunk.min += shift;
        chunk.max += shift;
        for s in chunk
            .samples
            .iter_mut()
            .chain(&mut chunk.before)
            .chain(&mut chunk.after)
        {
            s.position += shift;
        }
    }
    assert!(
        render(&renderer, &away).rgba == home.rgba,
        "the origin moved the marks"
    );

    for ribbon in &mut scene.surface_ribbons {
        let chunk = Arc::make_mut(&mut ribbon.chunk);
        chunk.id += 20;
        for s in &mut chunk.samples {
            s.strength = 0.0;
        }
    }
    assert!(render(&renderer, &scene).rgba == bare.rgba);
}

#[test]
fn needs_gpu_surface_ribbon_leaves_a_skinned_mesh_clean() {
    let Some(renderer) = skip_or_renderer("surface_ribbon_skinned") else {
        return;
    };
    // A 2 m quad lying 1 cm over the ground, posed by the identity bone.
    let mut scene = flat_scene();
    scene.mesh_assets = vec![Arc::new(skin_quad([1.0, 0.0, 0.0, 0.0], [0; 4], 7))];
    let flat = Mat4::from_translation(Vec3::new(0.0, 0.01, 0.0))
        * Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    let mut skinned = skin_instance(flat, 1);
    skinned.normal_matrix = Mat3::from_mat4(flat);
    scene.meshes = vec![scene.meshes[0], skinned].into();
    scene.bone_palette = vec![Mat4::IDENTITY];
    let bare = render(&renderer, &scene);
    scene.surface_ribbons = joined(MARK);
    let marked = render(&renderer, &scene);
    let on_quad = pixel_of(&scene, Vec3::new(0.3, 0.01, 0.0));
    let beside = pixel_of(&scene, Vec3::new(2.0, 0.0, 0.0));
    assert_eq!(rgb(&marked, on_quad), rgb(&bare, on_quad));
    assert_ne!(rgb(&marked, beside), rgb(&bare, beside));
}

#[test]
fn needs_gpu_surface_ribbon_uploads_each_visible_finished_chunk_once() {
    let Some(renderer) = skip_or_renderer("surface_ribbon_uploads") else {
        return;
    };
    let mut scene = flat_scene();
    scene.surface_ribbons = joined(MARK);
    // Far out of view, finished; and an open one in view.
    let mut hidden = scene.surface_ribbons[0].clone();
    let chunk = Arc::make_mut(&mut hidden.chunk);
    chunk.id = 3;
    chunk.min.z += 500.0;
    chunk.max.z += 500.0;
    let mut open = scene.surface_ribbons[1].clone();
    Arc::make_mut(&mut open.chunk).id = 4;
    open.open = true;
    scene.surface_ribbons.extend([hidden, open]);
    let before = renderer.uploads().ribbon_chunks;
    render(&renderer, &scene);
    assert_eq!(renderer.uploads().ribbon_chunks - before, 2);
    render(&renderer, &scene);
    assert_eq!(renderer.uploads().ribbon_chunks - before, 2);
}

/// A mark flat at 1 m up to `x = 0`, straight down to the ground, then flat again: the drop runs
/// along its own normal and draws nothing.
#[test]
fn needs_gpu_surface_ribbon_vertical_drop_leaves_both_flats_and_no_stray_pixel() {
    let Some(renderer) = skip_or_renderer("surface_ribbon_drop") else {
        return;
    };
    let at = |x: f32, y: f32| sample(Vec3::new(x, y, 0.0), Vec3::Y);
    let (top, foot) = (at(0.0, 1.0), at(0.0, 0.0));
    let chunk = |id, samples, before, after| {
        instance(RibbonChunk::new(id, samples, before, after), 1.0, MARK)
    };
    let mut scene = flat_scene();
    let mut block = ground(1.0);
    block.model = Mat4::from_translation(Vec3::new(-2.0, 1.0, 0.0))
        * Mat4::from_scale(Vec3::new(4.0, 1.0, 2.0));
    block.color = GREY;
    block.cast_shadows = false;
    scene.meshes = vec![scene.meshes[0], block].into();
    let bare = render(&renderer, &scene);
    scene.surface_ribbons = vec![
        chunk(1, vec![at(-3.0, 1.0), top], None, Some(foot)),
        chunk(2, vec![top, foot], Some(at(-3.0, 1.0)), Some(at(3.0, 0.0))),
        chunk(3, vec![foot, at(3.0, 0.0)], Some(top), None),
    ];
    let marked = render(&renderer, &scene);
    for p in [Vec3::new(-1.5, 1.0, 0.0), Vec3::new(1.5, 0.0, 0.0)] {
        let pixel = pixel_of(&scene, p);
        assert!(!near(rgb(&marked, pixel), rgb(&bare, pixel), 8), "{p}");
    }
    let rect = |y: f32, from: f32, to: f32| {
        let (left, top) = pixel_of(&scene, Vec3::new(from, y, -0.55));
        let (right, bottom) = pixel_of(&scene, Vec3::new(to, y, 0.55));
        move |x: u32, row: u32| (left..=right).contains(&x) && (top..=bottom).contains(&row)
    };
    let (high, low) = (rect(1.0, -3.05, 0.05), rect(0.0, -0.05, 3.05));
    for y in 0..H {
        for x in 0..W {
            let (was, is) = (rgb(&bare, (x, y)), rgb(&marked, (x, y)));
            let painted = high(x, y) || low(x, y);
            assert!(
                is == was || painted && is != [0; 3],
                "({x}, {y}): {was:?} {is:?}"
            );
        }
    }
}

/// The crown of the far marks' ground: a parabola across the x axis.
fn crown(x: f32) -> f32 {
    -x * x / 800.0
}

fn crown_normal(x: f32) -> Vec3 {
    Vec3::new(x / 400.0, 1.0, 0.0).normalize()
}

fn crowned_ground() -> MeshData {
    let (nx, nz) = (121_u32, 61_u32);
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();
    for j in 0..nz {
        for i in 0..nx {
            let (x, z) = (i as f32 - 60.0, j as f32 * 10.0 - 300.0);
            positions.extend([x, crown(x), z]);
            normals.extend(crown_normal(x).to_array());
            if i + 1 < nx && j + 1 < nz {
                let at = j * nx + i;
                indices.extend([at, at + nx, at + 1, at + 1, at + nx, at + nx + 1]);
            }
        }
    }
    let n = (nx * nz) as usize;
    MeshData {
        positions,
        normals,
        colors: vec![1.0; 4 * n],
        materials: [1.0, 0.0, 0.0].repeat(n),
        porosity: vec![crate::DEFAULT_POROSITY; n],
        uvs: vec![0.0; 2 * n],
        tangents: [1.0, 0.0, 0.0, 1.0].repeat(n),
        weights: [1.0, 0.0, 0.0, 0.0].repeat(n),
        bone_indices: vec![0; 4 * n],
        skin_joints: Vec::new(),
        textures: None,
        authored_material: false,
        base_color_mean: [1.0; 4],
        rim: None,
        blend: false,
        double_sided: false,
        indices,
        hash: 0x5249_4242,
        lods: Vec::new(),
    }
}

/// A 20 m mark on the crowned ground, centred on `(x, z)` along `(dx, dz)`.
fn straight_mark(
    id: u64,
    (x, z): (f32, f32),
    (dx, dz): (f32, f32),
    width: f32,
) -> SurfaceRibbonInstance {
    let samples = (-10..=10)
        .map(|i| {
            let (px, pz) = (x + dx * i as f32, z + dz * i as f32);
            sample(Vec3::new(px, crown(px), pz), crown_normal(px))
        })
        .collect();
    instance(RibbonChunk::new(id, samples, None, None), width, MARK)
}

/// The crowned ground from 5 m up, `distance` away, the eye and its target moved by `step`.
fn crowned_scene(distance: f32, step: f32) -> RenderScene {
    let mut scene = flat_scene();
    scene.camera = camera(
        Vec3::new(step, 5.0, distance - step),
        Vec3::new(step, 0.0, -step),
        Vec3::Y,
    );
    let mut floor = slab(Vec3::ZERO, 1.0, [GREY[0]; 3]);
    floor.shape = MeshShape::Asset(0);
    floor.material = [1.0, 0.0, 0.0];
    floor.cast_shadows = false;
    scene.mesh_assets = vec![Arc::new(crowned_ground())];
    scene.meshes = vec![floor].into();
    scene
}

/// The linear light `marked` lacks against `bare`, summed over the green channel.
fn darkening(marked: &RenderedImage, bare: &RenderedImage) -> f64 {
    let linear = |byte: u8| {
        let c = f32::from(byte) / 255.0;
        f64::from(if c <= 0.04045 {
            c / 12.92
        } else {
            ludion_core::math::powf((c + 0.055) / 1.055, 2.4)
        })
    };
    marked
        .rgba
        .chunks_exact(4)
        .zip(bare.rgba.chunks_exact(4))
        .map(|(m, b)| linear(b[1]) - linear(m[1]))
        .sum()
}

#[test]
fn needs_gpu_surface_ribbon_far_marks_hold_their_weight_as_the_camera_moves() {
    let Some(renderer) = skip_or_renderer("surface_ribbon_far_marks") else {
        return;
    };
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let marks = [
        ("along", (-4.0, 0.0), (0.0, 1.0)),
        ("across", (0.0, 0.0), (1.0, 0.0)),
        ("diagonal", (4.0, 0.0), (h, -h)),
    ];
    let mut scenes: Vec<(RenderScene, RenderedImage)> = (0..3)
        .map(|i| {
            let scene = crowned_scene(200.0, 0.1 * i as f32);
            let bare = render(&renderer, &scene);
            (scene, bare)
        })
        .collect();
    for (id, (name, at, dir)) in marks.into_iter().enumerate() {
        let sums: Vec<f64> = scenes
            .iter_mut()
            .map(|(scene, bare)| {
                scene.surface_ribbons = vec![straight_mark(id as u64, at, dir, 1.0)];
                darkening(&render(&renderer, scene), bare)
            })
            .collect();
        let least = sums.iter().copied().fold(f64::MAX, f64::min);
        let most = sums.iter().copied().fold(0.0, f64::max);
        assert!(least > 0.5 && most < 1.1 * least, "{name}: {sums:?}");
    }
}

/// A diagonal mark narrower than its footprint is faint, never dotted.
#[test]
fn needs_gpu_surface_ribbon_diagonal_mark_darkens_every_column_it_crosses() {
    let Some(renderer) = skip_or_renderer("surface_ribbon_columns") else {
        return;
    };
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let mut scene = crowned_scene(50.0, 0.0);
    let bare = render(&renderer, &scene);
    scene.surface_ribbons = vec![straight_mark(1, (0.0, 0.0), (h, -h), 0.1)];
    let marked = render(&renderer, &scene);
    let end = |t: f32| pixel_of(&scene, Vec3::new(t * h, crown(t * h), -t * h)).0;
    let (from, to) = (end(-9.0), end(9.0));
    assert!(to > from + 100, "columns {from} to {to}");
    let missed: Vec<u32> = (from..=to)
        .filter(|&x| (0..H).all(|y| rgb(&marked, (x, y))[1] >= rgb(&bare, (x, y))[1]))
        .collect();
    assert!(missed.is_empty(), "undarkened columns: {missed:?}");
}
