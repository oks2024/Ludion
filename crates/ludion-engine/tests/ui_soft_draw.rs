//! Feather, glow and gradient on the GPU. Each test draws a plain shape beside a soft twin in one scene
//! and compares them, never absolute colours. Skips without an adapter.

use ludion_core::time::{SimTime, TickRate};
use ludion_engine::ui::ui_hit;
use ludion_engine::{FrameSize, render_scene};

const VIEWPORT: (u32, u32) = (960, 540);
/// Canvas units to pixels at the 960x540 viewport.
const PS: f32 = 0.5;

const HEAD: &str = "format: 1
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 5.0
      Camera: {}
";

/// One `UiShape` entity at pixel `(x, y)` (its origin); `body` is its YAML after `UiShape:`, indented 8.
fn shape(x: f32, y: f32, body: &str) -> String {
    format!(
        "  - components:
      UiShape:
        offset:
          - {}
          - {}
{body}",
        x / PS,
        y / PS
    )
}

fn render(
    scene: &str,
) -> Option<(
    ludion_renderer::RenderedImage,
    ludion_ecs::World,
    Vec<ludion_core::ids::EntityId>,
)> {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ludion-ui-soft-draw-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("scene.yaml");
    std::fs::write(&path, scene).unwrap();
    let outcome = match render_scene(&path, FrameSize::native(VIEWPORT.0, VIEWPORT.1), false) {
        Ok(outcome) => outcome,
        Err(errors) if ludion_core::require_gpu::is_no_adapter(&errors) => {
            eprintln!("SKIPPED: no GPU adapter available");
            return None;
        }
        Err(errors) => panic!("render failed: {errors:?}"),
    };
    let registry = ludion_engine::builtin_registry();
    let checked = ludion_scene::check(scene, &registry).expect("the scene validates");
    let world = ludion_scene::instantiate(&checked, &registry).expect("the scene instantiates");
    let ids: Vec<_> = world.entities().collect();
    Some((outcome.image, world, ids))
}

fn luma(image: &ludion_renderer::RenderedImage, x: i32, y: i32) -> u32 {
    let i = ((y as u32 * image.width + x as u32) * 4) as usize;
    u32::from(image.rgba[i]) + u32::from(image.rgba[i + 1]) + u32::from(image.rgba[i + 2])
}

const GLOW_PX: i32 = 10;
const GLOW: &str = "        glow:
          color:
            - 1.0
            - 1.0
            - 1.0
            - 1.0
          width: 20.0
";

/// Luma along the ray straight up from `(x, y)`, from `from` to `to` pixels.
fn up(
    image: &ludion_renderer::RenderedImage,
    x: i32,
    y: i32,
    range: std::ops::RangeInclusive<i32>,
) -> Vec<u32> {
    range.map(|k| luma(image, x, y - k)).collect()
}

