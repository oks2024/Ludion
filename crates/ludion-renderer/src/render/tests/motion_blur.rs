//! Motion blur's GPU tests. Set `LUDION_SCRATCH_FRAMES` to a directory to keep the frames of the
//! translate, spin and follow cases, blur off and on side by side.

use super::gpu_cull::lod_scene;
use super::viewmodel::add_gun;
use super::*;
use crate::blend::{BlendData, blend};
use crate::graph::RenderScale;
use crate::motion::{CameraMotion, MeshMotion, MotionData};
use crate::scene::RenderCamera;
use ludion_core::ids::EntityId;
use ludion_core::math::glam::Quat;

const PX: u32 = 128;
const RED: [f32; 3] = [1.0, 0.0, 0.0];
const GREEN: [f32; 3] = [0.0, 0.4, 0.0];
const BLUE: [f32; 3] = [0.0, 0.0, 0.4];

fn panel(center: Vec3, size: Vec3, color: [f32; 3]) -> MeshInstance {
    let mut mesh = slab(center, 1.0, color);
    mesh.model = Mat4::from_translation(center) * Mat4::from_scale(size);
    mesh
}

/// A wall of alternating stripes, so any streak over it shows.
fn wall(colors: [[f32; 3]; 2]) -> Vec<MeshInstance> {
    (-10..10)
        .map(|i| {
            panel(
                Vec3::new(i as f32 + 0.5, 0.0, -12.0),
                Vec3::new(1.0, 20.0, 0.1),
                colors[(i & 1) as usize],
            )
        })
        .collect()
}

fn stage(meshes: Vec<MeshInstance>) -> RenderScene {
    let mut scene = fog_scene(PX, PX);
    scene.post = Some(exact_post());
    scene.meshes = meshes.into();
    scene
}

fn still(camera: &RenderCamera) -> Option<CameraMotion> {
    CameraMotion::between(camera, camera)
}

fn moving(camera: Option<CameraMotion>, meshes: Vec<MeshMotion>) -> Option<MotionData> {
    Some(MotionData {
        shutter: 1.0,
        max_streak: 0.2,
        samples: 32,
        camera,
        meshes,
    })
}

fn step(scene: &RenderScene, mesh: usize, prev_pose: Mat4, pose: Mat4) -> MeshMotion {
    MeshMotion::between(mesh as u32, scene.meshes[mesh].model, prev_pose, pose).expect("it moved")
}

fn render(renderer: &Renderer, scene: &RenderScene, size: FrameSize) -> RenderedImage {
    renderer.render(scene, size).expect("render")
}

fn unblurred(renderer: &Renderer, scene: &RenderScene, size: FrameSize) -> RenderedImage {
    let mut scene = scene.clone();
    scene.motion = None;
    render(renderer, &scene, size)
}

fn keep(name: &str, off: &RenderedImage, on: &RenderedImage) {
    let Some(dir) = std::env::var_os("LUDION_SCRATCH_FRAMES") else {
        return;
    };
    let gap = 4;
    let width = off.width * 2 + gap;
    let mut rgba = vec![255u8; (width * off.height * 4) as usize];
    for (image, left) in [(off, 0), (on, off.width + gap)] {
        for y in 0..image.height {
            let from = (y * image.width * 4) as usize;
            let to = ((y * width + left) * 4) as usize;
            let row = (image.width * 4) as usize;
            rgba[to..to + row].copy_from_slice(&image.rgba[from..from + row]);
        }
    }
    let both = RenderedImage {
        width,
        height: off.height,
        rgba,
    };
    both.write_png(std::path::Path::new(&dir).join(format!("{name}.png")))
        .expect("write frame");
}

fn changed(a: &RenderedImage, b: &RenderedImage) -> Vec<(u32, u32)> {
    (0..a.height)
        .flat_map(|y| (0..a.width).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(a, x, y) != pixel(b, x, y))
        .collect()
}

