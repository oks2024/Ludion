//! Secondary views: each [`RenderScene::views`] entry is the main scene seen through another camera,
//! drawn through the ordinary frame graph into a texture the UI pass samples in the same frame.
//!
//! A view is a derived frame, as a probe face is ([`crate::probe_capture::face_scene`]); unlike a face
//! it keeps the sprites, markers, particles, text, decals, blended meshes and the ground, and draws
//! the ordinary frame graph with its cull. It drops what belongs to the screen (the UI, the
//! viewmodel, silhouettes, the debug view) and the screen-space effects that need history or the
//! main camera; a view's own `screen_effects` run as the last step of its frame.

use super::terrain_draw::{set_terrain_counters, terrain_counts_into};
use super::{CacheEviction, Renderer};
use crate::graph::{AntiAliasing, FrameSize, PostChain, build_frame_graph};
use crate::layers::Keep;
use crate::scene::{PostData, RenderScene, Silhouettes, StaticRange, ViewPost};
use crate::terrain::tree::MAX_LEVELS;
use ludion_core::diagnostics::Diagnostic;
use ludion_render_graph::{RenderedImage, schedule};

/// The scene `scene.views[index]` renders: `scene` seen through that view's camera, keeping the items
/// the view's layers draw (from the full scene when the frame is layered), without the UI,
/// other views, viewmodel, silhouettes, debug view, SSAO, SSR, depth of field, light shafts or light
/// scatter, and with the view's own screen effects in place of the main frame's. Everything else,
/// the ground, lights with their shadows, the sun with the main camera's cascade fit, the
/// environment, GI and the probes, stays, unless the view is `unlit`: then it has no lights, sun,
/// GI, voxel grid or probes, a flat ambient of 1 and no environment lighting. The view's
/// `background` replaces the clear and the sky; its `post` replaces the imaging (never the scene's
/// fog, which `fog: false` zeroes for the view).
///
/// # Panics
/// If `index` is not a view of `scene`.
///
/// # Example
/// ```
/// use ludion_renderer::{RenderScene, RenderViewData, ViewPost, view_scene};
///
/// let mut scene = RenderScene::empty((1280, 720));
/// scene.views.push(RenderViewData {
///     name: "radar".into(),
///     size: (256, 256),
///     camera: scene.camera,
///     layers: u32::MAX,
///     lights: u32::MAX,
///     sun: true,
///     background: None,
///     unlit: false,
///     fog: true,
///     post: ViewPost::Scene,
///     screen_effects: Vec::new(),
/// });
/// let derived = view_scene(&scene, 0);
/// assert!(derived.views.is_empty() && derived.ui.is_empty());
/// assert!(derived.screen_effects.is_empty());
/// ```
pub fn view_scene(scene: &RenderScene, index: usize) -> RenderScene {
    let source = scene.layered.as_deref();
    let mut out = source.map_or(scene, |s| &s.scene).clone();
    out.layered = None;
    if source.is_some() {
        // Probes capture the main frame's world; the view resolves to the same key, a cache hit.
        out.probe_world = scene.probe_world.clone();
    }
    out.camera = scene.views[index].camera;
    out.cull_camera = None;
    // The gun belongs to the screen, not the world.
    let mut keep = Keep::all(&out);
    for (kept, mesh) in keep.meshes.iter_mut().zip(&out.meshes) {
        *kept = !mesh.viewmodel;
    }
    for (kept, particle) in keep.particles.iter_mut().zip(&out.particles) {
        *kept = !particle.viewmodel;
    }
    if let Some(source) = source {
        let by_layer = source
            .masks
            .keep_with(scene.views[index].layers, scene.views[index].lights);
        for (kept, layer) in keep.meshes.iter_mut().zip(&by_layer.meshes) {
            *kept &= layer;
        }
        for (kept, layer) in keep.particles.iter_mut().zip(&by_layer.particles) {
            *kept &= layer;
        }
        keep.blended = by_layer.blended;
        keep.sprites = by_layer.sprites;
        keep.ground_markers = by_layer.ground_markers;
        keep.drop_shadows = by_layer.drop_shadows;
        keep.decals = by_layer.decals;
        keep.texts = by_layer.texts;
        keep.lights = by_layer.lights;
        keep.spot_lights = by_layer.spot_lights;
    }
    out.retain(&keep);
    let view = &scene.views[index];
    if !view.sun {
        out.sun = None;
    }
    if view.unlit {
        out.lights.clear();
        out.spot_lights.clear();
        out.sun = None;
        out.gi = None;
        out.voxel = None;
        out.probes.clear();
        out.probe_world = None;
        out.ambient = [1.0; 3];
        out.unlit = true;
    }
    out.background = view.background;
    // The GI bake and inject are keyed on the lights and the sun: a view that lights differently draws
    // without GI rather than rebaking the main frame's volume.
    if out.lights != scene.lights || out.sun != scene.sun {
        out.gi = None;
        out.voxel = None;
    }
    // A view whose static set differs from the main frame's draws its statics as dynamics, so it never
    // swaps the renderer's one persistent static slot. The shared prefix goes with it: it never
    // outgrows the static range.
    if out.statics.key != scene.statics.key {
        out.statics = StaticRange::default();
        out.meshes.make_owned();
    }
    out.viewmodel = None;
    // A view has no mask to draw.
    out.silhouettes = Silhouettes::default();
    out.motion = None;
    out.debug_view = None;
    out.ui.clear();
    out.screen_effects = scene.views[index].screen_effects.clone();
    out.views.clear();
    for light in &mut out.lights {
        light.scatter = 0.0;
    }
    for light in &mut out.spot_lights {
        light.scatter = 0.0;
    }
    let world = out.post.unwrap_or_default();
    let (mut post, lut) = match &view.post {
        ViewPost::Scene => (world, out.lut.clone()),
        ViewPost::Passthrough => (PostData::passthrough(), None),
        ViewPost::Profile { post, lut } => (**post, lut.clone()),
    };
    // The medium is the world's, whatever the look.
    post.fog_density = world.fog_density;
    post.fog_color = world.fog_color;
    post.fog_start = world.fog_start;
    post.fog_height = world.fog_height;
    post.fog_height_falloff = world.fog_height_falloff;
    post.fog_albedo = world.fog_albedo;
    post.fog_sky = world.fog_sky;
    post.fog_anisotropy = world.fog_anisotropy;
    if !view.fog {
        post.fog_density = 0.0;
    }
    post.ssao = 0.0;
    post.ssr = 0.0;
    post.shafts = 0.0;
    post.dof = 0.0;
    post.paint = 0.0;
    out.post = Some(post);
    out.lut = lut;
    out
}

