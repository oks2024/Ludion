//! Textured particles: the sheet cell replaces the analytic disc, its texel alpha is the coverage,
//! and an untextured particle beside a textured one keeps the old math. Soft particles fade by
//! their view-depth gap to the opaque scene. GPU tests.

use super::*;
use crate::scene::TextureImage;

const SIDE: u32 = 64;
const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const CLEAR: [u8; 4] = [0, 0, 0, 0];
const LEFT: [f32; 4] = [0.0, 0.0, 0.5, 1.0];
const RIGHT: [f32; 4] = [0.5, 0.0, 1.0, 1.0];

fn size() -> FrameSize {
    FrameSize::native(SIDE, SIDE)
}

/// A nearest-filtered `2 × 1` sheet of two premultiplied texels.
fn sheet(left: [u8; 4], right: [u8; 4], hash: u64) -> Arc<TextureImage> {
    Arc::new(TextureImage {
        width: 2,
        height: 1,
        rgba: [left, right].concat(),
        hash,
        filter_linear: false,
        premultiplied_on_load: false,
        mean: [1.0; 4],
    })
}

/// An empty frame under the exact post, the camera at the origin looking down −Z.
fn bare_scene() -> RenderScene {
    let mut scene = fog_scene(SIDE, SIDE);
    scene.meshes.clear();
    scene.post = Some(exact_post());
    scene
}

/// A white opaque alpha particle of diameter `size` at `center`, sampling `uv` of texture 0.
fn textured(center: Vec3, size: f32, uv: [f32; 4]) -> ParticleInstance {
    ParticleInstance {
        texture: Some(0),
        uv,
        ..particle(center, size, [1.0; 4], 0.0)
    }
}

fn centre(renderer: &Renderer, scene: &RenderScene) -> [u8; 3] {
    let image = renderer.render(scene, size()).expect("render");
    rgb_at(&image, SIDE / 2, SIDE / 2)
}

/// The left cell draws red, the right cell green.
#[test]
fn needs_gpu_a_sheet_cell_selects_the_colour() {
    let Some(renderer) = skip_or_renderer("a_sheet_cell_selects_the_colour") else {
        return;
    };
    let mut scene = bare_scene();
    scene.textures = vec![sheet(RED, GREEN, 0x7E57_0001)];
    scene.particles = vec![textured(Vec3::new(0.0, 0.0, -5.0), 3.0, LEFT)];
    let red = centre(&renderer, &scene);
    scene.particles[0].uv = RIGHT;
    let green = centre(&renderer, &scene);
    eprintln!("left cell {red:?}, right cell {green:?}");
    assert!(
        u16::from(red[0]) > u16::from(red[1]) + 100,
        "the left cell is not red: {red:?}"
    );
    assert!(
        u16::from(green[1]) > u16::from(green[0]) + 100,
        "the right cell is not green: {green:?}"
    );
}

/// A cell whose texel alpha is zero covers nothing: the bare frame shows through.
#[test]
fn needs_gpu_texel_alpha_is_the_coverage() {
    let Some(renderer) = skip_or_renderer("texel_alpha_is_the_coverage") else {
        return;
    };
    let mut scene = bare_scene();
    let bare = centre(&renderer, &scene);
    scene.textures = vec![sheet(RED, CLEAR, 0x7E57_0002)];
    scene.particles = vec![textured(Vec3::new(0.0, 0.0, -5.0), 3.0, RIGHT)];
    assert_eq!(centre(&renderer, &scene), bare);
}

/// Two textures interleaved in depth with untextured, additive, lit and streaked particles render
/// byte-identically twice and change the frame.
#[test]
fn needs_gpu_mixed_textured_particles_are_deterministic() {
    let Some(renderer) = skip_or_renderer("mixed_textured_particles_are_deterministic") else {
        return;
    };
    let mut scene = bare_scene();
    scene.lights = vec![point_light(Vec3::new(0.0, 0.0, -3.0), 2.0, 30.0)];
    let bare = renderer.render(&scene, size()).expect("bare");
    scene.textures = vec![
        sheet(RED, GREEN, 0x7E57_0003),
        sheet(GREEN, RED, 0x7E57_0004),
    ];
    let mut far = textured(Vec3::new(-0.8, 0.2, -9.0), 2.0, LEFT);
    far.lit = true;
    let mut mid = particle(Vec3::new(0.3, -0.2, -7.0), 1.5, [0.2, 0.5, 0.9, 0.7], 0.5);
    mid.additive = true;
    let mut near = textured(Vec3::new(0.5, 0.4, -6.0), 1.4, RIGHT);
    near.texture = Some(1);
    near.additive = true;
    let mut nearer = textured(Vec3::new(-0.4, -0.3, -5.0), 0.8, LEFT);
    nearer.streak = Vec3::new(0.6, 0.0, 0.0);
    let mut streak = particle(Vec3::new(0.0, 0.0, -4.5), 0.5, [1.0, 0.9, 0.6, 1.0], 0.0);
    streak.streak = Vec3::new(0.0, 0.5, 0.0);
    scene.particles = vec![near, streak, far, nearer, mid];

    let once = renderer.render(&scene, size()).expect("once");
    let twice = renderer.render(&scene, size()).expect("twice");
    assert_ne!(once.rgba, bare.rgba, "the particles must draw");
    assert_eq!(
        once.rgba, twice.rgba,
        "textured particles are deterministic"
    );
}