fn is_red(p: [u8; 4]) -> bool {
    p[0] > 200 && p[1] < 40 && p[2] < 40
}

/// The striped wall with a red cube in front of it that moved `shift` along x over the tick.
fn mover(shift: f32) -> (RenderScene, Mat4) {
    let mut meshes = wall([GREEN, BLUE]);
    meshes.push(slab(Vec3::new(0.0, 0.0, -8.0), 2.0, RED));
    let scene = stage(meshes);
    let pose = Mat4::from_translation(Vec3::new(0.0, 0.0, -8.0));
    let was = Mat4::from_translation(Vec3::new(-shift, 0.0, -8.0));
    let cube = scene.meshes.len() - 1;
    let motion = step(&scene, cube, was, pose);
    let mut scene = scene;
    scene.motion = moving(still(&scene.camera), vec![motion]);
    (scene, was)
}

#[test]
fn needs_gpu_motion_off_keeps_the_bytes_and_the_graph() {
    let Some(renderer) = skip_or_renderer("motion_off_keeps_the_bytes") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let (mut scene, _) = mover(0.6);
    let none = unblurred(&renderer, &scene, size);
    scene.motion.as_mut().unwrap().shutter = 0.0;
    assert_eq!(render(&renderer, &scene, size).rgba, none.rgba);
    let dump = |scene: &RenderScene| {
        let view = |_: &RenderScene| PostChain::default();
        crate::dump_scene_frame_graph_json(scene, size, renderer.frame_chain(scene), view).unwrap()
    };
    let zero = dump(&scene);
    scene.motion = None;
    assert_eq!(zero, dump(&scene));
}

#[test]
fn needs_gpu_motion_a_translating_mesh_blurs_inside_its_silhouette_along_its_motion() {
    let Some(renderer) = skip_or_renderer("motion_translating_mesh") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let (scene, _) = mover(0.6);
    let off = unblurred(&renderer, &scene, size);
    let on = render(&renderer, &scene, size);
    keep("translate", &off, &on);

    let mesh: Vec<(u32, u32)> = (0..PX)
        .flat_map(|y| (0..PX).map(move |x| (x, y)))
        .filter(|&(x, y)| is_red(pixel(&off, x, y)))
        .collect();
    let left = mesh.iter().map(|p| p.0).min().unwrap();
    let right = mesh.iter().map(|p| p.0).max().unwrap();
    let diff = changed(&off, &on);
    assert!(!diff.is_empty(), "the mesh blurs");
    for &(x, y) in &diff {
        assert!(mesh.contains(&(x, y)), "the background moved at {x},{y}");
        // Half of an 8 px streak: only the edges across the motion change.
        assert!(
            (x - left).min(right - x) <= 6,
            "a change away from the leading and trailing edges at {x},{y}"
        );
    }
}

#[test]
fn needs_gpu_motion_a_spin_blurs_away_from_its_hub() {
    let Some(renderer) = skip_or_renderer("motion_spin") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let hub = Vec3::new(0.0, 0.0, -8.0);
    let mut meshes = wall([GREEN, BLUE]);
    let first = meshes.len();
    for (offset, color) in [
        (Vec3::X, RED),
        (Vec3::Y, [1.0, 1.0, 1.0]),
        (-Vec3::X, [1.0, 1.0, 0.0]),
        (-Vec3::Y, [0.0, 1.0, 1.0]),
    ] {
        let size = Vec3::splat(0.5) + offset.abs() * 1.2;
        meshes.push(panel(hub + offset * 1.1, size, color));
    }
    meshes.push(slab(hub + Vec3::Z * 0.1, 0.6, [0.2, 0.2, 0.2]));
    let mut scene = stage(meshes);
    let pose = Mat4::from_translation(hub);
    let was = pose * Mat4::from_quat(Quat::from_rotation_z(-0.3));
    let steps = (first..scene.meshes.len())
        .map(|mesh| step(&scene, mesh, was, pose))
        .collect();
    scene.motion = moving(still(&scene.camera), steps);
    let off = unblurred(&renderer, &scene, size);
    let on = render(&renderer, &scene, size);
    keep("spin", &off, &on);

    let centre = PX / 2;
    assert_eq!(pixel(&on, centre, centre), pixel(&off, centre, centre));
    let diff = changed(&off, &on);
    let far = |&&(x, y): &&(u32, u32)| {
        let (dx, dy) = (x as f32 - 64.0, y as f32 - 64.0);
        dx.hypot(dy) > 14.0
    };
    assert!(diff.iter().filter(far).count() > 50, "the blades blur");
}

