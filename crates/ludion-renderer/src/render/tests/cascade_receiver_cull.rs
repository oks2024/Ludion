//! Each cascade's cull keeps casters with its caster box, the drawn box narrowed to the region its
//! texels are read from: the frame is byte-identical to the drawn-box cull, and fewer casters draw.

use super::*;

const SIZE: (u32, u32) = (96, 96);

/// Mesh indices of the pillars outside the frustum whose shadows fall into view.
const PILLARS: [usize; 3] = [1, 2, 3];
/// Mesh indices of the casters whose shadows cannot reach the view.
const FAR_OUT: [usize; 3] = [4, 5, 6];

/// A four-cascade low sun travelling across the view (`side` picks +x or −x) and toward −Z, over a
/// ground; a pillar behind the camera and one outside each side of the frustum, whose shadows fall
/// into view; three casters far outside; and a grid of small cubes in and around the view.
fn scene(side: f32, angular_radius: f32) -> RenderScene {
    let mut scene = RenderScene::empty(SIZE);
    let eye = Vec3::new(0.0, 1.5, 0.0);
    let pitch = 15.0_f32.to_radians();
    scene.camera = crate::scene::RenderCamera {
        view: Mat4::look_to_rh(eye, Vec3::new(0.0, -pitch.sin(), -pitch.cos()), Vec3::Y),
        projection: Mat4::perspective_rh(
            50.0_f32.to_radians(),
            crate::scene::aspect_ratio(SIZE),
            0.1,
            1000.0,
        ),
        position: eye,
    };
    let mut sun = test_sun(Vec3::new(0.6 * side, -0.35, -0.7), Vec3::splat(3.0), 0.002);
    sun.angular_radius = angular_radius;
    sun.cascades = Some(crate::scene::SunCascadeConfig {
        count: 4,
        shadow_distance: 60.0,
        splits: None,
        shadow_near: -60.0,
        shadow_far: 60.0,
    });
    scene.sun = Some(sun);
    scene.meshes.push(ground(400.0));
    let pillar = Vec3::new(0.6, 4.0, 0.6);
    for at in [
        Vec3::new(-5.0 * side, 2.0, 3.0),
        Vec3::new(-8.0, 2.0, -6.0),
        Vec3::new(8.0, 2.0, -6.0),
    ] {
        scene.meshes.push(cube(at, pillar, [0.8; 4]));
    }
    for at in [
        Vec3::new(-300.0, 0.5, -30.0),
        Vec3::new(300.0, 0.5, -30.0),
        Vec3::new(0.0, 0.5, 250.0),
    ] {
        scene.meshes.push(cube(at, Vec3::ONE, [0.8; 4]));
    }
    for x in (-60..=60).step_by(8) {
        for z in (-80..=16).step_by(8) {
            scene.meshes.push(cube(
                Vec3::new(x as f32 + 1.5, 0.4, z as f32 - 2.5),
                Vec3::splat(0.8),
                [0.7, 0.7, 0.9, 1.0],
            ));
        }
    }
    scene
}

fn renderer(name: &str) -> Option<Renderer> {
    let mut renderer = sun_renderer(name, 256, 5)?;
    renderer.set_frustum_culling(true);
    Some(renderer)
}

/// [`renderer`] at a 2048 tile: the 20-texel filter margin shrinks below the lookup holes the pad
/// closes, so a fragment-only region visibly drops their casters.
fn fine_renderer(name: &str) -> Option<Renderer> {
    let mut renderer = sun_renderer(name, 2048, 5)?;
    renderer.set_frustum_culling(true);
    Some(renderer)
}

/// The oracle's per-cascade caster lists for `fit`, with its caster boxes or (`reference`) its drawn
/// boxes.
fn casters(scene: &RenderScene, fit: &SunCascades, reference: bool) -> Vec<Vec<u32>> {
    let mut fit = *fit;
    if reference {
        for cascade in &mut fit.cascades {
            cascade.caster_space = cascade.light_space;
        }
    }
    let bounds = instance_bounds(&scene.meshes.slice(..), &[], &scene.bone_palette);
    crate::sun_cascade::sun_cascade_casters(&fit, &bounds)
}

