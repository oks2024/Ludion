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

/// A `points:` block of YAML (indented 10) for `pts` in canvas units.
fn points_yaml(pts: &[[f32; 2]]) -> String {
    let mut out = String::from("          points:\n");
    for p in pts {
        out += &format!("            - - {}\n              - {}\n", p[0], p[1]);
    }
    out
}

/// A 256-point polygon circle of `radius` canvas units about the origin: the most points a polygon takes.
fn polygon_circle(radius: f32) -> Vec<[f32; 2]> {
    (0..256)
        .map(|k| {
            let a = std::f32::consts::TAU * k as f32 / 256.0;
            let (sin, cos) = ludion_core::math::sin_cos(a);
            [radius * cos, radius * sin]
        })
        .collect()
}

const WHITE_FILL: &str = "        fill:
          - 1.0
          - 1.0
          - 1.0
          - 1.0
";

fn glow_yaml(falloff: &str) -> String {
    format!(
        "        glow:
          color:
            - 1.0
            - 0.5
            - 0.25
            - 1.0
          width: 20.0
          falloff: {falloff}
"
    )
}

/// The largest luma difference between a polygon circle and an SDF circle of the same radius and soft
/// options, along a ray up from each origin at the radii that cross the fill, the edge and the halo.
fn twin_delta(soft: &str) -> Option<u32> {
    let polygon = format!(
        "        shape:
          type: polygon
{}{soft}",
        points_yaml(&polygon_circle(80.0))
    );
    let circle = format!(
        "        shape:
          type: circle
          radius: 80.0
{soft}"
    );
    let scene = format!(
        "{HEAD}{}{}",
        shape(150.0, 150.0, &polygon),
        shape(350.0, 150.0, &circle)
    );
    let (image, ..) = render(&scene)?;
    let mut worst = 0;
    for r in [0, 20, 36, 40, 44, 50, 58] {
        let (a, b) = (luma(&image, 150, 150 - r), luma(&image, 350, 150 - r));
        worst = worst.max(a.abs_diff(b));
        // Down and sideways, so a skewed fan or a seam shows too.
        let (a, b) = (luma(&image, 150 + r, 150), luma(&image, 350 + r, 150));
        worst = worst.max(a.abs_diff(b));
    }
    Some(worst)
}

#[test]
fn needs_gpu_a_polygon_circle_matches_the_sdf_circle_in_feather_glow_and_gradient() {
    // Luma is the sum of three channels: 12 is 4/255 each.
    let mut worst = 0;
    let gradient = "        gradient:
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
          radius: 70.0
";
    let cases = [
        format!("{WHITE_FILL}        feather: 4.0\n"),
        format!("{WHITE_FILL}{}", glow_yaml("linear")),
        format!("{WHITE_FILL}{}", glow_yaml("smooth")),
        format!("{WHITE_FILL}{}", glow_yaml("exp")),
        format!("{WHITE_FILL}        feather: 4.0\n{}", glow_yaml("smooth")),
        gradient.to_string(),
        format!("{gradient}{}", glow_yaml("linear")),
    ];
    for soft in &cases {
        let Some(delta) = twin_delta(soft) else {
            return;
        };
        eprintln!("twin delta {delta}");
        worst = worst.max(delta);
        assert!(delta <= 12, "{soft}: {delta}");
    }
    eprintln!("polygon/SDF twin max luma delta: {worst}");
}

const STROKE_8: &str = "        stroke:
          width: 8.0
          color:
            - 1.0
            - 1.0
            - 1.0
            - 1.0
";

fn polyline(x: f32, y: f32, pts: &[[f32; 2]], rest: &str) -> String {
    shape(
        x,
        y,
        &format!(
            "        shape:
          type: polyline
{}{rest}",
            points_yaml(pts)
        ),
    )
}

