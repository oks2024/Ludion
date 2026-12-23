//! The haze under the atmosphere sky (`sky_view.rs`): the `fog_sky` share is the drawn sky along the
//! view ray, and which frames fill the table it shares with that sky.
//!
//! "Buried" is a density at which geometry is fully extinguished, so a buried pixel is the haze alone.

use super::atmosphere::read_rgba16;
use super::*;
use crate::scene::{EnvironmentData, RenderCamera, RenderViewData, SkyMode, ViewPost};

const PX: u32 = 128;
const BURIED: f32 = 100.0;
/// The distance of the walls from the eye.
const WALL: f32 = 10.0;

const DIM: [[f32; 3]; 3] = [[0.02, 0.03, 0.08], [0.05, 0.05, 0.07], [0.02; 3]];

/// The direction toward a sun `degrees` above the horizon on the `-Z` side.
fn to_sun(degrees: f32) -> Vec3 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    Vec3::new(0.0, sin, -cos)
}

/// The camera at `eye`, turned `heading` degrees from `-Z` toward `+X` and raised `pitch`.
fn camera(eye: Vec3, heading: f32, pitch: f32) -> RenderCamera {
    let (sh, ch) = heading.to_radians().sin_cos();
    let (sp, cp) = pitch.to_radians().sin_cos();
    let forward = Vec3::new(sh * cp, sp, -ch * cp);
    let up = Vec3::new(-sh * sp, cp, ch * sp);
    RenderCamera {
        view: Mat4::look_at_rh(eye, eye + forward, up),
        position: eye,
        ..origin_camera(PX, PX)
    }
}

/// An empty sky under the atmosphere with a white sun at `sun` degrees, and a buried medium that
/// takes all of its colour from the sky.
fn scene(sun: f32, eye: Vec3, heading: f32, pitch: f32) -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    scene.camera = camera(eye, heading, pitch);
    scene.environment = Some(EnvironmentData {
        sky_zenith: DIM[0],
        sky_horizon: DIM[1],
        sky_ground: DIM[2],
        sun_disc_size: 0.0,
        sun_disc_intensity: 0.0,
        ambient: [0.0; 3],
        ibl_intensity: 1.0,
    });
    scene.sky = SkyMode::Atmosphere { sun: Vec3::ONE };
    scene.sun = Some(test_sun(-to_sun(sun), Vec3::ONE, 0.005));
    scene.post = Some(PostData {
        fog_density: BURIED,
        fog_sky: 1.0,
        ..exact_post()
    });
    scene
}

fn slab_at(center: Vec3, size: Vec3) -> MeshInstance {
    cube(center, size, [0.6, 0.6, 0.6, 1.0])
}

/// A closed room around the camera, so that every pixel is geometry.
fn buried(mut scene: RenderScene) -> RenderScene {
    let eye = scene.camera.position;
    let (wide, thin) = (2.0 * WALL + 0.2, 0.1);
    let walls: Vec<MeshInstance> = [Vec3::X, Vec3::Y, Vec3::Z]
        .into_iter()
        .flat_map(|axis| {
            let size = Vec3::splat(wide) - axis * (wide - thin);
            [axis, -axis].map(|side| slab_at(eye + side * WALL, size))
        })
        .collect();
    scene.meshes = walls.into();
    scene
}

/// A buried wall over the left half of a level view.
fn half_buried(mut scene: RenderScene, heading: f32) -> RenderScene {
    let (sin, cos) = heading.to_radians().sin_cos();
    let forward = Vec3::new(sin, 0.0, -cos);
    let right = Vec3::new(cos, 0.0, sin);
    let size = right.abs() * 2.0 * WALL + Vec3::Y * 2.0 * WALL + forward.abs() * 0.1;
    let center = scene.camera.position + forward * WALL - right * WALL;
    scene.meshes = vec![slab_at(center, size)].into();
    scene
}

fn draw(renderer: &Renderer, scene: &RenderScene) -> Vec<u8> {
    renderer
        .render(scene, FrameSize::native(PX, PX))
        .expect("renders")
        .rgba
}

fn pixel(rgba: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * PX + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2]]
}

/// The elevation in degrees of the ray through pixel `(x, y)` of a camera raised `pitch` degrees.
fn elevation(x: u32, y: u32, pitch: f32) -> f32 {
    let half = 30.0_f32.to_radians().tan();
    let across = (2.0 * (x as f32 + 0.5) / PX as f32 - 1.0) * half;
    let up = (1.0 - 2.0 * (y as f32 + 0.5) / PX as f32) * half;
    let (sin, cos) = pitch.to_radians().sin_cos();
    ((up * cos + sin) / (across * across + up * up + 1.0).sqrt())
        .asin()
        .to_degrees()
}

