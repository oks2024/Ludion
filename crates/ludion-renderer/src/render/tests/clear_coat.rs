//! Clear coat (`Mesh.clear_coat`): GPU tests of the second dielectric lobe.

use super::*;
use crate::scene::{BlendMode, BlendedMesh, EnvironmentData, PointLightData, SpotLightData};
use ludion_core::math::glam::{Mat3, Mat4, Vec3};

const PX: u32 = 128;
const C: u32 = PX / 2;

fn size() -> FrameSize {
    FrameSize::native(PX, PX)
}

/// The dark clear colour, no lights, the exact-output post; the camera looks down -Z.
fn scene(meshes: Vec<MeshInstance>) -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    scene.camera = origin_camera(PX, PX);
    scene.ambient = [0.0; 3];
    scene.post = Some(exact_post());
    scene.meshes = meshes.into();
    scene
}

/// A sky of one grey.
fn sky(level: f32) -> EnvironmentData {
    EnvironmentData {
        sky_zenith: [level; 3],
        sky_horizon: [level; 3],
        sky_ground: [level; 3],
        sun_disc_size: 0.0,
        sun_disc_intensity: 0.0,
        ambient: [0.0; 3],
        ibl_intensity: 1.0,
    }
}

/// A lamp at the eye, so a highlight sits where the surface faces the camera.
fn lamp(intensity: f32) -> PointLightData {
    PointLightData {
        position: Vec3::ZERO,
        color: Vec3::ONE,
        intensity,
        range: 40.0,
        dynamic: false,
        shadow: None,
        scatter: 0.0,
    }
}

/// A sphere of diameter `side` with `material` `[roughness, metallic, emissive]` and `coat`
/// `[strength, roughness]`.
fn ball(
    center: Vec3,
    side: f32,
    albedo: [f32; 3],
    material: [f32; 3],
    coat: [f32; 2],
) -> MeshInstance {
    let mut instance = slab(center, side, albedo);
    instance.shape = MeshShape::Sphere;
    instance.material = material;
    instance.coat = coat;
    instance.cast_shadows = false;
    instance
}

fn centred(albedo: [f32; 3], material: [f32; 3], coat: [f32; 2]) -> MeshInstance {
    ball(Vec3::new(0.0, 0.0, -4.0), 3.0, albedo, material, coat)
}

fn px(frame: &RenderedImage, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * frame.width + x) * 4) as usize;
    [frame.rgba[i], frame.rgba[i + 1], frame.rgba[i + 2]]
}

fn brightest(frame: &RenderedImage) -> u8 {
    frame
        .rgba
        .chunks_exact(4)
        .map(|p| p[0].max(p[1]).max(p[2]))
        .max()
        .expect("a frame")
}

/// The largest per-channel byte difference between two frames.
fn largest_difference(a: &RenderedImage, b: &RenderedImage) -> u8 {
    assert_eq!(a.rgba.len(), b.rgba.len());
    a.rgba
        .iter()
        .zip(&b.rgba)
        .map(|(x, y)| x.abs_diff(*y))
        .max()
        .expect("a frame")
}

/// A coat of strength 0 is no coat, whatever its roughness: the same bytes and the same chain.
/// Skips with no GPU.
#[test]
fn needs_gpu_a_coat_of_strength_zero_changes_nothing() {
    let Some(renderer) = skip_or_renderer("a_coat_of_strength_zero_changes_nothing") else {
        return;
    };
    let with = |coat| {
        let mut s = scene(vec![centred([0.6, 0.2, 0.1], [0.4, 0.0, 0.0], coat)]);
        s.lights = vec![lamp(1.0)];
        s.environment = Some(sky(0.3));
        s
    };
    assert!(!crate::graph::PostChain::for_scene(&with([0.0, 0.9])).mesh_coat);
    assert!(crate::graph::PostChain::for_scene(&with([0.5, 0.9])).mesh_coat);
    let none = renderer.render(&with([0.0, 0.0]), size()).expect("none");
    let rough = renderer.render(&with([0.0, 0.9]), size()).expect("rough");
    assert_eq!(none.rgba, rough.rgba);
}