/// Asserts the soft twin's halo along the ray up from each origin: brighter than the plain twin just
/// outside the edge, never brightening with distance, and equal to the plain twin past the glow's reach.
fn assert_glow(shape_yaml: &str, edge_px: i32) {
    let dark = "        fill:
          - 0.1
          - 0.1
          - 0.1
          - 1.0
";
    let scene = format!(
        "{HEAD}{}{}",
        shape(100.0, 150.0, &format!("{shape_yaml}{dark}")),
        shape(300.0, 150.0, &format!("{shape_yaml}{dark}{GLOW}")),
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    let range = edge_px + 2..=edge_px + GLOW_PX;
    let plain = up(&image, 100, 150, range.clone());
    let soft = up(&image, 300, 150, range);
    assert!(
        soft[0] > plain[0] + 30,
        "bright at the edge: {soft:?} vs {plain:?}"
    );
    assert!(soft.windows(2).all(|w| w[1] <= w[0]), "monotonic: {soft:?}");
    let far = edge_px + GLOW_PX + 3..=edge_px + GLOW_PX + 8;
    assert_eq!(up(&image, 300, 150, far.clone()), up(&image, 100, 150, far));
}

#[test]
fn needs_gpu_a_circle_glows_outside_its_edge_and_stops_at_its_width() {
    assert_glow(
        "        shape:
          type: circle
          radius: 60.0
",
        30,
    );
}

#[test]
fn needs_gpu_a_ring_glows_outside_its_edge_and_stops_at_its_width() {
    assert_glow(
        "        shape:
          type: ring
          radius: 60.0
          thickness: 20.0
",
        30,
    );
}

#[test]
fn needs_gpu_a_wedge_glows_outside_its_edge_and_stops_at_its_width() {
    assert_glow(
        "        shape:
          type: wedge
          radius: 60.0
          start_deg: 270.0
          sweep_deg: 180.0
",
        30,
    );
}

#[test]
fn needs_gpu_exp_falls_below_smooth_below_linear_late_in_the_glow() {
    let body = |falloff: &str| {
        format!(
            "        shape:
          type: circle
          radius: 40.0
        fill:
          - 0.1
          - 0.1
          - 0.1
          - 1.0
        glow:
          color:
            - 1.0
            - 1.0
            - 1.0
            - 1.0
          width: 40.0
          falloff: {falloff}
"
        )
    };
    let scene = format!(
        "{HEAD}{}{}{}",
        shape(100.0, 150.0, &body("linear")),
        shape(300.0, 150.0, &body("smooth")),
        shape(500.0, 150.0, &body("exp")),
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    // Radius 20 px, glow 20 px: 15 px past the edge is three quarters of the reach, where the smooth
    // curve has dropped below the linear one and the exponential tail is almost gone.
    let at = |x| luma(&image, x, 150 - 35);
    let (linear, smooth, exp) = (at(100), at(300), at(500));
    assert!(
        exp + 30 < smooth && smooth + 30 < linear,
        "{exp} {smooth} {linear}"
    );
}

#[test]
fn needs_gpu_feather_fades_the_edge_inward_and_leaves_the_centre() {
    let body = |feather: &str| {
        format!(
            "        shape:
          type: circle
          radius: 80.0
        fill:
          - 1.0
          - 1.0
          - 1.0
          - 1.0
{feather}"
        )
    };
    let scene = format!(
        "{HEAD}{}{}",
        shape(100.0, 150.0, &body("")),
        shape(300.0, 150.0, &body("        feather: 40.0\n")),
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    assert_eq!(luma(&image, 100, 150), luma(&image, 300, 150));
    // Radius 40 px, feather 20 px: 3 px inside the edge the twin is well short of the plain fill.
    assert!(luma(&image, 300, 150 - 37) + 60 < luma(&image, 100, 150 - 37));
    // Past the edge both are the clear colour.
    assert_eq!(luma(&image, 300, 150 - 46), luma(&image, 100, 150 - 46));
}

#[test]
fn needs_gpu_a_gradient_darkens_from_the_origin_to_the_rim() {
    let scene = format!(
        "{HEAD}{}",
        shape(
            200.0,
            150.0,
            "        shape:
          type: circle
          radius: 80.0
        gradient:
          inner:
            - 1.0
            - 1.0
            - 1.0
            - 1.0
          outer:
            - 0.1
            - 0.1
            - 0.1
            - 1.0
"
        ),
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    let ramp: Vec<u32> = (0..=36)
        .step_by(6)
        .map(|k| luma(&image, 200 + k, 150))
        .collect();
    assert!(ramp.windows(2).all(|w| w[1] < w[0]), "{ramp:?}");
}

#[test]
fn needs_gpu_ui_hit_is_none_at_a_lit_glow_pixel() {
    let scene = format!(
        "{HEAD}{}",
        shape(
            200.0,
            150.0,
            &format!(
                "        shape:
          type: circle
          radius: 60.0
        fill:
          - 0.1
          - 0.1
          - 0.1
          - 1.0
{GLOW}"
            )
        ),
    );
    let Some((image, world, ids)) = render(&scene) else {
        return;
    };
    let clear = luma(&image, 200 + 60, 150);
    assert!(luma(&image, 200 + 35, 150) > clear + 30, "the glow is lit");
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    let shape = ids[1];
    assert!(!ui_hit(&world, shape, VIEWPORT, [235.0, 150.0], now));
    assert!(ui_hit(&world, shape, VIEWPORT, [225.0, 150.0], now));
}

#[test]
fn needs_gpu_a_rotated_rounded_rect_glows_symmetrically_about_its_origin() {
    let scene = format!(
        "{HEAD}{}",
        shape(
            300.0,
            200.0,
            &format!(
                "        shape:
          type: rounded_rect
          size:
            - 200.0
            - 100.0
          corner_radius: 20.0
        fill:
          - 0.1
          - 0.1
          - 0.1
          - 1.0
        rotation: 30.0
{GLOW}"
            )
        ),
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    for (dx, dy) in [(60, 0), (0, 40), (70, 30), (-45, 55), (95, -10), (0, 52)] {
        let a = luma(&image, 300 + dx, 200 + dy);
        // The origin sits on a pixel corner, so the mirror pixel is one further out.
        let b = luma(&image, 299 - dx, 199 - dy);
        assert!(a.abs_diff(b) <= 6, "({dx}, {dy}): {a} vs {b}");
    }
    // The halo is lit just outside the turned edge.
    assert!(luma(&image, 300, 200 - 36) > luma(&image, 300, 200 - 80) + 20);
}