/// The geometric horizon's elevation in degrees from `altitude` metres.
fn horizon(altitude: f32) -> f32 {
    let r = 6360.0 + altitude.max(1.0) * 1e-3;
    (-((r - 6360.0) * (r + 6360.0)).sqrt() / r)
        .asin()
        .to_degrees()
}

#[test]
fn needs_gpu_the_haze_meets_the_drawn_sky_at_the_horizon() {
    let Some(renderer) = skip_or_renderer("haze_meets_the_drawn_sky") else {
        return;
    };
    let mut overall = 0;
    for sun in [60.0, 21.0, 6.0, 1.0, 0.0, -1.0, -8.0] {
        let (mut worst, mut below, mut clipped) = (0, 0, 0);
        let mut at = String::new();
        for altitude in [2.0, 55.0, 1000.0] {
            for heading in [0.0, 180.0, 90.0] {
                let open = scene(sun, Vec3::Y * altitude, heading, 0.0);
                let sky = draw(&renderer, &open);
                let haze = draw(&renderer, &half_buried(open, heading));
                for y in 0..PX {
                    for x in 0..PX / 2 {
                        let under = horizon(altitude) - elevation(x, y, 0.0);
                        let (a, b) = (pixel(&haze, x, y), pixel(&sky, x, y));
                        let gap = channel_gap(a, b);
                        if under <= 0.0 {
                            clipped += u32::from(b.contains(&255));
                            if gap > worst {
                                worst = gap;
                                at = format!(
                                    "{altitude} m, heading {heading}, ({x}, {y}), haze {a:?} sky {b:?}"
                                );
                            }
                        } else if under <= 2.0 {
                            below = below.max(gap);
                        }
                    }
                }
            }
        }
        println!(
            "seam, sun {sun}: {worst} levels at and above the horizon ({at}), {below} on the 2 \
             degrees below it, {clipped} clipped"
        );
        overall = overall.max(worst);
    }
    assert!(overall <= 1, "{overall} levels");
}

#[test]
fn needs_gpu_the_haze_shows_no_planet() {
    let Some(renderer) = skip_or_renderer("haze_shows_no_planet") else {
        return;
    };
    let (sun, altitude) = (21.0, 55.0);
    let eye = Vec3::Y * altitude;
    let (mut low, mut high) = ([255_u8; 3], [0_u8; 3]);
    for heading in 0..12 {
        let sky = draw(&renderer, &scene(sun, eye, heading as f32 * 30.0, 0.0));
        for y in 0..PX {
            for x in 0..PX {
                let over = elevation(x, y, 0.0) - horizon(altitude);
                if (0.0..0.5).contains(&over) {
                    let c = pixel(&sky, x, y);
                    low = std::array::from_fn(|i| low[i].min(c[i]));
                    high = std::array::from_fn(|i| high[i].max(c[i]));
                }
            }
        }
    }
    let outside = |c: [u8; 3]| {
        (0..3)
            .map(|i| {
                low[i]
                    .saturating_sub(c[i])
                    .max(c[i].saturating_sub(high[i]))
            })
            .max()
            .unwrap_or(0)
    };
    let (mut haze_out, mut sky_out) = (0, 0);
    for heading in [0.0, 180.0, 90.0] {
        for pitch in [-30.0, -40.0] {
            let open = scene(sun, eye, heading, pitch);
            let sky = draw(&renderer, &open);
            let haze = draw(&renderer, &buried(open));
            for y in 0..PX {
                for x in 0..PX {
                    let under = horizon(altitude) - elevation(x, y, pitch);
                    if (5.0..=60.0).contains(&under) {
                        haze_out = haze_out.max(outside(pixel(&haze, x, y)));
                        sky_out = sky_out.max(outside(pixel(&sky, x, y)));
                    }
                }
            }
        }
    }
    println!(
        "below the horizon: horizon colours {low:?} to {high:?}, haze {haze_out} levels outside, \
         drawn sky {sky_out}"
    );
    assert!(
        haze_out <= 2,
        "{haze_out} levels outside the horizon's colours"
    );
    assert!(
        sky_out > 2,
        "the drawn sky does not differ there: {sky_out}"
    );
}