/// The coat takes from the base what it reflects: a white surface in a uniform white-balanced sky stays
/// no brighter than the sky. Skips with no GPU.
#[test]
fn needs_gpu_a_coat_creates_no_energy() {
    let Some(renderer) = skip_or_renderer("a_coat_creates_no_energy") else {
        return;
    };
    let with = |coat| {
        let mut s = scene(vec![centred([1.0; 3], [0.5, 0.0, 0.0], coat)]);
        s.environment = Some(sky(0.5));
        s
    };
    let bare = renderer.render(&with([0.0, 0.0]), size()).expect("bare");
    let coated = renderer.render(&with([1.0, 0.05]), size()).expect("coated");
    let sky_byte = srgb8_from_linear(0.5);
    assert!(
        f32::from(brightest(&coated)) <= sky_byte + 1.0,
        "brightest {} against a sky of {sky_byte}",
        brightest(&coated)
    );
    for x in [C - 30, C, C + 30] {
        let (a, b) = (px(&bare, x, C), px(&coated, x, C));
        for c in 0..3 {
            assert!(a[c].abs_diff(b[c]) <= 6, "at {x}: {a:?} against {b:?}");
        }
    }
}

/// A point light leaves a small bright highlight in the coat over a rough base. Skips with no GPU.
#[test]
fn needs_gpu_a_coat_highlights_a_point_light() {
    let Some(renderer) = skip_or_renderer("a_coat_highlights_a_point_light") else {
        return;
    };
    let with = |coat| {
        let mut s = scene(vec![centred([0.2; 3], [0.9, 0.0, 0.0], coat)]);
        s.lights = vec![lamp(1.0)];
        s
    };
    let bare = renderer.render(&with([0.0, 0.0]), size()).expect("bare");
    let coated = renderer.render(&with([1.0, 0.15]), size()).expect("coated");
    let (a, b) = (px(&bare, C, C)[0], px(&coated, C, C)[0]);
    assert!(b > a.saturating_add(30), "highlight {b} over {a}");
}

/// The sun, as a point and as a disc, and a spot light leave a highlight in the coat where it mirrors
/// them to the eye; a surface the sun is behind gains nothing. Skips with no GPU.
#[test]
fn needs_gpu_a_coat_highlights_the_sun_and_a_spot_light() {
    let Some(renderer) = skip_or_renderer("a_coat_highlights_the_sun_and_a_spot_light") else {
        return;
    };
    let ball = |coat| scene(vec![centred([0.2; 3], [0.9, 0.0, 0.0], coat)]);
    let pair = |light: &dyn Fn(&mut RenderScene)| {
        [[0.0, 0.0], [1.0, 0.15]].map(|coat| {
            let mut s = ball(coat);
            light(&mut s);
            renderer.render(&s, size()).expect("frame")
        })
    };
    let sun = |travel: Vec3, degrees: f32| {
        pair(&move |s: &mut RenderScene| {
            let mut sun = test_sun(travel, Vec3::ONE, 0.002);
            sun.angular_radius = degrees.to_radians();
            s.sun = Some(sun);
        })
    };
    let spot = pair(&|s| {
        s.spot_lights = vec![SpotLightData {
            position: Vec3::ZERO,
            direction: Vec3::NEG_Z,
            color: Vec3::ONE,
            intensity: 1.0,
            range: 40.0,
            cos_inner: 0.95,
            cos_outer: 0.9,
            dynamic: false,
            shadow: None,
            scatter: 0.0,
        }];
    });
    let mut dim = Vec::new();
    for (light, [bare, coated]) in [
        ("point sun", sun(Vec3::NEG_Z, 0.0)),
        ("disc sun", sun(Vec3::NEG_Z, 2.0)),
        ("spot", spot),
    ] {
        let (a, b) = (px(&bare, C, C)[0], px(&coated, C, C)[0]);
        if b <= a.saturating_add(30) {
            dim.push((light, a, b));
        }
    }
    assert!(dim.is_empty(), "no highlight (bare, coated): {dim:?}");
    for degrees in [0.0, 2.0] {
        let [bare, coated] = sun(Vec3::Z, degrees);
        let difference = largest_difference(&bare, &coated);
        assert!(
            difference <= 1,
            "sun behind, {degrees} degrees: {difference}"
        );
    }
}