#[test]
fn needs_gpu_motion_a_followed_mesh_stays_sharp_over_a_blurred_background() {
    let Some(renderer) = skip_or_renderer("motion_follow") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let shift = Vec3::new(0.8, 0.0, 0.0);
    let (mut scene, _) = mover(0.6);
    let cube = scene.meshes.len() - 1;
    let pose = Mat4::from_translation(Vec3::new(0.0, 0.0, -8.0));
    let was = Mat4::from_translation(shift) * pose;
    let prev = scene.camera.moved_by(-shift);
    let motion = step(&scene, cube, was, pose);
    scene.motion = moving(CameraMotion::between(&prev, &scene.camera), vec![motion]);
    let off = unblurred(&renderer, &scene, size);
    let on = render(&renderer, &scene, size);
    keep("follow", &off, &on);

    let mut background_changed = 0;
    let mut leak = 0;
    for y in 0..PX {
        for x in 0..PX {
            let (before, after) = (pixel(&off, x, y), pixel(&on, x, y));
            if is_red(before) {
                assert_eq!(after, before, "the followed mesh blurred at {x},{y}");
            } else {
                background_changed += u32::from(after != before);
                leak = leak.max(after[0]);
            }
        }
    }
    assert!(background_changed > 1000, "the background blurs");
    assert_eq!(leak, 0, "the mesh's colour leaked into the background");
}

#[test]
fn needs_gpu_motion_a_cut_is_byte_equal_to_off() {
    let Some(renderer) = skip_or_renderer("motion_cut") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let (mut scene, _) = mover(0.6);
    scene.motion.as_mut().unwrap().camera = None;
    assert_eq!(
        render(&renderer, &scene, size).rgba,
        unblurred(&renderer, &scene, size).rgba
    );
}

#[test]
fn needs_gpu_motion_renders_the_same_bytes_again() {
    let Some(renderer) = skip_or_renderer("motion_determinism") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let (scene, _) = mover(0.6);
    let first = render(&renderer, &scene, size);
    render(&renderer, &mover(-1.0).0, size);
    assert_eq!(render(&renderer, &scene, size).rgba, first.rgba);
}

#[test]
fn needs_gpu_motion_a_blended_frame_keeps_the_streak_length() {
    let Some(renderer) = skip_or_renderer("motion_blended") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let (next, was) = mover(0.6);
    let cube = next.meshes.len() - 1;
    let pose = Mat4::from_translation(Vec3::new(0.0, 0.0, -8.0));
    let mut prev = next.clone();
    let back = was * pose.inverse();
    let tail = prev.meshes.make_owned();
    tail[cube].model = back * tail[cube].model;
    let key = EntityId::new(1, 0);
    let data = |at: Mat4| {
        let mut keys = vec![None; next.meshes.len()];
        keys[cube] = Some(key);
        BlendData {
            poses: vec![(key, at)],
            meshes: keys.into(),
            ..BlendData::default()
        }
    };
    let streak = |alpha: f32| {
        let scene = blend(&prev, &data(was), &next, &data(pose), alpha);
        let off = unblurred(&renderer, &scene, size);
        let on = render(&renderer, &scene, size);
        changed(&off, &on)
            .into_iter()
            .filter(|p| p.1 == PX / 2)
            .count()
    };
    let (half, full) = (streak(0.5), streak(1.0));
    assert!(full >= 6, "{full}");
    assert!(half.abs_diff(full) <= 1, "{half} vs {full}");
}