/// A view's frame size: its own texels, at native scale.
fn view_size(scene: &RenderScene, index: usize) -> FrameSize {
    let (w, h) = scene.views[index].size;
    FrameSize::native(w, h)
}

/// Renders every view of `scene` into a fresh `Rgba8UnormSrgb` texture each, in `views` order, and
/// returns their views for the UI pass to sample. Called after the main scene's probe resolve, so the
/// views' own resolves are cache hits (a view keeps `probes` and `probe_world`).
pub(super) fn render_views(
    r: &Renderer,
    scene: &RenderScene,
) -> Result<Vec<wgpu::TextureView>, Diagnostic> {
    let mut targets = Vec::with_capacity(scene.views.len());
    for index in 0..scene.views.len() {
        let size = view_size(scene, index).validate()?;
        let derived = view_scene(scene, index);
        let chain = PostChain {
            aa: AntiAliasing::Off,
            ..r.frame_chain(&derived)
        };
        let (graph, output) = build_frame_graph(size, chain);
        let scheduled = schedule(&graph)?;
        let recorder =
            r.prepare_frame_with(&derived, size, None, CacheEviction::Keep, chain, true)?;
        let (width, height) = size.output;
        let texture = r.gpu().device().create_texture(&wgpu::TextureDescriptor {
            label: Some("ludion secondary view"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        r.gpu()
            .execute_into(&scheduled, &recorder, &[(output, texture.as_image_copy())])?;
        targets.push(texture.create_view(&wgpu::TextureViewDescriptor::default()));
    }
    Ok(targets)
}

/// The `dump-graph` JSON of `scene`'s frame: the main graph for `size` and `chain`, plus, under a
/// trailing `views` key, the graph each [`RenderScene::views`] entry renders — [`view_scene`] at the
/// view's own native size with anti-aliasing off. `view_chain` gives a view's chain from its derived
/// scene (the caller's quality mask, as it masks the main chain). A scene with no view dumps the
/// bytes [`dump_frame_graph_json`](crate::dump_frame_graph_json) does. CPU-only, no GPU.
///
/// # Errors
/// `L2012` for an unusable view size; `L2001`/`L2002` if a graph does not schedule.
///
/// # Example
/// ```
/// use ludion_renderer::{FrameSize, PostChain, RenderScene, dump_scene_frame_graph_json};
///
/// let scene = RenderScene::empty((1280, 720));
/// let size = FrameSize::native(1280, 720);
/// let json = dump_scene_frame_graph_json(&scene, size, PostChain::default(), |_| {
///     PostChain::default()
/// })
/// .unwrap();
/// assert!(!json.contains("\"views\""));
/// ```
pub fn dump_scene_frame_graph_json(
    scene: &RenderScene,
    size: FrameSize,
    chain: PostChain,
    view_chain: impl Fn(&RenderScene) -> PostChain,
) -> Result<String, Diagnostic> {
    let (mut graph, _output) = build_frame_graph(size, chain);
    let mut patches = Vec::new();
    let mut levels = [0; MAX_LEVELS];
    if let Some(draw) = &scene.terrain {
        let (count, far) = terrain_counts_into(draw, scene, &mut patches, &mut levels);
        set_terrain_counters(&mut graph, &levels[..count], far);
    }
    let main = schedule(&graph)?;
    let mut scheduled = Vec::with_capacity(scene.views.len());
    for (index, view) in scene.views.iter().enumerate() {
        let derived = view_scene(scene, index);
        let chain = PostChain {
            aa: AntiAliasing::Off,
            ..view_chain(&derived)
        };
        let (mut graph, _output) = build_frame_graph(view_size(scene, index).validate()?, chain);
        if let Some(draw) = &derived.terrain {
            let (count, far) = terrain_counts_into(draw, &derived, &mut patches, &mut levels);
            set_terrain_counters(&mut graph, &levels[..count], far);
        }
        scheduled.push((view.name.as_str(), schedule(&graph)?));
    }
    let views: Vec<(&str, &_)> = scheduled.iter().map(|(n, s)| (*n, s)).collect();
    Ok(main.dump_graph_json_with_views(&views))
}

impl Renderer {
    /// Like [`Renderer::render_view`], but with per-pass timestamp queries: the view's own timings as
    /// JSON, the shape of [`Renderer::dump_timings_json`] (the numbers are not stable).
    ///
    /// # Errors
    /// `L2012` for an unusable size; `L2005` if timestamp readback fails on a timestamp-capable adapter.
    ///
    /// # Panics
    /// If `index` is not a view of `scene`.
    ///
    /// # Example
    /// ```no_run
    /// use ludion_renderer::{RenderScene, RenderViewData, Renderer, ViewPost};
    ///
    /// let renderer = Renderer::new()?;
    /// let mut scene = RenderScene::empty((1280, 720));
    /// scene.views.push(RenderViewData {
    ///     name: "radar".into(),
    ///     size: (256, 256),
    ///     camera: scene.camera,
    ///     layers: u32::MAX,
    ///     lights: u32::MAX,
    ///     sun: true,
    ///     background: None,
    ///     unlit: false,
    ///     fog: true,
    ///     post: ViewPost::Scene,
    ///     screen_effects: Vec::new(),
    /// });
    /// let json = renderer.dump_view_timings_json(&scene, 0)?;
    /// assert!(json.contains("timestamps_supported"));
    /// # Ok::<(), ludion_core::diagnostics::Diagnostic>(())
    /// ```
    pub fn dump_view_timings_json(
        &self,
        scene: &RenderScene,
        index: usize,
    ) -> Result<String, Diagnostic> {
        let derived = view_scene(scene, index);
        let size = view_size(scene, index).validate()?;
        let chain = PostChain {
            aa: AntiAliasing::Off,
            ..self.frame_chain(&derived)
        };
        let recorder =
            self.prepare_frame_with(&derived, size, None, CacheEviction::Keep, chain, true)?;
        let (mut graph, output) = build_frame_graph(size, chain);
        if let Some(terrain) = &recorder.terrain {
            terrain.set_counters(&mut graph);
        }
        let scheduled = schedule(&graph)?;
        self.gpu()
            .dump_timings_json(&scheduled, output, Some(&recorder))
    }

    /// Renders `scene.views[index]` alone, as the image its `UiRect` would show: the same derived scene
    /// and graph as the in-frame view, read back. For tests and tools.
    ///
    /// # Errors
    /// `L2010` / `L2011` if the GPU rejected the work or the device was lost; `L2012` for an
    /// unusable size.
    ///
    /// # Panics
    /// If `index` is not a view of `scene`.
    ///
    /// # Example
    /// ```no_run
    /// use ludion_renderer::{RenderScene, RenderViewData, Renderer, ViewPost};
    ///
    /// let renderer = Renderer::new()?;
    /// let mut scene = RenderScene::empty((1280, 720));
    /// scene.views.push(RenderViewData {
    ///     name: "radar".into(),
    ///     size: (256, 256),
    ///     camera: scene.camera,
    ///     layers: u32::MAX,
    ///     lights: u32::MAX,
    ///     sun: true,
    ///     background: None,
    ///     unlit: false,
    ///     fog: true,
    ///     post: ViewPost::Scene,
    ///     screen_effects: Vec::new(),
    /// });
    /// let image = renderer.render_view(&scene, 0)?;
    /// assert_eq!((image.width, image.height), (256, 256));
    /// # Ok::<(), ludion_core::diagnostics::Diagnostic>(())
    /// ```
    pub fn render_view(
        &self,
        scene: &RenderScene,
        index: usize,
    ) -> Result<RenderedImage, Diagnostic> {
        let derived = view_scene(scene, index);
        let size = view_size(scene, index).validate()?;
        let chain = PostChain {
            aa: AntiAliasing::Off,
            ..self.frame_chain(&derived)
        };
        let (graph, output) = build_frame_graph(size, chain);
        let scheduled = schedule(&graph)?;
        let recorder =
            self.prepare_frame_with(&derived, size, None, CacheEviction::Keep, chain, true)?;
        self.gpu().execute(&scheduled, output, &recorder)
    }
}