/// A black metal base reflects next to nothing, so what shows is the coat's: the sky, and the wall a
/// box probe holds. Skips with no GPU.
#[test]
fn needs_gpu_a_coat_reflects_the_sky_and_a_probe() {
    let Some(renderer) = skip_or_renderer("a_coat_reflects_the_sky_and_a_probe") else {
        return;
    };
    let sphere = |coat| {
        let mut s = scene(vec![centred([0.0; 3], [0.9, 1.0, 0.0], coat)]);
        s.environment = Some(vivid_env(1.0));
        s
    };
    let bare = renderer.render(&sphere([0.0, 0.0]), size()).expect("bare");
    let coated = renderer
        .render(&sphere([1.0, 0.05]), size())
        .expect("coated");
    let (a, b) = (px(&bare, C, C)[1], px(&coated, C, C)[1]);
    assert!(b > a.saturating_add(15), "sky in the coat: {b} over {a}");

    let size = FrameSize::native(64, 64);
    let floor = |coat| probe_floor([0.0; 3], [0.9, 1.0, 0.0], coat);
    let bare = renderer.render(&floor([0.0, 0.0]), size).expect("bare");
    let coated = renderer.render(&floor([1.0, 0.05]), size).expect("coated");
    let (a, b) = (px(&bare, 32, 32)[0], px(&coated, 32, 32)[0]);
    assert!(b > a.saturating_add(20), "wall in the coat: {b} over {a}");
}

/// A floor under a blue sky and an emissive red wall, inside one box probe.
fn probe_floor(albedo: [f32; 3], material: [f32; 3], coat: [f32; 2]) -> RenderScene {
    let mut scene = RenderScene::empty((64, 64));
    scene.post = Some(exact_post());
    scene.environment = Some(EnvironmentData {
        sky_zenith: [0.05, 0.1, 0.9],
        sky_horizon: [0.05, 0.1, 0.9],
        sky_ground: [0.05, 0.1, 0.9],
        ..sky(0.0)
    });
    let eye = Vec3::new(0.0, 2.0, 4.0);
    scene.camera = crate::scene::RenderCamera {
        view: Mat4::look_at_rh(eye, Vec3::ZERO, Vec3::Y),
        projection: Mat4::perspective_rh(60.0_f32.to_radians(), 1.0, 0.1, 100.0),
        position: eye,
    };
    let mut floor = slab(Vec3::ZERO, 1.0, albedo);
    floor.shape = MeshShape::Plane;
    floor.model = Mat4::from_scale(Vec3::new(30.0, 1.0, 30.0));
    floor.material = material;
    floor.coat = coat;
    floor.cast_shadows = false;
    let mut wall = slab(Vec3::ZERO, 1.0, [1.0, 0.0, 0.0]);
    wall.model = Mat4::from_translation(Vec3::new(0.0, 4.0, -6.1))
        * Mat4::from_scale(Vec3::new(30.0, 8.0, 0.2));
    wall.material = [1.0, 0.0, 4.0];
    scene.meshes = vec![wall, floor].into();
    scene.probes = vec![crate::ProbeData {
        entity: ludion_core::ids::EntityId::new(1, 0),
        position: Vec3::new(0.0, 4.0, 0.0),
        world_position: Vec3::new(0.0, 4.0, 0.0),
        rotation: ludion_core::math::glam::Quat::IDENTITY,
        volume: crate::ProbeVolume::Box {
            extent: Vec3::new(15.0, 5.0, 6.0),
        },
        blend: 0.0,
        priority: 0,
    }];
    scene
}