/// Lighting multiplies the textured colour: a lit textured particle in front of a point light is
/// brighter than its twin with the light removed, and still takes the sheet's red.
#[test]
fn needs_gpu_a_lit_textured_particle_is_lit() {
    let Some(renderer) = skip_or_renderer("a_lit_textured_particle_is_lit") else {
        return;
    };
    let mut scene = bare_scene();
    scene.ambient = [0.0; 3];
    scene.sun = None;
    scene.textures = vec![sheet(RED, GREEN, 0x7E57_0005)];
    let mut p = textured(Vec3::new(0.0, 0.0, -5.0), 3.0, LEFT);
    p.lit = true;
    scene.particles = vec![p];
    let dark = centre(&renderer, &scene);
    scene.lights = vec![point_light(Vec3::new(0.0, 0.0, -3.0), 2.0, 30.0)];
    let lit = centre(&renderer, &scene);
    eprintln!("lit {lit:?}, unlit by the light {dark:?}");
    assert!(
        u16::from(lit[0]) > u16::from(dark[0]) + 40,
        "the light does not reach the texel: {lit:?} vs {dark:?}"
    );
    assert!(
        u16::from(lit[0]) > u16::from(lit[1]) + 40,
        "the lit texel lost its red: {lit:?}"
    );
}

/// An untextured particle's pixels are the same with a textured one elsewhere in the frame: the
/// white-bound untextured path is the old math.
#[test]
fn needs_gpu_an_untextured_particle_is_unchanged_by_a_textured_neighbour() {
    let Some(renderer) =
        skip_or_renderer("an_untextured_particle_is_unchanged_by_a_textured_neighbour")
    else {
        return;
    };
    let mut alone = bare_scene();
    alone.particles = vec![particle(
        Vec3::new(-1.5, 0.0, -5.0),
        1.0,
        [0.9, 0.4, 0.2, 0.8],
        0.3,
    )];
    let mut beside = alone.clone();
    beside.textures = vec![sheet(RED, GREEN, 0x7E57_0006)];
    beside
        .particles
        .push(textured(Vec3::new(1.5, 0.0, -4.0), 1.0, RIGHT));
    let a = renderer.render(&alone, size()).expect("alone");
    let b = renderer.render(&beside, size()).expect("beside");
    assert_ne!(a.rgba, b.rgba, "the textured neighbour must draw");
    // The left half holds the untextured particle and none of the textured one.
    for y in 0..SIDE {
        for x in 0..SIDE / 2 - 4 {
            assert_eq!(rgb_at(&a, x, y), rgb_at(&b, x, y), "pixel ({x}, {y})");
        }
    }
}

/// A textured viewmodel particle draws through the lens.
#[test]
fn needs_gpu_a_textured_viewmodel_particle_draws() {
    let Some(renderer) = skip_or_renderer("a_textured_viewmodel_particle_draws") else {
        return;
    };
    let mut scene = super::viewmodel::flash_scene();
    scene.textures = vec![sheet(RED, GREEN, 0x7E57_0007)];
    scene.particles[0].texture = Some(0);
    // The flash is tinted green: the green cell.
    scene.particles[0].uv = RIGHT;
    let without = centre(&renderer, &super::viewmodel::without_flash(&scene));
    let with = centre(&renderer, &scene);
    eprintln!("with {with:?}, without {without:?}");
    assert!(
        u16::from(with[1]) > u16::from(without[1]) + 100,
        "the textured flash does not draw: {with:?} vs {without:?}"
    );
}