#[test]
fn needs_gpu_the_haze_straight_down_has_no_pinwheel() {
    let Some(renderer) = skip_or_renderer("haze_straight_down") else {
        return;
    };
    for sun in [3.0, 21.0] {
        let mut down = scene(sun, Vec3::Y * 20.0, 0.0, -90.0);
        down.meshes = vec![ground(200.0)].into();
        let frame = draw(&renderer, &down);
        let mut worst = 0;
        for y in 0..PX {
            for x in 0..PX {
                let here = pixel(&frame, x, y);
                // A NaN is written as black.
                assert!(here.iter().all(|c| *c > 0), "({x}, {y}): {here:?}");
                if x + 1 < PX {
                    worst = worst.max(channel_gap(here, pixel(&frame, x + 1, y)));
                }
                if y + 1 < PX {
                    worst = worst.max(channel_gap(here, pixel(&frame, x, y + 1)));
                }
            }
        }
        println!("straight down, sun {sun}: neighbours {worst} levels apart");
        assert!(worst <= 2, "sun {sun}: {worst}");
        down.camera.projection = Mat4::orthographic_rh(-8.0, 8.0, -8.0, 8.0, 0.1, 1000.0);
        let ortho = draw(&renderer, &down);
        let first = pixel(&ortho, 0, 0);
        println!("straight down, sun {sun}, orthographic: {first:?}");
        assert!(first.iter().all(|c| *c > 0));
        assert!(ortho.chunks(4).all(|c| c[..3] == first), "sun {sun}: ortho");
    }
}

#[test]
fn needs_gpu_the_haze_at_night_is_the_gradients() {
    let Some(renderer) = skip_or_renderer("haze_at_night") else {
        return;
    };
    let eye = Vec3::Y * 55.0;
    for (sun, bound) in [(-30.0, Some(1)), (-8.0, None)] {
        let mut worst = 0;
        for heading in [0.0, 90.0, 180.0] {
            for pitch in [-90.0, -45.0, 0.0, 45.0, 90.0] {
                let air = buried(scene(sun, eye, heading, pitch));
                let mut gradient = air.clone();
                gradient.sky = SkyMode::Gradient;
                let (a, b) = (draw(&renderer, &air), draw(&renderer, &gradient));
                for y in 0..PX {
                    for x in 0..PX {
                        worst = worst.max(channel_gap(pixel(&a, x, y), pixel(&b, x, y)));
                    }
                }
            }
        }
        println!("night, sun {sun}: {worst} levels from the gradient scene's haze");
        if let Some(bound) = bound {
            assert!(worst <= bound, "sun {sun}: {worst}");
        }
    }
}

/// From +2 to -8 degrees the haze does not jump over a 0.25 degree step.
#[test]
fn needs_gpu_a_setting_sun_moves_the_haze_without_a_jump() {
    let Some(renderer) = skip_or_renderer("haze_no_jump") else {
        return;
    };
    let eye = Vec3::Y * 55.0;
    // Just over the horizon, then 30 degrees below it: (heading, pitch, row, at the horizon).
    let samples = [
        (0.0, 0.0, PX / 2 - 1, true),
        (180.0, 0.0, PX / 2 - 1, true),
        (0.0, -30.0, PX / 2, false),
        (180.0, -30.0, PX / 2, false),
    ];
    let (mut worst_step, mut worst_over, mut worst_ratio) = (0, 0, 0.0_f32);
    for (heading, pitch, row, at_horizon) in samples {
        let shot = |sun: f32, wall: bool| {
            let mut frame = scene(sun, eye, heading, pitch);
            if wall {
                frame = buried(frame);
            }
            pixel(&draw(&renderer, &frame), PX / 2, row)
        };
        for step in 1..=40 {
            let (from, to) = (2.0 - 0.25 * (step - 1) as f32, 2.0 - 0.25 * step as f32);
            let (a, b) = (shot(from, true), shot(to, true));
            let moved = channel_gap(a, b);
            worst_step = worst_step.max(moved);
            if at_horizon {
                let drawn = channel_gap(shot(from, false), shot(to, false));
                let over = moved.saturating_sub(drawn);
                worst_over = worst_over.max(over);
                assert!(
                    over <= 2,
                    "heading {heading}, {from} degrees: haze {moved}, sky {drawn}"
                );
            }
            if moved > 6 {
                let middle = shot((from + to) / 2.0, true);
                let half = channel_gap(a, middle).max(channel_gap(middle, b));
                let ratio = f32::from(half) / f32::from(moved);
                worst_ratio = worst_ratio.max(ratio);
                assert!(
                    ratio <= 0.75,
                    "heading {heading}, pitch {pitch}, {from} degrees: {half} of {moved}"
                );
            }
        }
    }
    println!(
        "setting sun: worst step {worst_step} levels, {worst_over} over the drawn sky's at the \
         horizon, worst half over whole {worst_ratio:.3}"
    );
}

