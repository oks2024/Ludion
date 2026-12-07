//! The drawn ground: its depth, its determinism, its counters, its shadows, its medium twin, its
//! layers and its wetness.

use ludion_core::math::glam::Vec4;
use ludion_render_graph::{PassKind, RenderGraph, TextureUsage};

use super::*;
use crate::scene::{CookedMap, MapImage, TextureImage};
use crate::{TerrainDraw, TerrainLayer, TerrainLayerMaps, TerrainProjection};

const SIZE: [u32; 2] = [129, 97];
const FRAME: (u32, u32) = (256, 144);

/// The plane `y = 2 + 0.1 x`: every level and every morph is exact on a linear field.
fn plane(x: f32) -> f32 {
    2.0 + 0.1 * x
}

/// The D1 plane as a draw centred on `origin`.
pub(super) fn plane_terrain(origin: Vec3) -> TerrainDraw {
    let [sx, sz] = SIZE;
    let heights: Vec<f32> = (0..sz)
        .flat_map(|_| (0..sx).map(|ix| plane(ix as f32 - (sx - 1) as f32 / 2.0)))
        .collect();
    let normal = Vec3::new(-0.1, 1.0, 0.0).normalize().to_array();
    TerrainDraw::new(
        SIZE,
        1.0,
        origin,
        heights.into(),
        vec![normal; (sx * sz) as usize].into(),
        [0.3, 0.5, 0.2],
        0.9,
        1,
    )
    .expect("a valid terrain")
}

fn terrain_scene() -> RenderScene {
    let mut scene = RenderScene::empty(FRAME);
    let position = Vec3::new(-10.0, 20.0, 45.0);
    scene.camera.position = position;
    scene.camera.view = Mat4::look_at_rh(position, Vec3::new(0.0, 2.0, 0.0), Vec3::Y);
    scene.camera.projection = Mat4::perspective_rh(
        60.0_f32.to_radians(),
        FRAME.0 as f32 / FRAME.1 as f32,
        1.0,
        500.0,
    );
    scene.terrain = Some(plane_terrain(Vec3::ZERO));
    scene
}