/// Under fog, a textured alpha particle claims distance by its texel alpha: a clear cell leaves the
/// bare fogged frame and layer untouched; an opaque one claims.
#[test]
fn needs_gpu_the_layer_twin_takes_the_texel_coverage() {
    let Some(renderer) = skip_or_renderer("the_layer_twin_takes_the_texel_coverage") else {
        return;
    };
    let mut scene = own_fog_scene(SIDE, SIDE, 0.03);
    let bare_frame = centre(&renderer, &scene);
    let bare_layer = layer_texels(&renderer, &scene, size());
    scene.textures = vec![sheet(RED, CLEAR, 0x7E57_0008)];
    scene.particles = vec![textured(Vec3::new(0.0, 0.0, -5.0), 3.0, RIGHT)];
    assert_eq!(centre(&renderer, &scene), bare_frame);
    assert!(
        layer_texels(&renderer, &scene, size()) == bare_layer,
        "a clear cell claimed distance"
    );
    scene.particles[0].uv = LEFT;
    assert!(
        layer_texels(&renderer, &scene, size()) != bare_layer,
        "an opaque cell claimed nothing"
    );
}

// soft fade

/// [`bare_scene`] with an opaque slab whose camera-facing side sits at z = −5.
fn slab_scene() -> RenderScene {
    let mut scene = bare_scene();
    let mut wall = slab(Vec3::new(0.0, 0.0, -6.0), 2.0, SLAB_COLOR);
    wall.cast_shadows = false;
    scene.meshes = vec![wall].into();
    scene
}

/// A white opaque alpha disc of diameter 1.5 at z, fading over `soft` metres.
fn soft_particle(z: f32, soft: f32) -> ParticleInstance {
    ParticleInstance {
        soft,
        ..particle(Vec3::new(0.0, 0.0, z), 1.5, [1.0; 4], 0.0)
    }
}

fn gap(a: [u8; 3], b: [u8; 3]) -> u16 {
    (0..3).map(|c| u16::from(a[c].abs_diff(b[c]))).sum()
}

/// A disc 0.1 m in front of the slab with `soft: 1` shows mostly the slab; 3 m in front, the fade
/// saturates and the frame is the hard disc's.
#[test]
fn needs_gpu_a_soft_particle_fades_near_a_plane() {
    let Some(renderer) = skip_or_renderer("a_soft_particle_fades_near_a_plane") else {
        return;
    };
    let mut scene = slab_scene();
    let bare = centre(&renderer, &scene);
    scene.particles = vec![soft_particle(-4.9, 0.0)];
    let hard = centre(&renderer, &scene);
    scene.particles = vec![soft_particle(-4.9, 1.0)];
    let soft = centre(&renderer, &scene);
    eprintln!("bare {bare:?}, hard {hard:?}, soft {soft:?}");
    assert!(
        gap(soft, bare) * 4 < gap(hard, bare),
        "the soft particle did not fade: {soft:?} against the hard {hard:?} over {bare:?}"
    );
    assert!(gap(soft, bare) > 0, "the soft particle vanished entirely");

    scene.particles = vec![soft_particle(-2.0, 0.0)];
    let far_hard = renderer.render(&scene, size()).expect("far hard");
    scene.particles = vec![soft_particle(-2.0, 1.0)];
    let far_soft = renderer.render(&scene, size()).expect("far soft");
    assert_eq!(
        far_soft.rgba, far_hard.rgba,
        "a soft particle well clear of the slab must draw the hard bytes"
    );
}

/// With a viewmodel lens the world's depth occupies a remapped range; the fade decodes it with the
/// remapped inverse, so it matches the lens-free frame.
#[test]
fn needs_gpu_a_soft_particle_fades_the_same_under_a_viewmodel_lens() {
    let Some(renderer) = skip_or_renderer("a_soft_particle_fades_the_same_under_a_viewmodel_lens")
    else {
        return;
    };
    let mut plain = slab_scene();
    plain.particles = vec![soft_particle(-4.7, 1.0)];
    let mut lens = plain.clone();
    lens.viewmodel = Some(crate::viewmodel::ViewmodelData {
        fov_y_deg: 55.0,
        near: 0.01,
        depth_slice: 0.3,
        projection: Mat4::perspective_rh(
            55.0_f32.to_radians(),
            crate::scene::aspect_ratio((SIDE, SIDE)),
            0.01,
            1000.0,
        ),
        locals: Vec::new(),
        particles: Vec::new(),
    });
    let without = centre(&renderer, &plain);
    let with = centre(&renderer, &lens);
    let mut hard = lens.clone();
    hard.particles[0].soft = 0.0;
    let hard = centre(&renderer, &hard);
    eprintln!("with the lens {with:?}, without {without:?}, hard {hard:?}");
    assert!(
        gap(with, without) <= 6,
        "the lens moved the fade: {with:?} vs {without:?}"
    );
    assert!(
        gap(with, hard) > 30,
        "the fade did not apply under the lens"
    );
}