#[test]
fn needs_gpu_motion_a_shutter_above_one_tick_lengthens_the_streak() {
    let Some(renderer) = skip_or_renderer("motion_long_shutter") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let base = stage(wall([GREEN, BLUE]));
    let prev = RenderCamera {
        view: base.camera.view * Mat4::from_translation(Vec3::new(0.3, 0.0, 0.0)),
        ..base.camera
    };
    let half = RenderCamera {
        view: base.camera.view * Mat4::from_translation(Vec3::new(0.15, 0.0, 0.0)),
        ..base.camera
    };
    let shot = |was: &RenderCamera, shutter: f32| {
        let mut scene = base.clone();
        scene.motion = moving(CameraMotion::between(was, &scene.camera), Vec::new());
        scene.motion.as_mut().unwrap().shutter = shutter;
        render(&renderer, &scene, size)
    };
    let near = |a: &RenderedImage, b: &RenderedImage| {
        a.rgba
            .iter()
            .zip(&b.rgba)
            .all(|(&a, &b)| a.abs_diff(b) <= 1)
    };
    for (short, long) in [(1.0, 0.5), (2.0, 1.0)] {
        let (a, b) = (shot(&half, short), shot(&prev, long));
        assert!(
            near(&a, &b),
            "half the step at {short} against the full step at {long}"
        );
        assert!(
            !near(&a, &shot(&half, long)),
            "shutter {short} does more than {long}"
        );
    }
}

#[test]
fn needs_gpu_motion_holds_under_a_render_scale_and_an_orthographic_camera() {
    let Some(renderer) = skip_or_renderer("motion_scale_ortho") else {
        return;
    };
    let (scene, _) = mover(0.6);
    let row = |size: FrameSize| {
        let off = unblurred(&renderer, &scene, size);
        let on = render(&renderer, &scene, size);
        changed(&off, &on)
            .into_iter()
            .filter(|p| p.1 == PX / 2)
            .count()
    };
    let native = row(FrameSize::native(PX, PX));
    let doubled = row(FrameSize::scaled(PX, PX, RenderScale::new(2.0).unwrap()));
    assert!(
        native >= 6 && native.abs_diff(doubled) <= 2,
        "{native} {doubled}"
    );

    let (mut scene, was) = mover(0.6);
    scene.camera.projection = Mat4::orthographic_rh(-4.0, 4.0, -4.0, 4.0, 0.1, 100.0);
    let cube = scene.meshes.len() - 1;
    let pose = Mat4::from_translation(Vec3::new(0.0, 0.0, -8.0));
    let motion = step(&scene, cube, was, pose);
    scene.motion = moving(still(&scene.camera), vec![motion]);
    let size = FrameSize::native(PX, PX);
    let off = unblurred(&renderer, &scene, size);
    let on = render(&renderer, &scene, size);
    let diff = changed(&off, &on);
    assert!(!diff.is_empty(), "an orthographic mesh blurs");
    assert!(diff.iter().all(|&(x, y)| is_red(pixel(&off, x, y))));
}