/// Below half strength the coat's indirect lobe is computed in the scene pass, from half up by the
/// `reflections` pass: the two agree across the switch, under the sky and beside a probe. Skips with no
/// GPU.
#[test]
fn needs_gpu_the_two_indirect_paths_of_a_coat_agree() {
    let Some(renderer) = skip_or_renderer("the_two_indirect_paths_of_a_coat_agree") else {
        return;
    };
    let sphere = |strength| {
        let mut s = scene(vec![centred(
            [0.5, 0.2, 0.1],
            [0.5, 0.0, 0.0],
            [strength, 0.1],
        )]);
        s.lights = vec![lamp(0.5)];
        s.environment = Some(vivid_env(1.0));
        s
    };
    let low = renderer.render(&sphere(0.49), size()).expect("0.49");
    let high = renderer.render(&sphere(0.51), size()).expect("0.51");
    let difference = largest_difference(&low, &high);
    assert!(difference <= 3, "sky: {difference}");

    let size = FrameSize::native(64, 64);
    let floor = |strength| probe_floor([0.3; 3], [0.2, 1.0, 0.0], [strength, 0.05]);
    let low = renderer.render(&floor(0.49), size).expect("0.49");
    let high = renderer.render(&floor(0.51), size).expect("0.51");
    let difference = largest_difference(&low, &high);
    assert!(difference <= 3, "probe: {difference}");
}

/// A unit quad facing the camera, 3 units ahead, drawn from `asset`.
fn quad_scene(asset: MeshData, turn_degrees: f32, coat: [f32; 2]) -> RenderScene {
    let model = Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0))
        * Mat4::from_rotation_y(turn_degrees.to_radians());
    let mut quad = slab(Vec3::ZERO, 1.0, [0.0; 3]);
    quad.shape = MeshShape::Asset(0);
    quad.model = model;
    quad.normal_matrix = Mat3::from_mat4(model);
    quad.material = [0.9, 1.0, 0.0];
    quad.coat = coat;
    quad.cast_shadows = false;
    let mut s = scene(vec![quad]);
    s.mesh_assets.push(Arc::new(asset));
    s.lights = vec![lamp(0.4)];
    s
}

/// The coat lies on the interpolated surface: a normal map leaves its highlight where it was. Skips
/// with no GPU.
#[test]
fn needs_gpu_a_normal_map_does_not_move_a_coat_highlight() {
    let Some(renderer) = skip_or_renderer("a_normal_map_does_not_move_a_coat_highlight") else {
        return;
    };
    let flat = MeshData {
        textures: None,
        ..normal_mapped_quad(0xC0A7_0001)
    };
    let mapped = normal_mapped_quad(0xC0A7_0002);
    let render = |asset: &MeshData, coat| {
        renderer
            .render(&quad_scene(asset.clone(), 0.0, coat), size())
            .expect("frame")
    };
    let plain = render(&flat, [1.0, 0.2]);
    let bumped = render(&mapped, [1.0, 0.2]);
    let bare = render(&flat, [0.0, 0.0]);
    assert!(
        px(&plain, C, C)[0] > px(&bare, C, C)[0].saturating_add(30),
        "control: the coat highlights"
    );
    let difference = largest_difference(&plain, &bumped);
    assert!(difference <= 1, "{difference}");
}

