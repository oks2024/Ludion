//! The drawn ground: its depth, its determinism and its counters.

use ludion_core::math::glam::Vec4;
use ludion_render_graph::{PassKind, RenderGraph, TextureUsage};

use super::*;
use crate::TerrainDraw;

const SIZE: [u32; 2] = [129, 97];
const FRAME: (u32, u32) = (256, 144);

/// The plane `y = 2 + 0.1 x`: every level and every morph is exact on a linear field.
fn plane(x: f32) -> f32 {
    2.0 + 0.1 * x
}

fn terrain_scene() -> RenderScene {
    let [sx, sz] = SIZE;
    let heights: Vec<f32> = (0..sz)
        .flat_map(|_| (0..sx).map(|ix| plane(ix as f32 - (sx - 1) as f32 / 2.0)))
        .collect();
    let normal = Vec3::new(-0.1, 1.0, 0.0).normalize().to_array();
    let draw = TerrainDraw::new(
        SIZE,
        1.0,
        Vec3::ZERO,
        heights.into(),
        vec![normal; (sx * sz) as usize].into(),
        [0.3, 0.5, 0.2],
        0.9,
        1,
    )
    .expect("a valid terrain");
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
    scene.terrain = Some(draw);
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

    scene.terrain = None;
    assert!(!dump(&scene).contains("\"counters\""));
}