#[test]
fn needs_gpu_the_haze_under_a_low_sun_is_warm() {
    let Some(renderer) = skip_or_renderer("haze_low_sun_is_warm") else {
        return;
    };
    let shot = |sun| {
        let frame = buried(scene(sun, Vec3::Y * 55.0, 0.0, 0.0));
        pixel(&draw(&renderer, &frame), PX / 2, PX / 2 - 1)
    };
    let (low, high) = (shot(3.0), shot(60.0));
    println!("toward the sun: {low:?} at 3 degrees, {high:?} at 60");
    assert!(low[0] > low[2], "{low:?}");
    assert!(high[2] > high[0], "{high:?}");
}

fn table(renderer: &Renderer) -> Option<&crate::sky_view::SkyView> {
    renderer
        .atmosphere
        .get()
        .and_then(|tables| tables.sky_view())
}

fn fills(renderer: &Renderer) -> u64 {
    table(renderer).map_or(0, |t| t.count())
}

#[test]
fn needs_gpu_a_still_sun_fills_the_table_once() {
    let Some(renderer) = skip_or_renderer("still_sun_fills_once") else {
        return;
    };
    let eye = Vec3::Y * 55.0;
    let still = buried(scene(21.0, eye, 0.0, 0.0));
    for _ in 0..3 {
        draw(&renderer, &still);
    }
    assert_eq!(fills(&renderer), 1);
    let mut turned = still.clone();
    let travel = -to_sun(21.0);
    turned.sun = Some(test_sun(
        Vec3::new(travel.z, travel.y, 0.0),
        Vec3::new(1.0, 0.5, 0.2),
        0.005,
    ));
    turned.sky = SkyMode::Atmosphere {
        sun: Vec3::new(0.2, 0.5, 1.0),
    };
    draw(&renderer, &turned);
    assert_eq!(fills(&renderer), 1, "a heading and a colour");
    draw(&renderer, &buried(scene(21.05, eye, 0.0, 0.0)));
    assert_eq!(fills(&renderer), 2, "a height");
    draw(
        &renderer,
        &buried(scene(21.05, eye + Vec3::Y * 10.0, 0.0, 0.0)),
    );
    assert_eq!(fills(&renderer), 3, "an altitude");
}

#[test]
fn needs_gpu_only_a_drawn_sky_or_its_haze_fills_the_table() {
    let Some(renderer) = skip_or_renderer("who_fills_the_table") else {
        return;
    };
    let base = buried(scene(21.0, Vec3::Y * 55.0, 0.0, 0.0));
    let mut gradient = base.clone();
    gradient.sky = SkyMode::Gradient;
    draw(&renderer, &gradient);
    assert!(renderer.atmosphere.get().is_none());
    // A flat background draws no sky, and without a share of the fog nothing else reads the table.
    let mut covered = base.clone();
    covered.background = Some([0.1; 3]);
    let mut unshared = covered.clone();
    unshared.post.as_mut().expect("post").fog_sky = 0.0;
    let mut clear = covered.clone();
    clear.post.as_mut().expect("post").fog_density = 0.0;
    for frame in [unshared, clear] {
        draw(&renderer, &frame);
    }
    assert_eq!(fills(&renderer), 0);
    draw(&renderer, &covered);
    assert_eq!(fills(&renderer), 1, "the haze");
    let mut drawn = buried(scene(30.0, Vec3::Y * 55.0, 0.0, 0.0));
    drawn.post.as_mut().expect("post").fog_density = 0.0;
    draw(&renderer, &drawn);
    assert_eq!(fills(&renderer), 2, "the drawn sky");
}

#[test]
fn needs_gpu_the_table_keeps_no_history() {
    let [Some(travelled), Some(fresh)] = [(); 2].map(|()| skip_or_renderer("haze_no_history"))
    else {
        return;
    };
    for (sun, altitude) in [(60.0, 1000.0), (3.0, 2.0), (-8.0, 300.0)] {
        draw(
            &travelled,
            &buried(scene(sun, Vec3::Y * altitude, 0.0, 0.0)),
        );
    }
    let last = buried(scene(6.0, Vec3::Y * 55.0, 0.0, 0.0));
    assert!(draw(&travelled, &last) == draw(&fresh, &last));
    let [a, b] =
        [&travelled, &fresh].map(|r| read_rgba16(r.gpu(), table(r).expect("a table").texture()));
    assert!(a.iter().all(|v| v.is_finite()));
    assert!(a == b);
}