/// A double-sided back face carries its coat as its front twin does. Skips with no GPU.
#[test]
fn needs_gpu_a_coated_back_face_matches_its_front() {
    let Some(renderer) = skip_or_renderer("a_coated_back_face_matches_its_front") else {
        return;
    };
    let asset = MeshData {
        textures: None,
        double_sided: true,
        ..normal_mapped_quad(0xC0A7_0003)
    };
    let render = |turn, coat| {
        renderer
            .render(&quad_scene(asset.clone(), turn, coat), size())
            .expect("frame")
    };
    let front = render(0.0, [1.0, 0.2]);
    let back = render(180.0, [1.0, 0.2]);
    assert!(
        px(&back, C, C)[0]
            > render(180.0, [0.0, 0.0]).rgba[((C * PX + C) * 4) as usize].saturating_add(30),
        "control: the back face highlights"
    );
    let difference = largest_difference(&front, &back);
    assert!(difference <= 1, "{difference}");
}

/// A coated blended mesh at opacity 1 matches its opaque twin. Skips with no GPU.
#[test]
fn needs_gpu_an_opaque_alpha_coated_mesh_matches_its_opaque_twin() {
    let Some(renderer) = skip_or_renderer("an_opaque_alpha_coated_mesh_matches_its_opaque_twin")
    else {
        return;
    };
    for strength in [0.3, 1.0] {
        let instance = centred([0.5, 0.2, 0.1], [0.3, 0.0, 0.0], [strength, 0.15]);
        let lit = |mut s: RenderScene| {
            s.lights = vec![lamp(0.5)];
            s.environment = Some(vivid_env(1.0));
            s
        };
        let opaque = lit(scene(vec![instance]));
        let mut blended = lit(scene(vec![]));
        blended.blended = vec![BlendedMesh {
            instance,
            mode: BlendMode::Alpha,
            lit: true,
            nearest: false,
            group: 0,
        }];
        let want = renderer.render(&opaque, size()).expect("opaque");
        let got = renderer.render(&blended, size()).expect("blended");
        for x in [C - 25, C, C + 25] {
            let (a, b) = (px(&got, x, C), px(&want, x, C));
            for c in 0..3 {
                assert!(
                    a[c].abs_diff(b[c]) <= 3,
                    "{strength} at {x}: {a:?} against {b:?}"
                );
            }
        }
    }
}

/// Rain's film sits on the coat: a full coat keeps the base's albedo, and a rough coat turns glossy.
/// Skips with no GPU.
#[test]
fn needs_gpu_rain_wets_the_coat_and_not_the_base() {
    let Some(renderer) = skip_or_renderer("rain_wets_the_coat_and_not_the_base") else {
        return;
    };
    // A 30 m cube whose near face, 4 m ahead, faces the camera; no occlusion, so exposure is 1.
    let face = |albedo: [f32; 3], coat, wetness| {
        let mut face = slab(Vec3::new(0.0, 0.0, -19.0), 30.0, albedo);
        face.material = [0.8, 0.0, 0.0];
        face.coat = coat;
        face.cast_shadows = false;
        let mut s = scene(vec![face]);
        s.rain = Some(crate::rain::RainData {
            occlusion: false,
            ..rain::wet_rain(wetness)
        });
        s
    };
    let render = |s: RenderScene| renderer.render(&s, size()).expect("frame");
    let ambient = |coat, wetness| {
        let mut s = face([0.5; 3], coat, wetness);
        s.ambient = [0.5; 3];
        px(&render(s), C, C)[0]
    };
    assert!(
        ambient([0.0, 0.0], 1.0) < ambient([0.0, 0.0], 0.0).saturating_sub(3),
        "control: an uncoated face darkens"
    );
    let (dry, wet) = (ambient([1.0, 0.8], 0.0), ambient([1.0, 0.8], 1.0));
    assert!(dry.abs_diff(wet) <= 1, "coated base: {dry} dry, {wet} wet");

    let peak = |wetness| {
        let mut s = face([0.0; 3], [1.0, 0.8], wetness);
        s.lights = vec![lamp(1.0)];
        px(&render(s), C, C)[0]
    };
    let (dry, wet) = (peak(0.0), peak(1.0));
    assert!(
        wet > dry.saturating_add(20),
        "coat highlight: {dry} dry, {wet} wet"
    );
}