#[test]
fn needs_gpu_terrain_depth_matches_the_plane() {
    let Some(renderer) = skip_or_renderer("terrain_depth_matches_the_plane") else {
        return;
    };
    let scene = terrain_scene();
    let size = FrameSize::native(FRAME.0, FRAME.1);
    let (frame, _) = build_frame_graph(size, renderer.frame_chain(&scene));
    let declared = frame
        .passes()
        .iter()
        .find(|declared| declared.name == pass::SCENE)
        .expect("the graph holds the scene pass");
    assert!(declared.reads.is_empty(), "no sun and no AO: nothing read");
    let PassKind::External { label } = declared.kind else {
        panic!("the scene pass is externally recorded");
    };

    let mut graph = RenderGraph::new();
    let mut output = |id: ludion_render_graph::ResourceId| {
        let target = &frame.resources()[id.index()];
        let mut desc = target.desc.clone();
        if !desc.usages.contains(&TextureUsage::CopySrc) {
            desc.usages.push(TextureUsage::CopySrc);
        }
        graph.output(target.name.clone(), desc)
    };
    let colors: Vec<_> = declared.color.iter().map(|&id| output(id)).collect();
    let depth = output(
        declared
            .depth
            .expect("the scene pass has a depth attachment"),
    );
    graph.add_external_pass_with_depth(pass::SCENE, label, vec![], colors, depth);
    let scheduled = schedule(&graph).expect("the graph schedules");
    let recorder = renderer.prepare_frame(&scene, size, None).unwrap();

    let copy = renderer
        .gpu
        .device()
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("terrain depth copy"),
            size: wgpu::Extent3d {
                width: FRAME.0,
                height: FRAME.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
    renderer
        .gpu
        .execute_into(&scheduled, &recorder, &[(depth, copy.as_image_copy())])
        .expect("the pass renders");
    let depths = read_depth32(&renderer, &copy);
    let at = |x: u32, y: u32| depths[(y * FRAME.0 + x) as usize];

    assert_eq!(at(128, 0), 1.0, "the sky keeps the clear");
    let unproject = scene.depth_view_proj().inverse();
    for (x, y) in [
        (40, 100),
        (128, 100),
        (216, 100),
        (40, 138),
        (128, 138),
        (216, 138),
    ] {
        let d = at(x, y);
        assert!(d < 1.0, "pixel ({x}, {y}) drew no ground");
        let ndc = Vec4::new(
            (x as f32 + 0.5) / FRAME.0 as f32 * 2.0 - 1.0,
            1.0 - (y as f32 + 0.5) / FRAME.1 as f32 * 2.0,
            d,
            1.0,
        );
        let h = unproject * ndc;
        let p = h.truncate() / h.w;
        assert!(
            (p.y - plane(p.x)).abs() < 5e-3,
            "pixel ({x}, {y}) unprojects to {p}, {} m off the plane",
            p.y - plane(p.x)
        );
    }
}

/// With SSAO on, so the prepass draws the ground too.
#[test]
fn needs_gpu_terrain_renders_identically_twice() {
    let Some(renderer) = skip_or_renderer("terrain_renders_identically_twice") else {
        return;
    };
    let mut scene = terrain_scene();
    scene.post = Some(crate::scene::PostData {
        ssao: 1.0,
        ..Default::default()
    });
    assert!(renderer.frame_chain(&scene).ssao);
    let size = FrameSize::native(FRAME.0, FRAME.1);
    let first = renderer.render(&scene, size).unwrap();
    let second = renderer.render(&scene, size).unwrap();
    assert_eq!(first.rgba, second.rgba);
    scene.terrain = None;
    let bare = renderer.render(&scene, size).unwrap();
    assert_ne!(first.rgba, bare.rgba, "the ground drew nothing");
}

#[test]
fn terrain_counters_reach_the_dumped_graph() {
    let mut scene = terrain_scene();
    let size = FrameSize::native(FRAME.0, FRAME.1);
    let chain = PostChain {
        ssao: true,
        ..PostChain::default()
    };
    let dump = |scene: &RenderScene| {
        crate::dump_scene_frame_graph_json(scene, size, chain, |_| PostChain::default()).unwrap()
    };

    let json = dump(&scene);
    // One pass object per `"name": ` key, up to the resource list.
    let passes = &json[..json.find("\"resources\"").unwrap()];
    for name in [pass::SCENE, pass::PREPASS] {
        let block = passes
            .split("\"name\": ")
            .find(|block| block.starts_with(&format!("\"{name}\"")))
            .unwrap();
        let counter = |key: &str| -> u64 {
            let (_, rest) = block
                .split_once(&format!("\"{key}\": "))
                .unwrap_or_else(|| panic!("{name} has no {key}"));
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().unwrap()
        };
        let patches = counter("terrain_patches");
        assert!(patches > 0, "{name} counts no patch");
        assert_eq!(counter("terrain_triangles"), patches * 512);
        let by_level: u64 = (0..4)
            .map(|k| counter(&format!("terrain_patches_l{k}")))
            .sum();
        assert_eq!(by_level, patches);
    }
    assert_eq!(json.matches("\"counters\"").count(), 2);

    scene.views.push(crate::scene::RenderViewData {
        name: "feed".into(),
        size: (128, 72),
        camera: scene.camera,
        layers: u32::MAX,
        lights: u32::MAX,
        sun: true,
        background: None,
        unlit: false,
        fog: true,
        post: crate::scene::ViewPost::Scene,
        screen_effects: Vec::new(),
    });
    let with_view = crate::dump_scene_frame_graph_json(&scene, size, chain, |_| chain).unwrap();
    assert_eq!(with_view.matches("\"counters\"").count(), 4);

    scene.terrain = None;
    assert!(!dump(&scene).contains("\"counters\""));
}

/// A view's derived scene must not rebuild the patch tree.
#[test]
fn a_view_shares_the_terrain_tree() {
    let mut scene = terrain_scene();
    scene.views.push(crate::scene::RenderViewData {
        name: "feed".into(),
        size: (128, 72),
        camera: scene.camera,
        layers: u32::MAX,
        lights: u32::MAX,
        sun: true,
        background: None,
        unlit: false,
        fog: true,
        post: crate::scene::ViewPost::Scene,
        screen_effects: Vec::new(),
    });
    let derived = crate::view_scene(&scene, 0);
    assert!(std::sync::Arc::ptr_eq(
        &scene.terrain.as_ref().unwrap().tree(),
        &derived.terrain.as_ref().unwrap().tree()
    ));
}

/// A flat grey terrain at `y = 0` but for what `height` raises, 128 m square.
fn flat_terrain(origin: Vec3, height: impl Fn(f32) -> f32, hash: u64) -> TerrainDraw {
    let side = 129u32;
    let heights: Vec<f32> = (0..side * side)
        .map(|i| height((i % side) as f32 - 64.0))
        .collect();
    TerrainDraw::new(
        [side, side],
        1.0,
        origin,
        heights.into(),
        vec![[0.0, 1.0, 0.0]; (side * side) as usize].into(),
        [0.6; 3],
        1.0,
        hash,
    )
    .expect("a valid terrain")
}

/// A wall-like ridge, 8 m high along z at `x = 0`, under a sun from +x at 45°.
fn ridge_scene(w: u32, h: u32) -> RenderScene {
    let mut scene = local_receive_scene(w, h);
    scene.meshes = vec![].into();
    scene.terrain = Some(flat_terrain(
        Vec3::ZERO,
        |x| if x.abs() <= 2.0 { 8.0 } else { 0.0 },
        2,
    ));
    scene.sun = Some(test_sun_framed(
        Vec3::new(-1.0, -1.0, 0.0),
        Vec3::splat(2.0),
        0.002,
        (40.0, 1.0, 120.0),
    ));
    scene
}

/// The ridge's lee darkens when the ground casts, and the sunlit ground beside it does not move.
fn assert_the_ridge_casts(renderer: &Renderer, mut scene: RenderScene) {
    let (w, h) = (192u32, 108u32);
    let size = FrameSize::native(w, h);
    let casting = renderer.render(&scene, size).expect("a casting render");
    scene.terrain = scene.terrain.map(|t| t.with_cast_shadows(false));
    let plain = renderer
        .render(&scene, size)
        .expect("a render without casters");

    let (sx, sy) = pixel_of(&scene, Vec3::new(-6.0, 0.0, 0.0), w, h);
    let (before, after) = (luma(&plain, sx, sy), luma(&casting, sx, sy));
    assert!(before > 40, "the ground is lit: {before}");
    assert!(
        after * 4 < before,
        "the ridge's lee must be dark: {before} -> {after}"
    );
    for x in [8.0, 14.0, 22.0] {
        let (lx, ly) = pixel_of(&scene, Vec3::new(x, 0.0, 0.0), w, h);
        let moved = max_channel_diff(&plain, &casting, lx - 2..lx + 3, ly - 2..ly + 3);
        assert!(moved <= 1, "acne on the sunlit side at x = {x}: {moved}");
    }
}

/// The ranges the frame's terrain casts with, one per sun map.
fn shadow_ranges(renderer: &Renderer, scene: &RenderScene) -> Vec<u32> {
    let recorder = renderer
        .prepare_frame(scene, FrameSize::native(192, 108), None)
        .unwrap();
    let terrain = recorder
        .terrain
        .as_ref()
        .expect("the frame holds a terrain");
    (0..4).map(|map| terrain.shadow(map).len() as u32).collect()
}

#[test]
fn needs_gpu_terrain_ridge_casts_a_sun_shadow() {
    let Some(renderer) = skip_or_renderer("terrain_ridge_casts_a_sun_shadow") else {
        return;
    };
    let mut scene = ridge_scene(192, 108);
    let casting = shadow_ranges(&renderer, &scene);
    assert!(casting[0] > 0 && casting[1..] == [0, 0, 0], "{casting:?}");
    assert_the_ridge_casts(&renderer, scene.clone());
    scene.terrain = scene.terrain.map(|t| t.with_cast_shadows(false));
    assert_eq!(shadow_ranges(&renderer, &scene), [0; 4]);
}

#[test]
fn needs_gpu_terrain_casts_into_the_sun_cascades() {
    let Some(renderer) = skip_or_renderer("terrain_casts_into_the_sun_cascades") else {
        return;
    };
    let mut scene = ridge_scene(192, 108);
    scene.sun.as_mut().expect("a sun").cascades = Some(crate::scene::SunCascadeConfig {
        count: 3,
        shadow_distance: 120.0,
        splits: None,
        shadow_near: -80.0,
        shadow_far: 80.0,
    });
    assert!(renderer.frame_chain(&scene).sun_cascades.is_some());
    let casting = shadow_ranges(&renderer, &scene);
    assert!(casting.iter().any(|&patches| patches > 0), "{casting:?}");
    // A mesh far from the sampled pixels: each tile's casters bind after the ground's.
    scene
        .meshes
        .push(cube(Vec3::new(14.0, 0.5, 10.0), Vec3::ONE, [0.8; 4]));
    renderer.split_sun_cascades.set(false);
    assert_the_ridge_casts(&renderer, scene.clone());
    renderer.split_sun_cascades.set(true);
    assert_the_ridge_casts(&renderer, scene);
}

#[test]
fn needs_gpu_terrain_receives_a_spot_shadow() {
    let Some(renderer) = skip_or_renderer("terrain_receives_a_spot_shadow") else {
        return;
    };
    let (w, h) = (192u32, 108u32);
    let size = FrameSize::native(w, h);
    let mut scene = local_receive_scene(w, h);
    scene.meshes = vec![cube(
        Vec3::new(0.0, 1.5, 0.0),
        Vec3::new(8.0, 1.0, 8.0),
        [0.8, 0.8, 0.8, 1.0],
    )]
    .into();
    scene.terrain = Some(flat_terrain(Vec3::ZERO, |_| 0.0, 3));
    scene.spot_lights = vec![casting_spot(Vec3::new(0.0, 8.0, 0.0), 20.0, false)];
    let plain = renderer.render(&scene, size).expect("an unshadowed render");
    scene.spot_lights = vec![casting_spot(Vec3::new(0.0, 8.0, 0.0), 20.0, true)];
    let shadowed = renderer.render(&scene, size).expect("a shadowed render");

    let (sx, sy) = pixel_of(&scene, Vec3::new(4.7, 0.0, 0.0), w, h);
    let (before, after) = (luma(&plain, sx, sy), luma(&shadowed, sx, sy));
    assert!(before > 40, "the ground beside the slab is lit: {before}");
    assert!(
        after * 10 < before,
        "the ground in the footprint must be dark: {before} -> {after}"
    );
    let (fx, fy) = pixel_of(&scene, Vec3::new(6.5, 0.0, 0.0), w, h);
    assert!(
        luma(&shadowed, fx, fy) * 100 >= luma(&plain, fx, fy) * 97,
        "the ground in the cone outside the footprint stays lit"
    );
}

#[test]
fn needs_gpu_terrain_receives_a_sun_shadow_from_a_mesh() {
    let Some(renderer) = skip_or_renderer("terrain_receives_a_sun_shadow_from_a_mesh") else {
        return;
    };
    let (w, h) = (192u32, 108u32);
    let size = FrameSize::native(w, h);
    let mut scene = local_receive_scene(w, h);
    scene.terrain = Some(flat_terrain(Vec3::ZERO, |_| 0.0, 3));
    scene.sun = Some(test_sun_framed(
        Vec3::new(-0.7, -1.0, 0.0),
        Vec3::splat(2.0),
        0.002,
        (40.0, 1.0, 120.0),
    ));
    let slab = cube(
        Vec3::new(0.0, 4.0, 0.0),
        Vec3::new(6.0, 1.0, 6.0),
        [0.8, 0.8, 0.8, 1.0],
    );
    scene.meshes = vec![slab].into();
    let shadowed = renderer.render(&scene, size).expect("a shadowed render");
    scene.meshes = vec![MeshInstance {
        cast_shadows: false,
        ..slab
    }]
    .into();
    let plain = renderer.render(&scene, size).expect("an unshadowed render");

    let (sx, sy) = pixel_of(&scene, Vec3::new(-4.5, 0.0, 0.0), w, h);
    let (before, after) = (luma(&plain, sx, sy), luma(&shadowed, sx, sy));
    assert!(before > 40, "the ground is lit: {before}");
    assert!(
        after * 4 < before,
        "the ground behind the slab must be dark: {before} -> {after}"
    );
    let (lx, ly) = pixel_of(&scene, Vec3::new(8.0, 0.0, 0.0), w, h);
    assert!(max_channel_diff(&plain, &shadowed, lx - 2..lx + 3, ly - 2..ly + 3) <= 1);
}

#[test]
fn needs_gpu_terrain_medium_twin_keeps_the_whole_medium() {
    let Some(renderer) = skip_or_renderer("terrain_medium_twin_keeps_the_whole_medium") else {
        return;
    };
    let (w, h) = (128u32, 128u32);
    let size = FrameSize::native(w, h);
    let mut scene = fog_scene(w, h);
    scene.terrain = Some(flat_terrain(Vec3::new(0.0, -3.0, -40.0), |_| 0.0, 4));
    let mesh = slab(Vec3::new(-8.0, 4.0, -30.0), 4.0, SLAB_COLOR);
    let fogged = |medium: f32| {
        let mut out = scene.clone();
        out.meshes = vec![MeshInstance { medium, ..mesh }].into();
        out.post = Some(PostData {
            fog_density: 0.05,
            fog_color: FOG_COLOR,
            ..exact_post()
        });
        out
    };
    assert!(PostChain::for_scene(&fogged(0.5)).mesh_medium);
    assert!(!PostChain::for_scene(&fogged(1.0)).mesh_medium);
    let mut clear = fogged(1.0);
    clear.post = Some(exact_post());
    let render = |scene: &RenderScene| renderer.render(scene, size).expect("render");
    let (masked, whole, off) = (render(&fogged(0.5)), render(&fogged(1.0)), render(&clear));
    let (x, y) = (64, 80);
    assert!(
        max_channel_diff(&masked, &whole, x..x + 1, y..y + 1) <= 1,
        "the mask moved the ground: {:?} vs {:?}",
        rgb_at(&masked, x, y),
        rgb_at(&whole, x, y)
    );
    assert!(
        max_channel_diff(&masked, &off, x..x + 1, y..y + 1) > 20,
        "the ground is not fogged: {:?} vs {:?}",
        rgb_at(&masked, x, y),
        rgb_at(&off, x, y)
    );
}

/// The terrain scene seen straight down, under ambient light alone.
fn overhead_scene() -> RenderScene {
    let mut scene = terrain_scene();
    let position = Vec3::new(0.0, 150.0, 0.0);
    scene.camera.position = position;
    scene.camera.view = Mat4::look_at_rh(position, Vec3::ZERO, Vec3::NEG_Z);
    scene.ambient = [0.5; 3];
    scene
}

/// The plane under `layers`, weighted by `weights` of each point's column.
fn layered_plane(
    layers: Vec<TerrainLayer>,
    weights: impl Fn(u32) -> [u8; 8],
    hash: u64,
) -> TerrainDraw {
    let [sx, sz] = SIZE;
    let points: Vec<[u8; 8]> = (0..sz).flat_map(|_| (0..sx).map(&weights)).collect();
    plane_terrain(Vec3::ZERO)
        .with_layers(layers, points.into(), hash)
        .expect("valid layers")
}

fn flat_layer(base_color: [f32; 3], porosity: f32) -> TerrainLayer {
    TerrainLayer {
        base_color,
        roughness: 0.9,
        metallic: 0.0,
        porosity,
    }
}

fn pixel(renderer: &Renderer, scene: &RenderScene, x: u32, y: u32) -> [u8; 3] {
    let size = FrameSize::native(FRAME.0, FRAME.1);
    let frame = renderer.render(scene, size).unwrap();
    let i = ((y * frame.width + x) * 4) as usize;
    [frame.rgba[i], frame.rgba[i + 1], frame.rgba[i + 2]]
}

#[test]
fn needs_gpu_terrain_layers_blend_by_weight() {
    let Some(renderer) = skip_or_renderer("terrain_layers_blend_by_weight") else {
        return;
    };
    let colors = [[0.6, 0.02, 0.02], [0.02, 0.6, 0.02], [0.02, 0.02, 0.6]];
    let layers = colors.map(|c| flat_layer(c, 0.5)).to_vec();
    // Thirds along x: layer 0, layer 1, then both.
    let third = SIZE[0] / 3;
    let stripes = |ix: u32| match ix / third {
        0 => [255, 0, 0, 0, 0, 0, 0, 0],
        1 => [0, 255, 0, 0, 0, 0, 0, 0],
        _ => [128, 127, 0, 0, 0, 0, 0, 0],
    };
    let mut scene = overhead_scene();
    scene.terrain = Some(layered_plane(layers, stripes, 1));
    let [a, b, mix] = [92, 128, 164].map(|x| pixel(&renderer, &scene, x, FRAME.1 / 2));
    assert!(a[0] > a[1] && a[0] > a[2], "layer 0 is red: {a:?}");
    assert!(b[1] > b[0] && b[1] > b[2], "layer 1 is green: {b:?}");
    for channel in 0..2 {
        let (low, high) = (a[channel].min(b[channel]), a[channel].max(b[channel]));
        assert!(
            low < mix[channel] && mix[channel] < high,
            "channel {channel}: {a:?}, {b:?}, mixed {mix:?}"
        );
    }
}

#[test]
fn needs_gpu_terrain_weights_upload_once_per_hash() {
    let Some(renderer) = skip_or_renderer("terrain_weights_upload_once_per_hash") else {
        return;
    };
    let draw = |hash: u64| {
        let layers = vec![flat_layer([0.5; 3], 0.5)];
        layered_plane(layers, |_| [255, 0, 0, 0, 0, 0, 0, 0], hash)
    };
    let size = FrameSize::native(FRAME.0, FRAME.1);
    let mut scene = terrain_scene();
    scene.terrain = Some(draw(1));
    renderer.render(&scene, size).unwrap();
    renderer.render(&scene, size).unwrap();
    assert_eq!(renderer.terrain.borrow().weight_uploads(), 1);
    scene.terrain = Some(draw(2));
    renderer.render(&scene, size).unwrap();
    assert_eq!(renderer.terrain.borrow().weight_uploads(), 2);
    assert_eq!(
        renderer.terrain.borrow().uploads(),
        1,
        "the grid did not change"
    );
}

#[test]
fn needs_gpu_terrain_rain_darkens_the_ground() {
    let Some(renderer) = skip_or_renderer("terrain_rain_darkens_the_ground") else {
        return;
    };
    let ground = |porosity: f32, rain: bool| {
        let mut scene = overhead_scene();
        let layers = vec![flat_layer([0.5; 3], porosity)];
        let hash = u64::from(porosity.to_bits());
        scene.terrain = Some(layered_plane(layers, |_| [255, 0, 0, 0, 0, 0, 0, 0], hash));
        scene.rain = rain.then(|| super::rain::wet_rain(1.0));
        pixel(&renderer, &scene, FRAME.0 / 2, FRAME.1 / 2)
    };
    let (dry, wet) = (ground(1.0, false), ground(1.0, true));
    assert!(wet[0] + 10 < dry[0], "porous ground: {dry:?} -> {wet:?}");
    let (dry, wet) = (ground(0.0, false), ground(0.0, true));
    assert!(
        dry.iter().zip(&wet).all(|(a, b)| a.abs_diff(*b) <= 1),
        "sealed ground: {dry:?} -> {wet:?}"
    );
}

/// A 64×64 image of `texel(x, y)`.
fn painted(texel: impl Fn(u32, u32) -> [u8; 4]) -> ludion_assets::Image {
    let rgba: Vec<u8> = (0..64)
        .flat_map(|y| (0..64).map(move |x| (x, y)))
        .flat_map(|(x, y)| texel(x, y))
        .collect();
    ludion_assets::Image {
        width: 64,
        height: 64,
        hash: ludion_assets::content_hash(&rgba),
        rgba,
    }
}

fn source_map(image: &ludion_assets::Image) -> MapImage {
    MapImage::Source(Arc::new(TextureImage {
        width: image.width,
        height: image.height,
        rgba: image.rgba.clone(),
        hash: image.hash,
        filter_linear: true,
        premultiplied_on_load: false,
        mean: [1.0; 4],
    }))
}

fn albedo_only(albedo: Option<MapImage>, projection: TerrainProjection) -> TerrainLayerMaps {
    TerrainLayerMaps {
        albedo,
        surface: None,
        tiling: 0.25,
        projection,
        normal_scale: 1.0,
        occlusion_strength: 1.0,
    }
}

/// The plane under one white layer carrying `maps`.
fn mapped_plane(maps: TerrainLayerMaps) -> TerrainDraw {
    let layers = vec![flat_layer([0.8; 3], 0.5)];
    layered_plane(layers, |_| [255, 0, 0, 0, 0, 0, 0, 0], 1)
        .with_layer_maps(vec![maps])
        .expect("valid maps")
}

fn frame_of(renderer: &Renderer, scene: &RenderScene) -> Vec<u8> {
    let size = FrameSize::native(FRAME.0, FRAME.1);
    renderer.render(scene, size).unwrap().rgba
}

fn largest_difference(a: &[u8], b: &[u8]) -> u8 {
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

#[test]
fn needs_gpu_terrain_albedo_map_tints_the_ground() {
    let Some(renderer) = skip_or_renderer("terrain_albedo_map_tints_the_ground") else {
        return;
    };
    let red = source_map(&painted(|_, _| [220, 20, 20, 255]));
    let mut scene = overhead_scene();
    let middle = |scene: &RenderScene| pixel(&renderer, scene, FRAME.0 / 2, FRAME.1 / 2);
    scene.terrain = Some(mapped_plane(albedo_only(None, TerrainProjection::Top)));
    let grey = middle(&scene);
    assert!(grey[0].abs_diff(grey[1]) <= 3, "no map is grey: {grey:?}");
    scene.terrain = Some(mapped_plane(albedo_only(Some(red), TerrainProjection::Top)));
    let tinted = middle(&scene);
    assert!(
        tinted[0] > tinted[1] + 40 && tinted[0] > tinted[2] + 40,
        "a red map is red: {tinted:?}"
    );
}

#[test]
fn needs_gpu_terrain_untextured_layers_render_as_before() {
    let Some(renderer) = skip_or_renderer("terrain_untextured_layers_render_as_before") else {
        return;
    };
    let mut scene = terrain_scene();
    scene.ambient = [0.5; 3];
    let layers = vec![flat_layer([0.5, 0.3, 0.2], 0.5)];
    let plain = layered_plane(layers, |_| [255, 0, 0, 0, 0, 0, 0, 0], 1);
    scene.terrain = Some(plain.clone());
    let before = frame_of(&renderer, &scene);
    let none = albedo_only(None, TerrainProjection::Triplanar);
    scene.terrain = Some(plain.with_layer_maps(vec![none]).expect("valid maps"));
    assert_eq!(frame_of(&renderer, &scene), before);
}

#[test]
fn needs_gpu_terrain_triplanar_matches_top_on_flat_ground() {
    let Some(renderer) = skip_or_renderer("terrain_triplanar_matches_top_on_flat_ground") else {
        return;
    };
    let stripes = source_map(&painted(|x, _| if x < 32 { [230; 4] } else { [40; 4] }));
    let bumps = source_map(&painted(|x, y| {
        [if x < 32 { 90 } else { 170 }, 128, 200, y as u8 * 4]
    }));
    let mut scene = overhead_scene();
    let [top, triplanar] =
        [TerrainProjection::Top, TerrainProjection::Triplanar].map(|projection| {
            let maps = TerrainLayerMaps {
                surface: Some(bumps.clone()),
                ..albedo_only(Some(stripes.clone()), projection)
            };
            let draw = flat_terrain(Vec3::ZERO, |_| 0.0, 21)
                .with_layer_maps(vec![maps])
                .expect("valid maps");
            scene.terrain = Some(draw);
            frame_of(&renderer, &scene)
        });
    let difference = largest_difference(&top, &triplanar);
    assert!(difference <= 1, "flat ground differs by {difference}");
}

#[test]
fn needs_gpu_terrain_triplanar_differs_on_a_slope() {
    let Some(renderer) = skip_or_renderer("terrain_triplanar_differs_on_a_slope") else {
        return;
    };
    // Stripes across v: seen from above they run along z, on the x plane they follow the height.
    let stripes = source_map(&painted(|_, y| if y < 32 { [230; 4] } else { [20; 4] }));
    let slope = 3.0_f32.sqrt();
    let normal = Vec3::new(-slope, 1.0, 0.0).normalize().to_array();
    let side = 129u32;
    let heights: Vec<f32> = (0..side * side)
        .map(|i| ((i % side) as f32 - 64.0).clamp(-10.0, 10.0) * slope)
        .collect();
    let normals: Vec<[f32; 3]> = (0..side * side)
        .map(|i| {
            if ((i % side) as f32 - 64.0).abs() < 10.0 {
                normal
            } else {
                [0.0, 1.0, 0.0]
            }
        })
        .collect();
    let ramp = TerrainDraw::new(
        [side, side],
        1.0,
        Vec3::ZERO,
        heights.into(),
        normals.into(),
        [0.8; 3],
        1.0,
        22,
    )
    .expect("a valid terrain");
    let mut scene = overhead_scene();
    let [top, triplanar] =
        [TerrainProjection::Top, TerrainProjection::Triplanar].map(|projection| {
            let maps = albedo_only(Some(stripes.clone()), projection);
            scene.terrain = Some(
                ramp.clone()
                    .with_layer_maps(vec![maps])
                    .expect("valid maps"),
            );
            frame_of(&renderer, &scene)
        });
    let difference = largest_difference(&top, &triplanar);
    assert!(difference > 20, "the ramp differs by only {difference}");
}

#[test]
fn needs_gpu_terrain_maps_upload_once_per_hash() {
    let Some(renderer) = skip_or_renderer("terrain_maps_upload_once_per_hash") else {
        return;
    };
    let draw = |level: u8| {
        let map = source_map(&painted(|_, _| [level, level, level, 255]));
        mapped_plane(albedo_only(Some(map), TerrainProjection::Top))
    };
    let mut scene = terrain_scene();
    scene.terrain = Some(draw(100));
    frame_of(&renderer, &scene);
    frame_of(&renderer, &scene);
    assert_eq!(renderer.terrain.borrow().map_uploads(), 1);
    scene.terrain = Some(draw(200));
    frame_of(&renderer, &scene);
    assert_eq!(renderer.terrain.borrow().map_uploads(), 2);
    assert_eq!(
        renderer.terrain.borrow().uploads(),
        1,
        "the grid did not change"
    );
}

#[test]
fn needs_gpu_terrain_cooked_albedo_renders_like_its_source() {
    let Some(renderer) = skip_or_renderer("terrain_cooked_albedo_renders_like_its_source") else {
        return;
    };
    let Some(target) = renderer.cook_target() else {
        eprintln!("SKIPPED terrain_cooked_albedo_renders_like_its_source: no compression support");
        return;
    };
    let image = painted(|x, y| [(x * 4) as u8, (y * 4) as u8, 128, 255]);
    let compressed = super::cooked_fixture(&image, target, true);
    let cooked = MapImage::Cooked(Arc::new(CookedMap {
        key: 31,
        image: compressed,
    }));
    let mut scene = overhead_scene();
    let [from_source, from_cooked] = [source_map(&image), cooked].map(|map| {
        scene.terrain = Some(mapped_plane(albedo_only(Some(map), TerrainProjection::Top)));
        frame_of(&renderer, &scene)
    });
    let difference = largest_difference(&from_source, &from_cooked);
    assert!(difference <= 6, "cooked differs by {difference}");
    assert!(renderer.gpu.take_fault().is_none());
}

/// A flat plane whose one layer leans every normal toward the image's top. `SunData::direction` is
/// the way the light travels, so the sun standing at -z travels toward +z.
#[test]
fn needs_gpu_terrain_normal_map_green_tilts_like_a_mesh() {
    let Some(renderer) = skip_or_renderer("terrain_normal_map_green_tilts_like_a_mesh") else {
        return;
    };
    let sun = |travel_z: f32| {
        test_sun_framed(
            Vec3::new(0.0, -0.5, travel_z),
            Vec3::splat(2.0),
            0.002,
            (80.0, 1.0, 200.0),
        )
    };
    let leaning = source_map(&painted(|_, _| [128, 200, 255, 255]));
    let maps = TerrainLayerMaps {
        surface: Some(leaning),
        ..albedo_only(None, TerrainProjection::Top)
    };
    let mut scene = overhead_scene();
    scene.ambient = [0.0; 3];
    scene.terrain = Some(
        flat_terrain(Vec3::ZERO, |_| 0.0, 23)
            .with_cast_shadows(false)
            .with_layer_maps(vec![maps])
            .expect("valid maps"),
    );
    let [from_minus_z, from_plus_z] = [1.0, -1.0].map(|travel_z| {
        scene.sun = Some(sun(travel_z));
        pixel(&renderer, &scene, FRAME.0 / 2, FRAME.1 / 2)
    });
    assert!(
        from_minus_z[0] > from_plus_z[0] + 20,
        "ground: lit from -z {from_minus_z:?}, from +z {from_plus_z:?}"
    );

    // The mesh twin: the quad laid flat, its image's top toward -z.
    let mut quad = normal_mapped_quad(0x6EE2);
    let textures = quad.textures.as_mut().expect("the quad's textures");
    let normal = textures.normal.as_mut().expect("the quad's normal map");
    normal.image = source_map(&painted(|_, _| [128, 200, 255, 255]));
    let mut mesh = cooked_map_scene(quad);
    let flat = Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    let mut instance = mesh.meshes[0];
    instance.model = Mat4::from_scale(Vec3::splat(40.0)) * flat;
    instance.normal_matrix = Mat3::from_mat4(flat);
    instance.cast_shadows = false;
    mesh.meshes = vec![instance].into();
    mesh.camera = scene.camera;
    mesh.ambient = [0.0; 3];
    let [from_minus_z, from_plus_z] = [1.0, -1.0].map(|travel_z| {
        mesh.sun = Some(sun(travel_z));
        pixel(&renderer, &mesh, FRAME.0 / 2, FRAME.1 / 2)
    });
    assert!(
        from_minus_z[0] > from_plus_z[0] + 20,
        "mesh: lit from -z {from_minus_z:?}, from +z {from_plus_z:?}"
    );
}

#[test]
fn needs_gpu_terrain_triplanar_side_is_upright() {
    let Some(renderer) = skip_or_renderer("terrain_triplanar_side_is_upright") else {
        return;
    };
    assert_the_cliff_is_upright(&renderer, Vec3::X, 24);
    assert_the_cliff_is_upright(&renderer, Vec3::Z, 25);
}

/// A cliff rising along `rise` (+x or +z), seen from its low side, under an image bright on top.
fn assert_the_cliff_is_upright(renderer: &Renderer, rise: Vec3, hash: u64) {
    const HEIGHT: f32 = 16.0;
    let side = 129u32;
    // A point's distance along `rise`; the face runs from 0 to 1.
    let along = |i: u32| {
        let step = if rise == Vec3::X { i % side } else { i / side };
        step as f32 - 64.0
    };
    let heights: Vec<f32> = (0..side * side)
        .map(|i| if along(i) > 0.0 { HEIGHT } else { 0.0 })
        .collect();
    let steep = (Vec3::Y - rise * HEIGHT).normalize().to_array();
    let normals: Vec<[f32; 3]> = (0..side * side)
        .map(|i| {
            if along(i) == 0.0 || along(i) == 1.0 {
                steep
            } else {
                [0.0, 1.0, 0.0]
            }
        })
        .collect();
    let halves = source_map(&painted(|_, y| if y < 32 { [235; 4] } else { [10; 4] }));
    let maps = TerrainLayerMaps {
        tiling: 1.0 / HEIGHT,
        ..albedo_only(Some(halves), TerrainProjection::Triplanar)
    };
    let cliff = TerrainDraw::new(
        [side, side],
        1.0,
        Vec3::ZERO,
        heights.into(),
        normals.into(),
        [0.8; 3],
        1.0,
        hash,
    )
    .expect("a valid terrain")
    .with_layer_maps(vec![maps])
    .expect("valid maps");
    let mut scene = overhead_scene();
    let eye_level = Vec3::Y * (HEIGHT / 2.0);
    let position = eye_level - rise * 30.0;
    scene.camera.position = position;
    scene.camera.view = Mat4::look_at_rh(position, eye_level, Vec3::Y);
    scene.terrain = Some(cliff);
    let [near_top, near_foot] = [0.85, 0.15].map(|up: f32| {
        let on_face = rise * up + Vec3::Y * (up * HEIGHT);
        let (x, y) = pixel_of(&scene, on_face, FRAME.0, FRAME.1);
        pixel(renderer, &scene, x, y)
    });
    assert!(
        near_top[0] > near_foot[0] + 60,
        "the image's top belongs at the cliff's, rising {rise}: top {near_top:?}, foot {near_foot:?}"
    );
}

#[test]
fn needs_gpu_terrain_unsupported_cooked_maps_are_an_error() {
    use ludion_assets::cooked::{CompressedFormat, CompressedImage};

    let Some(renderer) = skip_or_renderer("terrain_unsupported_cooked_maps_are_an_error") else {
        return;
    };
    let Some(format) = [CompressedFormat::Bc7, CompressedFormat::Astc4x4]
        .into_iter()
        .find(|format| !renderer.supports_compressed(*format))
    else {
        eprintln!(
            "SKIPPED terrain_unsupported_cooked_maps_are_an_error: the device supports every format"
        );
        return;
    };
    let cooked = MapImage::Cooked(Arc::new(CookedMap {
        key: 41,
        image: CompressedImage {
            format,
            srgb: true,
            width: 4,
            height: 4,
            levels: vec![vec![0; 16]],
            mean: [1.0; 4],
        },
    }));
    let mut scene = overhead_scene();
    scene.terrain = Some(mapped_plane(albedo_only(
        Some(cooked),
        TerrainProjection::Top,
    )));
    let error = renderer
        .render(&scene, FrameSize::native(FRAME.0, FRAME.1))
        .expect_err("an unsampleable map fails the frame");
    assert_eq!(error.code, ludion_core::codes::code::TERRAIN_LAYER_MAPS);
    assert!(renderer.gpu.take_fault().is_none());
}