/// **The caster box draws the same bytes.** With PCSS off and on, and the sun crossing either way,
/// the frame culled with each cascade's caster box equals the frame culled with its drawn box. The
/// oracle confirms the off-frustum pillars stay drawn and the caster box drops casters the drawn
/// box keeps.
#[test]
fn needs_gpu_cascade_caster_box_draws_identical_bytes() {
    let Some(renderer) = renderer("cascade_caster_box_draws_identical_bytes") else {
        return;
    };
    let size = FrameSize::native(SIZE.0, SIZE.1);
    for side in [1.0, -1.0] {
        for angular_radius in [0.0, 3.0_f32.to_radians()] {
            let label = format!("side {side} angular radius {angular_radius}");
            let scene = scene(side, angular_radius);
            let fit = fit_sun_cascades(&scene, &renderer.quality_params, false).expect("a fit");
            let (tight, reference) = (casters(&scene, &fit, false), casters(&scene, &fit, true));
            // The pillar behind the camera, and the one on the side the sun comes from.
            let into_view = [PILLARS[0], if side > 0.0 { PILLARS[1] } else { PILLARS[2] }];
            for pillar in into_view {
                assert!(
                    tight.iter().any(|kept| kept.contains(&(pillar as u32))),
                    "{label}: the caster box drops pillar {pillar}, whose shadow falls into view"
                );
            }
            let (kept, kept_reference): (usize, usize) = (
                tight.iter().map(Vec::len).sum(),
                reference.iter().map(Vec::len).sum(),
            );
            assert!(kept < kept_reference, "{label}: {kept} vs {kept_reference}");

            renderer.cascade_cull.set(CascadeCull::Drawn);
            let wide = renderer.render(&scene, size).expect("reference");
            renderer.cascade_cull.set(CascadeCull::CasterBox);
            let narrow = renderer.render(&scene, size).expect("caster box");
            assert!(
                wide.rgba == narrow.rgba,
                "{label}: the caster box moved a byte"
            );
        }
    }
}

/// **The far cascade draws fewer casters.** The GPU cull's `cascade_3` count drops under the caster
/// box, and no cascade keeps a caster whose shadow cannot reach the view.
#[test]
fn needs_gpu_cascade_caster_box_culls_the_far_cascade() {
    let Some(renderer) = renderer("cascade_caster_box_culls_the_far_cascade") else {
        return;
    };
    let size = FrameSize::native(SIZE.0, SIZE.1);
    let scene = scene(1.0, 0.0);
    renderer.set_cull_stats(true);
    let far_cascade = |reference: bool| {
        renderer.cascade_cull.set(if reference {
            CascadeCull::Drawn
        } else {
            CascadeCull::CasterBox
        });
        renderer.render(&scene, size).expect("render");
        let samples = renderer.collect_cull_stats(true);
        assert_eq!(samples.len(), 1);
        samples[0]
            .iter()
            .find(|view| view.name == "cascade_3")
            .expect("a cascade_3 view")
            .drawn
    };
    let (wide, narrow) = (far_cascade(true), far_cascade(false));
    renderer.cascade_cull.set(CascadeCull::CasterBox);
    assert!(narrow < wide, "cascade_3 draws {narrow} vs {wide}");

    let fit = fit_sun_cascades(&scene, &renderer.quality_params, false).expect("a fit");
    let tight = casters(&scene, &fit, false);
    assert_eq!(
        narrow as usize,
        tight[3].len(),
        "the GPU keeps the oracle's casters"
    );
    for far in FAR_OUT {
        assert!(
            tight.iter().all(|kept| !kept.contains(&(far as u32))),
            "caster {far} is drawn"
        );
    }
}

/// The cascades a sun lookup at view depth `depth` reads: the first whose far exceeds it, and the
/// next one inside the last tenth of its slice.
fn read_cascades(fit: &SunCascades, depth: f32) -> Vec<usize> {
    let cascades = &fit.cascades[..fit.count as usize];
    let Some(k) = cascades.iter().position(|c| depth < c.far) else {
        return Vec::new();
    };
    let c = &cascades[k];
    if k + 1 < cascades.len() && depth >= c.far - 0.1 * (c.far - c.near) {
        vec![k, k + 1]
    } else {
        vec![k]
    }
}

/// The one cascade a shadowed particle's tap at view depth `depth` reads (`sun_tap`: the first whose
/// far exceeds it, no seam band).
fn tap_cascade(fit: &SunCascades, depth: f32) -> Vec<usize> {
    let cascades = &fit.cascades[..fit.count as usize];
    cascades
        .iter()
        .position(|c| depth < c.far)
        .into_iter()
        .collect()
}