/// A secondary view from `camera`.
fn feed(camera: RenderCamera, sun: bool) -> RenderViewData {
    RenderViewData {
        name: "feed".into(),
        size: (PX, PX),
        camera,
        layers: u32::MAX,
        lights: u32::MAX,
        sun,
        background: None,
        unlit: false,
        fog: true,
        post: ViewPost::Scene,
        screen_effects: Vec::new(),
    }
}

#[test]
fn needs_gpu_a_view_leaves_the_frames_haze() {
    let Some(renderer) = skip_or_renderer("view_leaves_the_haze") else {
        return;
    };
    let plain = buried(scene(21.0, Vec3::Y * 2.0, 0.0, 0.0));
    let want = draw(&renderer, &plain);
    let mut watched = plain.clone();
    watched.views = vec![
        feed(camera(Vec3::Y * 1000.0, 90.0, 0.0), true),
        feed(plain.camera, false),
    ];
    for view in 0..2 {
        renderer.render_view(&watched, view).expect("view");
        assert!(want == draw(&renderer, &watched), "after view {view}");
    }
    let sunless = renderer.render_view(&watched, 1).expect("view").rgba;
    let mut gradient = watched.clone();
    gradient.sky = SkyMode::Gradient;
    assert!(sunless == renderer.render_view(&gradient, 1).expect("view").rgba);
}

#[test]
fn needs_gpu_the_haze_holds_still_when_the_origin_rises() {
    let Some(renderer) = skip_or_renderer("haze_origin") else {
        return;
    };
    let shot = |origin: f32| {
        let mut frame = buried(scene(6.0, Vec3::Y * (3000.0 - origin), 0.0, -2.0));
        frame.origin = Vec3::Y * origin;
        // A farther near plane than the default: at origin zero the eye is 3 km from the origin,
        // where `f32` loses the view ray itself at a near one.
        frame.camera.projection = Mat4::perspective_rh(60.0_f32.to_radians(), 1.0, 1.0, 1000.0);
        draw(&renderer, &frame)
    };
    let (zero, moved) = (shot(0.0), shot(3072.0));
    let worst = zero
        .iter()
        .zip(&moved)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    println!("3 km, origin 0 against 3072 m: {worst} levels");
    assert!(worst <= 1, "{worst}");
}

#[test]
fn needs_gpu_half_a_sky_share_is_halfway_in_linear_light() {
    let Some(renderer) = skip_or_renderer("haze_half_share") else {
        return;
    };
    let base = buried(scene(21.0, Vec3::Y * 55.0, 90.0, 0.0));
    let shot = |fog_sky: f32| {
        let mut frame = base.clone();
        let post = frame.post.as_mut().expect("post");
        (post.fog_sky, post.fog_color) = (fog_sky, [0.6, 0.05, 0.05]);
        pixel(&draw(&renderer, &frame), PX / 2, PX / 2 - 8)
    };
    let (flat, half, sky) = (shot(0.0), shot(0.5), shot(1.0));
    println!("fog_sky 0, 0.5, 1: {flat:?}, {half:?}, {sky:?}");
    for c in 0..3 {
        let mean = (linear_from_srgb8(flat[c]) + linear_from_srgb8(sky[c])) / 2.0;
        let want = srgb8_from_linear(mean as f32);
        assert!(
            (f32::from(half[c]) - want).abs() <= 1.0,
            "channel {c}: {} against {want}",
            half[c]
        );
    }
}

#[test]
fn needs_gpu_a_sprite_takes_the_walls_haze() {
    let Some(renderer) = skip_or_renderer("haze_sprite") else {
        return;
    };
    let eye = Vec3::Y * 55.0;
    let open = scene(6.0, eye, 0.0, 0.0);
    let center = eye + Vec3::NEG_Z * WALL;
    let mut sprite = open.clone();
    sprite.sprites = vec![sized_sprite(center, 6.0, OPAQUE_SLAB, false)];
    let mut wall = open.clone();
    wall.meshes = vec![slab_at(center, Vec3::new(6.0, 6.0, 0.001))].into();
    let (a, b) = (draw(&renderer, &sprite), draw(&renderer, &wall));
    let sky = draw(&renderer, &open);
    let mut worst = 0;
    for y in PX / 2 - 16..PX / 2 + 16 {
        for x in PX / 2 - 16..PX / 2 + 16 {
            worst = worst.max(channel_gap(pixel(&a, x, y), pixel(&b, x, y)));
        }
    }
    println!("sprite against wall: {worst} levels");
    assert!(worst <= 1, "{worst}");
    // Below the horizon the drawn sky is not the haze, so the surfaces are not merely missing.
    let (x, y) = (PX / 2, PX / 2 + 14);
    assert!(pixel(&a, x, y) != pixel(&sky, x, y));
}