/// A frame whose particles are all hard derives no soft flag and no `CopySrc` on `scene_depth`; a
/// soft world particle derives both, and a soft viewmodel particle neither.
#[test]
fn only_a_soft_world_particle_asks_the_chain_for_a_depth_copy() {
    let has_copy = |chain: crate::graph::PostChain| {
        let (graph, _) = crate::graph::build_frame_graph(size(), chain);
        let depth = graph
            .resources()
            .iter()
            .find(|r| r.name == "scene_depth")
            .expect("scene_depth");
        depth
            .desc
            .usages
            .contains(&ludion_render_graph::TextureUsage::CopySrc)
    };
    let mut scene = slab_scene();
    scene.particles = vec![soft_particle(-4.9, 0.0)];
    let plain = crate::graph::PostChain::for_scene(&scene);
    assert!(!plain.particles_soft);
    assert!(!has_copy(plain));
    scene.particles[0].soft = 1.0;
    let soft = crate::graph::PostChain::for_scene(&scene);
    assert!(soft.particles_soft);
    assert!(has_copy(soft));
    scene.particles[0].viewmodel = true;
    assert!(!crate::graph::PostChain::for_scene(&scene).particles_soft);
}

/// Soft, textured, lit, additive and hard particles together render byte-identically twice.
#[test]
fn needs_gpu_mixed_soft_particles_are_deterministic() {
    let Some(renderer) = skip_or_renderer("mixed_soft_particles_are_deterministic") else {
        return;
    };
    let mut scene = slab_scene();
    scene.lights = vec![point_light(Vec3::new(0.0, 0.0, -3.0), 2.0, 30.0)];
    scene.textures = vec![sheet(RED, GREEN, 0x7E57_0009)];
    let mut lit = textured(Vec3::new(-0.4, 0.2, -4.8), 1.2, LEFT);
    lit.lit = true;
    lit.soft = 0.5;
    let mut glow = soft_particle(-4.95, 0.8);
    glow.additive = true;
    glow.color = [0.3, 0.6, 1.0, 0.9];
    let hard = particle(Vec3::new(0.5, -0.3, -4.5), 0.8, [0.9, 0.4, 0.2, 0.8], 0.3);
    scene.particles = vec![lit, glow, hard];
    let once = renderer.render(&scene, size()).expect("once");
    let twice = renderer.render(&scene, size()).expect("twice");
    assert_eq!(once.rgba, twice.rgba, "soft particles are deterministic");
}

/// A viewmodel particle never fades: `soft` changes none of its bytes.
#[test]
fn needs_gpu_a_viewmodel_particle_ignores_soft() {
    let Some(renderer) = skip_or_renderer("a_viewmodel_particle_ignores_soft") else {
        return;
    };
    let mut scene = super::viewmodel::flash_scene();
    let hard = renderer.render(&scene, size()).expect("hard");
    scene.particles[0].soft = 1.0;
    let soft = renderer.render(&scene, size()).expect("soft");
    assert_eq!(soft.rgba, hard.rgba, "a viewmodel particle faded");
}

/// Under fog, a soft particle against the slab claims less layer weight than its hard twin, and the
/// fogged frame stays closer to the bare one.
#[test]
fn needs_gpu_the_layer_twin_takes_the_soft_fade() {
    let Some(renderer) = skip_or_renderer("the_layer_twin_takes_the_soft_fade") else {
        return;
    };
    let mut scene = own_fog_scene(SIDE, SIDE, 0.03);
    let mut wall = slab(Vec3::new(0.0, 0.0, -6.0), 2.0, SLAB_COLOR);
    wall.cast_shadows = false;
    scene.meshes = vec![wall].into();
    let bare = centre(&renderer, &scene);
    scene.particles = vec![soft_particle(-4.9, 0.0)];
    let hard_frame = centre(&renderer, &scene);
    let hard_g = centre_layer(&layer_texels(&renderer, &scene, size()), size())[1];
    scene.particles[0].soft = 1.0;
    let soft_frame = centre(&renderer, &scene);
    let soft_g = centre_layer(&layer_texels(&renderer, &scene, size()), size())[1];
    eprintln!("layer G soft {soft_g} hard {hard_g}; frame soft {soft_frame:?} hard {hard_frame:?}");
    assert!(
        soft_g < hard_g * 0.5,
        "the soft particle claimed {soft_g} against the hard twin's {hard_g}"
    );
    assert!(
        gap(soft_frame, bare) < gap(hard_frame, bare),
        "the soft fogged frame is no closer to the bare one"
    );
}