#[test]
fn needs_gpu_motion_a_chained_mesh_gets_its_own_motion() {
    let Some(renderer) = skip_or_renderer("motion_chained_mesh") else {
        return;
    };
    if !renderer.gpu.supports_indirect_first_instance() {
        return;
    }
    let size = FrameSize::native(96, 96);
    let mut scene = lod_scene(true);
    scene.post = Some(exact_post());
    assert_eq!(renderer.frame_chain(&scene).cull.unwrap().levels, 3);
    let shift = Vec3::new(1.0, 0.0, 0.0);
    let steps: Vec<MeshMotion> = (0..scene.meshes.len())
        .map(|mesh| {
            let pose = Mat4::from_translation(scene.meshes[mesh].model.w_axis.truncate());
            step(&scene, mesh, Mat4::from_translation(shift) * pose, pose)
        })
        .collect();
    let camera = CameraMotion::between(&scene.camera.moved_by(-shift), &scene.camera);
    let mut bare = scene.clone();
    bare.meshes = Vec::new().into();
    let sky = render(&renderer, &bare, size);
    let off = render(&renderer, &scene, size);
    let smeared = |steps: Vec<MeshMotion>| {
        let mut scene = scene.clone();
        scene.motion = moving(camera, steps);
        let on = render(&renderer, &scene, size);
        changed(&off, &on)
            .into_iter()
            .filter(|&(x, y)| pixel(&off, x, y) != pixel(&sky, x, y))
            .count()
    };
    assert!(smeared(Vec::new()) > 100, "the camera alone smears the row");
    assert_eq!(smeared(steps), 0, "every followed level stays sharp");
}

#[test]
fn needs_gpu_motion_leaves_the_viewmodel_alone() {
    let Some(renderer) = skip_or_renderer("motion_viewmodel") else {
        return;
    };
    let size = FrameSize::native(64, 64);
    let mut scene = stage(wall([RED, BLUE]));
    add_gun(&mut scene);
    let prev = RenderCamera {
        view: Mat4::from_rotation_y(0.15) * scene.camera.view,
        ..scene.camera
    };
    scene.motion = moving(CameraMotion::between(&prev, &scene.camera), Vec::new());
    let off = unblurred(&renderer, &scene, size);
    let on = render(&renderer, &scene, size);
    let gun: Vec<(u32, u32)> = (0..64)
        .flat_map(|y| (0..64).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(&off, x, y)[1] > 150)
        .collect();
    assert!(!gun.is_empty(), "the gun draws");
    for &(x, y) in &gun {
        assert_eq!(pixel(&on, x, y), pixel(&off, x, y), "gun at {x},{y}");
    }
    assert!(changed(&off, &on).len() > 200, "the world blurs");
}

/// [`mover`] with its red mesh a sphere in the last draw, behind a draw of its own for the wall.
fn last_draw_mover() -> RenderScene {
    let (mut scene, was) = mover(0.6);
    let mut meshes = scene.meshes.to_vec();
    let cube = meshes.len() - 1;
    meshes[cube].shape = MeshShape::Sphere;
    let mut floor = panel(Vec3::new(0.0, -3.0, -8.0), Vec3::new(4.0, 1.0, 1.0), GREEN);
    floor.shape = MeshShape::Plane;
    meshes.insert(0, floor);
    scene.meshes = meshes.into();
    let ball = scene.meshes.len() - 1;
    let pose = Mat4::from_translation(Vec3::new(0.0, 0.0, -8.0));
    let motion = step(&scene, ball, was, pose);
    scene.motion = moving(still(&scene.camera), vec![motion]);
    scene
}

#[test]
fn needs_gpu_motion_a_mesh_in_the_last_draw_reads_its_own_motion() {
    let Some(renderer) = skip_or_renderer("motion_last_draw") else {
        return;
    };
    let size = FrameSize::native(PX, PX);
    let scene = last_draw_mover();
    let on = render(&renderer, &scene, size);
    assert!(!changed(&unblurred(&renderer, &scene, size), &on).is_empty());
    // Listing every mesh, the others at rest, gives each draw its ids: the same picture.
    let mut all = scene.clone();
    let motion = all.motion.as_mut().unwrap();
    let ball = motion.meshes[0];
    motion.meshes = (0..ball.mesh)
        .map(|mesh| MeshMotion {
            mesh,
            pivot: Vec3::ZERO,
            turn: Mat3::IDENTITY,
            shift: Vec3::ZERO,
        })
        .chain([ball])
        .collect();
    assert_eq!(render(&renderer, &all, size).rgba, on.rgba);
}