/// Whether a lookup at `point` with mesh `caster` between it and the sun is the hole the lookup pad
/// closes: every cascade `read` names for the point keeps the caster under its caster box, and the
/// region of on-screen fragments alone drops it from one of them.
fn exercises_the_pad(
    renderer: &Renderer,
    scene: &RenderScene,
    point: Vec3,
    caster: usize,
    read: fn(&SunCascades, f32) -> Vec<usize>,
) -> bool {
    let fit = fit_sun_cascades(scene, &renderer.quality_params, false).expect("a fit");
    let depth = -scene.camera.view.transform_point3(point).z;
    let read = read(&fit, depth);
    let mut fragment_only = fit;
    let spaces = crate::sun_cascade::fragment_only_caster_spaces(
        scene,
        &fit,
        renderer.quality_params.shadow_map_size,
    );
    for (cascade, space) in fragment_only.cascades.iter_mut().zip(spaces) {
        cascade.caster_space = space;
    }
    let (kept, dropped) = (
        casters(scene, &fit, false),
        casters(scene, &fragment_only, false),
    );
    let caster = caster as u32;
    !read.is_empty()
        && read.iter().all(|&k| kept[k].contains(&caster))
        && read.iter().any(|&k| !dropped[k].contains(&caster))
}

/// The world point on the camera ray through `ndc` at view depth `depth`.
fn on_ray(scene: &RenderScene, ndc: (f32, f32), depth: f32) -> Vec3 {
    let view = scene
        .camera
        .projection
        .inverse()
        .project_point3(Vec3::new(ndc.0, ndc.1, 0.5));
    scene
        .camera
        .view
        .inverse()
        .transform_point3(view * (depth / -view.z))
}

fn l_sun(scene: &RenderScene) -> Vec3 {
    -scene.sun.as_ref().expect("a sun").direction
}

/// Whether the fragment-only boxes draw other bytes than the drawn boxes.
fn differs_without_the_pad(renderer: &Renderer, scene: &RenderScene) -> bool {
    let size = FrameSize::native(SIZE.0, SIZE.1);
    let render = |mode| {
        renderer.cascade_cull.set(mode);
        renderer.render(scene, size).expect("render").rgba
    };
    let reference = render(CascadeCull::Drawn);
    let bare = render(CascadeCull::FragmentOnly);
    renderer.cascade_cull.set(CascadeCull::CasterBox);
    reference != bare
}

/// Renders `scene` once per cull mode and asserts the pad is both safe and needed: the caster boxes
/// draw the drawn-box reference's bytes, and the fragment-only boxes (no pad) draw others.
fn assert_pad_is_needed(renderer: &Renderer, scene: &RenderScene, label: &str) {
    let size = FrameSize::native(SIZE.0, SIZE.1);
    let render = |mode| {
        renderer.cascade_cull.set(mode);
        renderer.render(scene, size).expect("render")
    };
    let reference = render(CascadeCull::Drawn);
    let padded = render(CascadeCull::CasterBox);
    let bare = render(CascadeCull::FragmentOnly);
    renderer.cascade_cull.set(CascadeCull::CasterBox);
    assert!(
        reference.rgba == padded.rgba,
        "{label}: the caster box moved a byte"
    );
    assert!(
        reference.rgba != bare.rgba,
        "{label}: the fragment-only boxes draw the same bytes, so the pad is not needed here"
    );
}

