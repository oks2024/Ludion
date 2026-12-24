//! The maps of a chain's coarser levels: uploaded, drawn and kept like the base's.

use super::*;

/// The model scale that draws the quad under [`SWITCH`], about ten pixels wide.
const SMALL: f32 = 0.2;
/// The screen size under which the test chain's one level takes over.
const SWITCH: f32 = 0.5;

const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];

/// A 64×64 map whose left half is `left` and right half `right`.
pub(super) fn split_map(hash: u64, left: [u8; 4], right: [u8; 4]) -> MeshTexture {
    let row = [left.repeat(32), right.repeat(32)].concat();
    MeshTexture {
        image: MapImage::Source(Arc::new(crate::scene::TextureImage {
            width: 64,
            height: 64,
            rgba: row.repeat(64),
            hash,
            filter_linear: true,
            premultiplied_on_load: false,
            mean: [1.0; 4],
        })),
        wrap: crate::scene::TextureWrap::Clamp,
    }
}

/// The unit quad with one map in the base-colour or emissive slot, its vertex material emitting at
/// `emissive`.
pub(super) fn mapped_quad(
    hash: u64,
    map: MeshTexture,
    slot_is_emissive: bool,
    emissive: f32,
) -> MeshData {
    let mut quad = normal_mapped_quad(hash);
    quad.materials = [1.0, 0.0, emissive].repeat(4);
    let textures = quad.textures.as_mut().expect("the quad's textures");
    textures.normal = None;
    if slot_is_emissive {
        textures.emissive = Some(map);
    } else {
        textures.base_color = Some(map);
    }
    quad
}

pub(super) fn chain(mut base: MeshData, level: MeshData) -> Arc<MeshData> {
    base.lods = vec![crate::scene::MeshLod {
        mesh: Arc::new(level),
        screen_size: SWITCH,
    }];
    Arc::new(base)
}

/// The base names a red map and its level a green one.
fn red_green_chain(hash: u64) -> Arc<MeshData> {
    chain(
        mapped_quad(hash, split_map(hash + 2, RED, RED), false, 0.0),
        mapped_quad(hash + 1, split_map(hash + 3, GREEN, GREEN), false, 0.0),
    )
}

fn quad_scene(mesh: Arc<MeshData>, scale: f32) -> RenderScene {
    let mut scene = cooked_map_scene((*mesh).clone());
    scene.meshes[0].model = Mat4::from_scale(Vec3::splat(scale));
    // No bloom or tone curve, so each texel's colour reads as itself.
    scene.post = Some(exact_post());
    scene
}

fn level_key(mesh: &MeshData) -> MeshTextureKey {
    let map = mesh.lods[0].mesh.textures.as_ref().expect("level textures");
    mesh_texture_key(map.base_color.as_ref().expect("level map"), true, None)
}

fn base_key(mesh: &MeshData) -> MeshTextureKey {
    let map = mesh.textures.as_ref().expect("base textures");
    mesh_texture_key(map.base_color.as_ref().expect("base map"), true, None)
}

pub(super) fn pixel(image: &RenderedImage, x: u32, y: u32) -> [u8; 3] {
    let at = ((y * image.width + x) * 4) as usize;
    [image.rgba[at], image.rgba[at + 1], image.rgba[at + 2]]
}

pub(super) fn draw(renderer: &Renderer, scene: &RenderScene) -> RenderedImage {
    renderer
        .render(scene, FrameSize::native(64, 64))
        .expect("render succeeds")
}

pub(super) fn assert_red([r, g, _]: [u8; 3], what: &str) {
    assert!(r > 80 && g < r / 2, "{what}: expected red, got {r},{g}");
}

pub(super) fn assert_green([r, g, _]: [u8; 3], what: &str) {
    assert!(g > 80 && r < g / 2, "{what}: expected green, got {r},{g}");
}