/// The viewmodel draws its coat. Skips with no GPU.
#[test]
fn needs_gpu_a_coated_viewmodel_mesh_draws() {
    let Some(renderer) = skip_or_renderer("a_coated_viewmodel_mesh_draws") else {
        return;
    };
    let size = FrameSize::native(64, 64);
    let gun = |coat| {
        let mut s = RenderScene::empty((64, 64));
        s.camera = origin_camera(64, 64);
        s.ambient = [0.0; 3];
        s.post = Some(exact_post());
        s.environment = Some(vivid_env(1.0));
        viewmodel::add_gun(&mut s);
        let mut gun = s.meshes.pop().expect("the gun");
        gun.material = [0.9, 1.0, 0.0];
        gun.color = [0.0, 0.0, 0.0, 1.0];
        gun.coat = coat;
        s.meshes.push(gun);
        s
    };
    let bare = renderer.render(&gun([0.0, 0.0]), size).expect("bare");
    let coated = renderer.render(&gun([1.0, 0.05]), size).expect("coated");
    let (a, b) = (px(&bare, 32, 32)[1], px(&coated, 32, 32)[1]);
    assert!(b > a.saturating_add(15), "the gun's coat: {b} over {a}");
}

/// A probe capture draws no coat. Two renderers, so no capture is served from the other's. Skips with
/// no GPU.
#[test]
fn needs_gpu_a_probe_captures_no_coat() {
    let (Some(a), Some(b)) = (
        skip_or_renderer("a_probe_captures_no_coat"),
        skip_or_renderer("a_probe_captures_no_coat"),
    ) else {
        return;
    };
    let with = |coat| {
        let mut s = crate::probe_capture::tests::lit_scene();
        s.meshes = vec![ball(
            Vec3::new(2.0, 0.0, 0.0),
            2.0,
            [0.5, 0.2, 0.1],
            [0.3, 0.0, 0.0],
            coat,
        )]
        .into();
        s.probes = vec![crate::probe_capture::tests::probe_at(1, Vec3::ZERO)];
        s
    };
    crate::probe_capture::tests::resolve(&a, &with([0.0, 0.0]));
    crate::probe_capture::tests::resolve(&b, &with([1.0, 0.05]));
    assert!(
        crate::probe_capture::tests::array_bytes(&a)
            == crate::probe_capture::tests::array_bytes(&b),
        "the capture changed with the coat"
    );
}

/// A coated mesh in the frame draws every opaque mesh through the coated twins; an uncoated one stays
/// within a rounding step of itself alone. Skips with no GPU.
#[test]
fn needs_gpu_an_uncoated_mesh_beside_a_coated_one_keeps_its_look() {
    let Some(renderer) = skip_or_renderer("an_uncoated_mesh_beside_a_coated_one_keeps_its_look")
    else {
        return;
    };
    let left = ball(
        Vec3::new(-1.4, 0.0, -5.0),
        2.0,
        [0.5, 0.2, 0.1],
        [0.3, 0.0, 0.0],
        [0.0; 2],
    );
    let right = ball(
        Vec3::new(1.4, 0.0, -5.0),
        2.0,
        [0.1, 0.2, 0.5],
        [0.3, 0.0, 0.0],
        [1.0, 0.1],
    );
    let lit = |meshes| {
        let mut s = scene(meshes);
        s.lights = vec![lamp(1.0)];
        s.environment = Some(vivid_env(1.0));
        s
    };
    let alone = renderer.render(&lit(vec![left]), size()).expect("alone");
    let beside = renderer
        .render(&lit(vec![left, right]), size())
        .expect("beside");
    for y in 0..PX {
        for x in 0..C - 8 {
            let (a, b) = (px(&alone, x, y), px(&beside, x, y));
            for c in 0..3 {
                assert!(a[c].abs_diff(b[c]) <= 1, "at {x},{y}: {a:?} against {b:?}");
            }
        }
    }
}