/// **A shadowed particle past the screen edge keeps its caster.** A lit, shadowed 2 m particle whose
/// centre sits 0.9 radii outside the frustum, part of it on screen, under a caster off the frustum:
/// the fragment-only region drops that caster, the padded one keeps it, and the frame is identical.
#[test]
fn needs_gpu_cascade_caster_box_keeps_a_shadowed_particles_caster() {
    let Some(renderer) = fine_renderer("cascade_caster_box_keeps_a_shadowed_particles_caster")
    else {
        return;
    };
    let radius = 2.0;
    let base = scene(1.0, 0.0);
    let fit = fit_sun_cascades(&base, &renderer.quality_params, false).expect("a fit");
    let edges = [-1.0, 0.0, 1.0]
        .into_iter()
        .flat_map(|x| [-1.0, 0.0, 1.0].map(|y| (x, y)))
        .filter(|&edge| edge != (0.0, 0.0));
    let found = fit.cascades[..4]
        .iter()
        .flat_map(|c| [0.5, 0.85].map(|t| c.near + t * (c.far - c.near)))
        .flat_map(|depth| edges.clone().map(move |edge| (depth, edge)))
        .find_map(|(depth, (x, y))| {
            let edge = on_ray(&base, (x, y), depth);
            let middle = on_ray(&base, (0.0, 0.0), depth);
            let centre = edge + (edge - middle).normalize() * 0.9 * radius;
            let mut scene = base.clone();
            let mut glow = particle(centre, 2.0 * radius, [1.0, 0.9, 0.8, 1.0], 0.0);
            glow.lit = true;
            glow.shadowed = true;
            scene.particles.push(glow);
            scene.meshes.push(cube(
                centre + l_sun(&scene) * 4.0,
                Vec3::splat(0.5),
                [0.8; 4],
            ));
            let caster = scene.meshes.len() - 1;
            // A particle whose visible part is too small can lose its caster and still draw the same
            // pixels: keep the placements where the hole changes the frame.
            (exercises_the_pad(&renderer, &scene, centre, caster, tap_cascade)
                && differs_without_the_pad(&renderer, &scene))
            .then_some(scene)
        })
        .expect("a particle centre whose caster only the pad keeps");
    assert_pad_is_needed(&renderer, &found, "shadowed particle");
}

/// A large wrap box near a split under the low sun: one of its unlit faces' lift points lands in the
/// neighbouring slice, under a caster only that lifted point sees. The face is on screen and takes
/// `-wrap < n·l <= 0.2`, so `wrap_band` runs with a large lift. `blended` makes the box a lit blended
/// mesh. The fragment-only region drops the caster, the padded one keeps it, and the frame is
/// identical to the drawn-box reference while the fragment-only frame is not.
fn wrap_lift_keeps_its_caster(name: &str, blended: bool) {
    let Some(renderer) = fine_renderer(name) else {
        return;
    };
    let wrap = 1.0;
    let base = scene(1.0, 0.0);
    let fit = fit_sun_cascades(&base, &renderer.quality_params, false).expect("a fit");
    let l = l_sun(&base);
    let half = Vec3::new(3.0, 1.0, 3.0);
    let faces = [Vec3::X, Vec3::NEG_X, Vec3::Z, Vec3::NEG_Z, Vec3::Y];
    let found = fit.cascades[..3]
        .iter()
        .flat_map(|c| [-4.0, -2.0, 2.0, 4.0, 6.0].map(|offset| c.far + offset))
        .flat_map(|depth| [-0.9, -0.6, 0.6, 0.9].map(|x| (depth, x)))
        .flat_map(|(depth, x)| [-0.9, -0.5, 0.0].map(|y| (depth, (x, y))))
        .flat_map(|at| faces.map(|n| (at, n)))
        .find_map(|((depth, ndc), n)| {
            let ground_point = on_ray(&base, ndc, depth);
            let centre = Vec3::new(ground_point.x, half.y, ground_point.z);
            let face = centre + n * half;
            let eye = base.camera.position;
            let nl = n.dot(l);
            if !(-wrap < nl && nl <= 0.2) || n.dot(eye - face) <= 0.0 {
                return None;
            }
            let lift = 2.0 * l.abs().dot(half) * (1.0 - nl.max(0.0));
            let lifted = face + l * lift;
            let mut scene = base.clone();
            let mut wrapped = cube(centre, 2.0 * half, [0.9, 0.85, 0.8, 1.0]);
            wrapped.wrap = wrap;
            if blended {
                wrapped.cast_shadows = false;
                scene.blended.push(crate::scene::BlendedMesh {
                    instance: wrapped,
                    mode: crate::scene::BlendMode::Alpha,
                    lit: true,
                    nearest: false,
                    group: 0,
                });
            } else {
                scene.meshes.push(wrapped);
            }
            scene
                .meshes
                .push(cube(lifted + l * 1.0, Vec3::splat(0.4), [0.8; 4]));
            let caster = scene.meshes.len() - 1;
            exercises_the_pad(&renderer, &scene, lifted, caster, read_cascades).then_some(scene)
        })
        .expect("a wrap lift whose caster only the pad keeps");
    assert_pad_is_needed(&renderer, &found, name);
}

/// **A wrap band lifted across a cascade split keeps its caster** (an opaque wrap mesh).
#[test]
fn needs_gpu_cascade_caster_box_keeps_a_wrap_lifts_caster() {
    wrap_lift_keeps_its_caster("cascade_caster_box_keeps_a_wrap_lifts_caster", false);
}