#[test]
fn needs_gpu_a_polyline_glows_just_outside_its_stroke_and_stops_at_its_width() {
    let line = [[-150.0, 0.0], [150.0, 0.0]];
    let scene = format!(
        "{HEAD}{}{}",
        polyline(200.0, 100.0, &line, STROKE_8),
        polyline(
            200.0,
            200.0,
            &line,
            &format!("{STROKE_8}{}", glow_yaml("linear"))
        ),
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    // The stroke is 4 px wide, so its edge is 2 px from the path; the halo reaches 10 px further.
    let out = |y, k: i32| luma(&image, 200, y - k);
    let plain: Vec<u32> = (4..=12).map(|k| out(100, k)).collect();
    let soft: Vec<u32> = (4..=12).map(|k| out(200, k)).collect();
    assert!(soft[0] > plain[0] + 30, "{soft:?} vs {plain:?}");
    assert!(soft.windows(2).all(|w| w[1] <= w[0]), "monotonic: {soft:?}");
    for k in 15..=20 {
        assert_eq!(out(200, k), out(100, k), "past the reach at {k}");
    }
}

#[test]
fn needs_gpu_a_butt_polyline_end_glows_like_an_sdf_butt_line() {
    let line = shape(
        200.0,
        200.0,
        &format!(
            "        shape:
          type: line
          from:
            - -100.0
            - 0.0
          to:
            - 100.0
            - 0.0
{STROKE_8}{}",
            glow_yaml("linear")
        ),
    );
    let scene = format!(
        "{HEAD}{}{line}",
        polyline(
            200.0,
            100.0,
            &[[-100.0, 0.0], [100.0, 0.0]],
            &format!("{STROKE_8}{}", glow_yaml("linear"))
        ),
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    // The end point is at x = 250 px; the corner halo spans 12 px either side of the path.
    let mut worst = 0;
    for x in [240, 246, 249, 251, 254, 258, 262, 266] {
        for k in -14..=14 {
            let (a, b) = (luma(&image, x, 100 + k), luma(&image, x, 200 + k));
            worst = worst.max(a.abs_diff(b));
        }
    }
    eprintln!("butt end max luma delta: {worst}");
    assert!(worst <= 12, "{worst}");
}

#[test]
fn needs_gpu_a_dashed_polyline_glows_continuously_across_its_gaps() {
    let line = [[-200.0, 0.0], [200.0, 0.0]];
    let dashed = "        dash:
          on: 40.0
          off: 40.0
";
    let scene = format!(
        "{HEAD}{}",
        polyline(
            300.0,
            150.0,
            &line,
            &format!("{STROKE_8}{dashed}{}", glow_yaml("linear"))
        ),
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    // The path starts at x = 200 px: a dash covers 200..220 px, the gap 220..240, a dash 240..260.
    let (dash_mid, gap_mid) = (210, 230);
    for k in [4, 6, 8] {
        let (a, b) = (
            luma(&image, dash_mid, 150 - k),
            luma(&image, gap_mid, 150 - k),
        );
        assert!(a.abs_diff(b) <= 8, "{k}: dash {a} gap {b}");
        assert!(
            b > luma(&image, gap_mid, 150 - 20) + 20,
            "the gap glows at {k}"
        );
    }
    // The gap's centre line itself is unlit by any stroke but lit by the halo.
    assert!(luma(&image, gap_mid, 150) > luma(&image, gap_mid, 150 - 30) + 20);
}

#[test]
fn needs_gpu_a_concave_polygon_glows_evenly_round_its_reflex_corner() {
    let l_shape = [
        [0.0, 0.0],
        [200.0, 0.0],
        [200.0, 80.0],
        [80.0, 80.0],
        [80.0, 200.0],
        [0.0, 200.0],
    ];
    let body = format!(
        "        shape:
          type: polygon
{}{WHITE_FILL}{}",
        points_yaml(&l_shape),
        glow_yaml("linear")
    );
    let scene = format!("{HEAD}{}", shape(100.0, 100.0, &body));
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    // The reflex corner is at (140, 140) px. Each distance out along its bisector is the same distance
    // from both edges as the same distance out from the middle of an edge.
    for d in [2, 4, 6, 8] {
        let diagonal = luma(&image, 140 + d, 140 + d);
        let beside_vertical = luma(&image, 140 + d, 170);
        let beside_horizontal = luma(&image, 170, 140 + d);
        assert!(
            diagonal.abs_diff(beside_vertical) <= 10 && diagonal.abs_diff(beside_horizontal) <= 10,
            "{d}: {diagonal} {beside_vertical} {beside_horizontal}"
        );
    }
}

#[test]
fn needs_gpu_a_feathered_polyline_is_softer_than_its_twin_inside_the_edge() {
    let line = [[-150.0, 0.0], [150.0, 0.0]];
    let wide = "        stroke:
          width: 40.0
          color:
            - 1.0
            - 1.0
            - 1.0
            - 1.0
";
    let scene = format!(
        "{HEAD}{}{}",
        polyline(200.0, 100.0, &line, wide),
        polyline(
            200.0,
            200.0,
            &line,
            &format!("{wide}        feather: 10.0\n")
        ),
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    // The stroke is 20 px wide: the edge is 10 px from the path. One pixel inside it the twin is softer;
    // the centre is full.
    assert!(luma(&image, 200, 200 - 9) + 40 < luma(&image, 200, 100 - 9));
    assert_eq!(luma(&image, 200, 200), luma(&image, 200, 100));
}

#[test]
fn needs_gpu_a_stroke_glow_is_not_darker_inside_a_gentle_turn_than_on_a_straight_stretch() {
    // Three 20 px segments turning 30 degrees at each vertex: with a 2 px half stroke and a 23 px glow
    // the inner offset is 25 px, its miter ~26 px is past the 20 px segments, so the inner join clamps.
    let dirs: Vec<[f32; 2]> = [0.0f32, 30.0, 60.0]
        .iter()
        .map(|deg| {
            let (sin, cos) = ludion_core::math::sin_cos(deg.to_radians());
            [cos, -sin]
        })
        .collect();
    let mut pts_px = vec![[0.0f32, 0.0]];
    for d in &dirs {
        let last = *pts_px.last().unwrap();
        pts_px.push([last[0] + 20.0 * d[0], last[1] + 20.0 * d[1]]);
    }
    let canvas: Vec<[f32; 2]> = pts_px.iter().map(|p| [p[0] / PS, p[1] / PS]).collect();
    let scene = format!(
        "{HEAD}{}",
        polyline(
            150.0,
            300.0,
            &canvas,
            &format!(
                "{STROKE_8}{}",
                glow_yaml("linear").replace("width: 20.0", "width: 46.0")
            )
        )
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    let inner = |d: [f32; 2]| [d[1], -d[0]];
    let at = |p: [f32; 2], n: [f32; 2], dist: f32| {
        luma(
            &image,
            (150.0 + p[0] + n[0] * dist).round() as i32,
            (300.0 + p[1] + n[1] * dist).round() as i32,
        )
    };
    let (n0, n1) = (inner(dirs[0]), inner(dirs[1]));
    let bisector = {
        let s = [n0[0] + n1[0], n0[1] + n1[1]];
        let len = (s[0] * s[0] + s[1] * s[1]).sqrt();
        [s[0] / len, s[1] / len]
    };
    let cos_half = ludion_core::math::cos(15f32.to_radians());
    let mid = [
        (pts_px[1][0] + pts_px[2][0]) / 2.0,
        (pts_px[1][1] + pts_px[2][1]) / 2.0,
    ];
    // At distance r from the stroke edge (2 px from the path) the turn's bisector point and the
    // straight stretch's normal point are the same distance from the polyline.
    for r in [6.0f32, 10.0, 14.0, 18.0] {
        let reach = 2.0 + r;
        let corner = at(pts_px[1], bisector, reach / cos_half);
        let straight = at(mid, n1, reach);
        assert!(
            corner + 6 >= straight,
            "r {r}: corner {corner} vs straight {straight}"
        );
    }
}

/// The largest luma difference between two halves of one image, at `radii` along the rays `dirs` from
/// `a` and from `b`.
fn ray_delta(
    image: &ludion_renderer::RenderedImage,
    a: (i32, i32),
    b: (i32, i32),
    dirs: &[[f32; 2]],
    radii: &[i32],
) -> u32 {
    let mut worst = 0;
    for d in dirs {
        for &r in radii {
            let at = |(x, y): (i32, i32)| {
                let (dx, dy) = ((d[0] * r as f32).round(), (d[1] * r as f32).round());
                luma(image, x + dx as i32, y + dy as i32)
            };
            worst = worst.max(at(a).abs_diff(at(b)));
        }
    }
    worst
}

#[test]
fn needs_gpu_a_stroke_only_polygon_circle_glows_inside_like_the_sdf_circle() {
    let soft = format!("{STROKE_8}{}", glow_yaml("linear"));
    let polygon = format!(
        "        shape:
          type: polygon
{}{soft}",
        points_yaml(&polygon_circle(80.0))
    );
    let circle = format!(
        "        shape:
          type: circle
          radius: 80.0
{soft}"
    );
    let scene = format!(
        "{HEAD}{}{}",
        shape(150.0, 150.0, &polygon),
        shape(350.0, 150.0, &circle)
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    // Radius 40 px, a 4 px stroke: its edges are at 38 and 42, the glow reaching 10 px past either.
    let worst = ray_delta(
        &image,
        (150, 150),
        (350, 150),
        &[[0.0, -1.0], [1.0, 0.0]],
        &[0, 29, 31, 33, 35, 37, 43, 45, 47, 49],
    );
    eprintln!("stroke glow twin max luma delta: {worst}");
    assert!(worst <= 12, "{worst}");
}

const DASH_40: &str = "        dash:
          on: 40.0
          off: 40.0
";

#[test]
fn needs_gpu_a_dashed_circle_glows_like_its_solid_twin_off_the_stroke() {
    let body = |dash: &str| {
        format!(
            "        shape:
          type: circle
          radius: 80.0
{STROKE_8}{dash}{}",
            glow_yaml("linear")
        )
    };
    let dash = "        dash:
          on: 20.0
          off: 20.0
";
    let scene = format!(
        "{HEAD}{}{}",
        shape(150.0, 150.0, &body(dash)),
        shape(350.0, 150.0, &body(""))
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    let diagonal = std::f32::consts::FRAC_1_SQRT_2;
    let worst = ray_delta(
        &image,
        (150, 150),
        (350, 150),
        &[[0.0, -1.0], [1.0, 0.0], [diagonal, -diagonal]],
        &[0, 29, 31, 33, 35, 45, 47, 49],
    );
    eprintln!("dashed glow twin max luma delta: {worst}");
    assert!(worst <= 12, "{worst}");
}

#[test]
fn needs_gpu_a_dashed_rings_dashes_draw_over_both_outlines_glow() {
    // Outlines at 40 and 32 px: the inner one's 15 px glow reaches the outer loop.
    let body = |soft: &str| {
        format!(
            "        shape:
          type: ring
          radius: 80.0
          thickness: 16.0
        stroke:
          width: 4.0
          color:
            - 1.0
            - 0.2
            - 0.2
            - 1.0
{DASH_40}{soft}"
        )
    };
    let glow = glow_yaml("linear").replace("width: 20.0", "width: 30.0");
    let scene = format!(
        "{HEAD}{}{}",
        shape(150.0, 150.0, &body("")),
        shape(350.0, 150.0, &body(&glow))
    );
    let Some((image, ..)) = render(&scene) else {
        return;
    };
    for radius in [40.0f32, 32.0] {
        let at = |x: i32, deg: i32| {
            let (sin, cos) = ludion_core::math::sin_cos((deg as f32).to_radians());
            let (dx, dy) = ((radius * cos).floor(), (radius * sin).floor());
            (x + dx as i32, 150 + dy as i32)
        };
        // The stroke's own colour: the brightest the plain twin gets on this outline.
        let opaque = (0..360)
            .map(|deg| at(150, deg))
            .map(|(x, y)| luma(&image, x, y))
            .max()
            .unwrap();
        let mut covered = 0;
        for deg in 0..360 {
            let ((ax, ay), (bx, by)) = (at(150, deg), at(350, deg));
            if luma(&image, ax, ay) != opaque {
                continue;
            }
            covered += 1;
            assert_eq!(luma(&image, bx, by), opaque, "radius {radius} at {deg} deg");
        }
        assert!(covered > 60, "radius {radius}: {covered} opaque samples");
    }
}