/// A soft particle under an orthographic camera: 0.1 m in front of the slab fades strongly, 3 m in
/// front draws the hard bytes.
#[test]
fn needs_gpu_a_soft_particle_fades_near_a_plane_under_an_orthographic_camera() {
    let Some(renderer) =
        skip_or_renderer("a_soft_particle_fades_near_a_plane_under_an_orthographic_camera")
    else {
        return;
    };
    let mut scene = slab_scene();
    scene.camera = ortho_camera(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), 2.0, 1.0);
    let bare = centre(&renderer, &scene);
    scene.particles = vec![soft_particle(-4.9, 0.0)];
    let hard = centre(&renderer, &scene);
    scene.particles = vec![soft_particle(-4.9, 1.0)];
    let soft = centre(&renderer, &scene);
    eprintln!("ortho: bare {bare:?}, hard {hard:?}, soft {soft:?}");
    assert!(
        gap(soft, bare) * 4 < gap(hard, bare),
        "the soft particle did not fade: {soft:?} against the hard {hard:?} over {bare:?}"
    );

    scene.particles = vec![soft_particle(-2.0, 0.0)];
    let far_hard = renderer.render(&scene, size()).expect("far hard");
    scene.particles = vec![soft_particle(-2.0, 1.0)];
    let far_soft = renderer.render(&scene, size()).expect("far soft");
    assert_eq!(
        far_soft.rgba, far_hard.rgba,
        "a soft particle well clear of the slab must draw the hard bytes"
    );
}

// pipeline variants and the half-texel inset

/// Plain particles are one plain run; a mixed list cuts at every texture, soft and viewmodel change.
#[test]
fn particle_runs_cut_at_texture_soft_and_viewmodel() {
    let plain = ParticleVariant::PLAIN;
    assert_eq!(
        particle_runs(&[None; 4], &[false; 4], 4),
        vec![(0..4, None, plain)]
    );
    let texs = [None, None, Some(0), Some(0), Some(0), Some(1), None, None];
    let softs = [false, true, true, true, false, false, false, false];
    let runs = particle_runs(&texs, &softs, 7);
    let variant = |textured, soft| ParticleVariant { textured, soft };
    assert_eq!(
        runs,
        vec![
            (0..1, None, plain),
            (1..2, None, variant(false, true)),
            (2..4, Some(0), variant(true, true)),
            (4..5, Some(0), variant(true, false)),
            (5..6, Some(1), variant(true, false)),
            (6..7, None, plain),
            (7..8, None, plain),
        ]
    );
}

/// Linear filtering on a cell's edge stays inside the cell: just inside the right rim of a particle
/// on the red half of a red | green sheet, the green the seam would bleed in is absent.
#[test]
fn needs_gpu_a_linear_sheet_cell_does_not_bleed_into_its_neighbour() {
    let Some(renderer) = skip_or_renderer("a_linear_sheet_cell_does_not_bleed_into_its_neighbour")
    else {
        return;
    };
    let mut scene = bare_scene();
    // 2 m tall over 64 px: 16 px per metre, so the 3 m particle's right rim is at x = 56.
    scene.camera = ortho_camera(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0), 2.0, 1.0);
    scene.textures = vec![Arc::new(TextureImage {
        filter_linear: true,
        ..(*sheet(RED, GREEN, 0x7E57_0002)).clone()
    })];
    scene.particles = vec![textured(Vec3::new(0.0, 0.0, -5.0), 3.0, LEFT)];
    let image = renderer.render(&scene, size()).expect("render");
    let edge = rgb_at(&image, 54, SIDE / 2);
    eprintln!("just inside the right rim {edge:?}");
    assert!(edge[0] > 100, "the red cell did not draw: {edge:?}");
    assert!(
        u16::from(edge[1]) * 20 <= u16::from(edge[0]),
        "the neighbouring green cell bled in: {edge:?}"
    );
}