/// Small on screen, the level draws with its own map; large, the base does.
#[test]
fn needs_gpu_a_level_draws_with_its_own_map() {
    let Some(renderer) = renderer_or_skip("a_level_draws_with_its_own_map") else {
        return;
    };
    if !renderer.gpu.supports_indirect_first_instance() {
        return;
    }
    let mesh = red_green_chain(0x1A9_0000);
    let small = draw(&renderer, &quad_scene(mesh.clone(), SMALL));
    assert_green(pixel(&small, 32, 32), "the level");
    let large = draw(&renderer, &quad_scene(mesh, 1.0));
    assert_red(pixel(&large, 32, 32), "the base");
}

/// A level's map stays cached while any frame references its mesh, and leaves with it.
#[test]
fn needs_gpu_a_levels_map_is_kept_while_the_mesh_is_referenced() {
    let Some(renderer) = renderer_or_skip("a_levels_map_is_kept") else {
        return;
    };
    if !renderer.gpu.supports_indirect_first_instance() {
        return;
    }
    let mesh = red_green_chain(0x1A9_0100);
    let scene = quad_scene(mesh.clone(), SMALL);
    draw(&renderer, &scene);
    assert_eq!(renderer.uploads().mesh_maps, 2, "base and level maps");
    let again = draw(&renderer, &scene);
    assert_eq!(
        renderer.uploads().mesh_maps,
        2,
        "a later frame uploads none"
    );
    let cached = |key| renderer.mesh_texture_cache.borrow().contains_key(&key);
    assert!(cached(level_key(&mesh)), "the level's map was evicted");
    assert_green(pixel(&again, 32, 32), "the level, a frame later");

    draw(&renderer, &RenderScene::empty((64, 64)));
    assert!(!cached(base_key(&mesh)), "the base's map outlived the mesh");
    assert!(
        !cached(level_key(&mesh)),
        "the level's map outlived the mesh"
    );
}

/// Prewarming a chain uploads its level's map before the first draw.
#[test]
fn needs_gpu_a_prewarmed_chain_uploads_its_levels_map() {
    let Some(renderer) = renderer_or_skip("a_prewarmed_chain_uploads_its_levels_map") else {
        return;
    };
    let mesh = red_green_chain(0x1A9_0200);
    let mut warm = RenderScene::empty((64, 64));
    warm.prewarm = vec![mesh.clone()];
    draw(&renderer, &warm);
    assert_eq!(renderer.uploads().mesh_maps, 2, "base and level maps");
    draw(&renderer, &quad_scene(mesh, SMALL));
    assert_eq!(
        renderer.uploads().mesh_maps,
        2,
        "the first draw uploads none"
    );
}

/// A strongly emissive level with its own half-black emissive map stays dark on the black half.
#[test]
fn needs_gpu_a_levels_emissive_map_masks_its_emission() {
    let Some(renderer) = renderer_or_skip("a_levels_emissive_map_masks_its_emission") else {
        return;
    };
    if !renderer.gpu.supports_indirect_first_instance() {
        return;
    }
    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const WHITE: [u8; 4] = [255; 4];
    let halves = |hash: u64, left, right| {
        let mesh = chain(
            mapped_quad(hash, split_map(hash + 2, WHITE, WHITE), true, 8.0),
            mapped_quad(hash + 1, split_map(hash + 3, left, right), true, 8.0),
        );
        let mut scene = quad_scene(mesh, SMALL);
        scene.ambient = [0.0; 3];
        scene.meshes[0].use_vertex_material = true;
        let image = draw(&renderer, &scene);
        (pixel(&image, 29, 32)[0], pixel(&image, 35, 32)[0])
    };
    let (left, right) = halves(0x1A9_0300, WHITE, BLACK);
    let (_, lit_right) = halves(0x1A9_0400, WHITE, WHITE);
    assert!(lit_right > 200, "the white control emits ({lit_right})");
    assert!(left > 200, "the white half emits ({left})");
    assert!(right < 40, "the black half stays dark ({right})");
}