/// **The same for a lit blended wrap mesh.**
#[test]
fn needs_gpu_cascade_caster_box_keeps_a_blended_wrap_lifts_caster() {
    wrap_lift_keeps_its_caster("cascade_caster_box_keeps_a_blended_wrap_lifts_caster", true);
}

/// **A shadowed rain keeps every full box.** Its drops and splashes take a shadow tap with no cheap
/// bound, so every cascade culls with its drawn box and the frame is trivially identical.
#[test]
fn needs_gpu_cascade_caster_box_falls_back_under_a_shadowed_rain() {
    let Some(renderer) = renderer("cascade_caster_box_falls_back_under_a_shadowed_rain") else {
        return;
    };
    let mut scene = scene(1.0, 0.0);
    scene.rain = Some(crate::rain::RainData {
        radius: 16.0,
        height: [-6.0, 14.0],
        cell: 4.0,
        fall_speed: [7.0, 9.0],
        wind: [1.2, 0.0, 0.4],
        gust: 0.15,
        drop_width: 0.02,
        streak: 1.0,
        color: [0.55, 0.6, 0.65, 0.6],
        lit: true,
        medium: 1.0,
        occlusion: false,
        wetness: 0.0,
        ripples: 0.0,
        splash_rate: 0.0,
        shadowed: true,
        backlight: 0.0,
        seed: 0,
        time_s: 3.25,
        per_tile: 96,
    });
    let fit = fit_sun_cascades(&scene, &renderer.quality_params, false).expect("a fit");
    for cascade in &fit.cascades[..4] {
        assert_eq!(
            cascade.caster_space, cascade.light_space,
            "the fallback is taken"
        );
    }
    // No pad: the full box is why rain needs none. A GPU negative is not possible (the procedural drops
    // are too sparse); `sun_cascade`'s `a_rain_drops_base_outside_the_side_needs_the_full_box` shows
    // the hole on the CPU.
    let size = FrameSize::native(SIZE.0, SIZE.1);
    renderer.cascade_cull.set(CascadeCull::Drawn);
    let reference = renderer.render(&scene, size).expect("reference");
    renderer.cascade_cull.set(CascadeCull::CasterBox);
    let boxed = renderer.render(&scene, size).expect("caster box");
    assert!(reference.rgba == boxed.rgba, "shadowed rain: moved a byte");
}

/// **The shafts' march from the eye keeps its caster.** With shafts on, a caster just sun-side of
/// the eye shadows the march's first metres, in front of the near plane: slice 0's region reaches the
/// eye, so cascade 0 keeps it, and the frame is identical.
#[test]
fn needs_gpu_cascade_caster_box_keeps_the_casters_over_the_eye() {
    let Some(renderer) = fine_renderer("cascade_caster_box_keeps_the_casters_over_the_eye") else {
        return;
    };
    let mut scene = scene(1.0, 0.0);
    // A 1 m near plane puts the eye farther from the near slice than the filter margin reaches.
    scene.camera.projection = Mat4::perspective_rh(
        50.0_f32.to_radians(),
        crate::scene::aspect_ratio(SIZE),
        1.0,
        1000.0,
    );
    scene.post = Some(medium_post(0.05, 8.0));
    let eye = scene.camera.position;
    scene
        .meshes
        .push(cube(eye + l_sun(&scene) * 2.0, Vec3::splat(0.05), [0.8; 4]));
    let caster = scene.meshes.len() - 1;
    let chain = crate::graph::PostChain::for_scene(&scene)
        .masked(&renderer.quality, &renderer.quality_params);
    assert!(chain.shafts, "the frame runs the shafts pass");
    let fit = fit_sun_cascades(&scene, &renderer.quality_params, true).expect("a fit");
    let kept = casters(&scene, &fit, false);
    assert!(
        kept[0].contains(&(caster as u32)),
        "cascade 0 drops the caster over the eye"
    );
    let mut fragment_only = fit;
    fragment_only.cascades[0].caster_space = crate::sun_cascade::fragment_only_caster_spaces(
        &scene,
        &fit,
        renderer.quality_params.shadow_map_size,
    )[0];
    assert!(
        !casters(&scene, &fragment_only, false)[0].contains(&(caster as u32)),
        "the fragment-only region already keeps the caster over the eye"
    );
    assert_pad_is_needed(&renderer, &scene, "shafts");
}
