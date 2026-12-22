//! A `pan` rig's cursor features against an independent oracle: `math::world_to_pixel` and
//! `math::camera_ray`, built from the camera `Transform` the rig writes. A drag keeps the grabbed
//! ground point under the cursor, and a zoom keeps the point under the cursor fixed.

use ludion::prelude::*;

const ERROR_PX: f32 = 0.05;

struct Case {
    pitch_deg: f32,
    yaw_deg: f32,
    distance: f32,
    /// The `Camera` view height when orthographic.
    ortho: Option<f32>,
    /// The rig's own field of view, when it sets one.
    rig_fov: Option<f32>,
    bounds: Option<f32>,
}

impl Case {
    fn perspective(pitch_deg: f32, yaw_deg: f32, distance: f32) -> Self {
        Self {
            pitch_deg,
            yaw_deg,
            distance,
            ortho: None,
            rig_fov: None,
            bounds: None,
        }
    }

    fn scene(&self) -> String {
        let projection = match self.ortho {
            Some(height) => format!("type: orthographic\n          height: {height:?}"),
            None => "type: perspective\n          fov_y_deg: 60.0".to_string(),
        };
        let fov = self.rig_fov.map_or(String::new(), |fov| {
            format!("          fov_y_deg: {fov:?}\n")
        });
        let bounds = self.bounds.map_or(String::new(), |b| {
            format!(
                "              bounds:\n                min:\n                  - {:?}\n                  - {:?}\n                max:\n                  - {b:?}\n                  - {b:?}\n",
                -b, -b
            )
        });
        format!(
            "format: 1\nseed: 1\nentities:\n  - name: cam\n    components:\n      Transform: {{}}\n      Camera:\n        projection:\n          {projection}\n      CameraRig:\n        rig:\n{fov}          mode:\n            pan:\n              pitch_deg: {:?}\n              yaw_deg: {:?}\n              distance: {:?}\n              ground_y: 0.5\n{bounds}",
            self.pitch_deg, self.yaw_deg, self.distance
        )
    }
}

fn engine(case: &Case, system: fn(&mut World, &SystemCtx)) -> Engine {
    let mut engine = Engine::builder()
        .system("cursor", system)
        .build()
        .expect("the game builds");
    engine
        .load_inline_scene(&case.scene())
        .expect("the scene loads");
    engine
}

fn cam(world: &World) -> EntityId {
    world
        .entities()
        .find(|&id| world.has::<CameraRig>(id))
        .expect("the scene has a camera")
}

fn with_rig(world: &mut World, write: impl FnOnce(&mut CameraRig)) {
    let id = cam(world);
    write(world.get_mut::<CameraRig>(id).unwrap().unwrap());
}

fn rig_of(engine: &Engine) -> CameraRig {
    let world = engine.world();
    world.get::<CameraRig>(cam(world)).unwrap().unwrap().clone()
}

/// Where `point` lands on screen through the camera the rig last wrote.
fn pixel_of(engine: &Engine, point: [f32; 3]) -> [f32; 2] {
    let world = engine.world();
    let id = cam(world);
    let (camera, transform) = (
        world.get::<Camera>(id).unwrap().unwrap(),
        world.get::<Transform>(id).unwrap().unwrap(),
    );
    let size = world.resource::<RenderExtent>().unwrap().size();
    math::world_to_pixel(
        transform.translation,
        transform.rotation,
        lens(camera),
        camera.near,
        camera.far,
        point,
        size,
    )
    .expect("the point is in front of the camera")
}

fn lens(camera: &Camera) -> math::Projection {
    match camera.projection {
        Projection::Perspective { fov_y_deg } => math::Projection::Perspective { fov_y_deg },
        Projection::Orthographic { height, .. } => math::Projection::Orthographic { height },
    }
}

/// The ground point under `pixel` through the camera as it stands.
fn ground_under(engine: &Engine, pixel: [f32; 2], ground_y: f32) -> [f32; 3] {
    let world = engine.world();
    let id = cam(world);
    let (camera, transform) = (
        world.get::<Camera>(id).unwrap().unwrap(),
        world.get::<Transform>(id).unwrap().unwrap(),
    );
    let size = world.resource::<RenderExtent>().unwrap().size();
    let ray = math::camera_ray(
        transform.translation,
        transform.rotation,
        lens(camera),
        camera.near,
        camera.far,
        pixel,
        size,
    )
    .expect("a valid camera");
    math::ray_plane(&ray, Plane::Xz, ground_y).expect("the pixel sees the ground")
}

fn off_by(a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
    math::sqrt(dx * dx + dy * dy)
}

/// Press at frame 1, then a curve through the lower half of the view until frame 31.
fn curve(frame: u64) -> Option<[f32; 2]> {
    let t = (frame as f32 - 1.0) * 0.1;
    (1..=31).contains(&frame).then(|| {
        [
            640.0 + 300.0 * math::cos(t) - 100.0,
            520.0 + 140.0 * math::sin(t),
        ]
    })
}

fn drag_curve(world: &mut World, ctx: &SystemCtx) {
    if let Some(pixel) = curve(ctx.frame.as_u64()) {
        with_rig(world, |rig| drag_pan(rig, pixel));
    }
}

fn check_drag(case: &Case) {
    let mut engine = engine(case, drag_curve);
    engine.advance_live();
    for frame in 1..=31u64 {
        engine.advance_live();
        let rig = rig_of(&engine);
        let [x, z] = rig.state.pan_grab.expect("a held grab");
        let cursor = curve(frame).unwrap();
        let at = pixel_of(&engine, [x, 0.5, z]);
        let error = off_by(at, cursor);
        assert!(
            error < ERROR_PX,
            "pitch {} yaw {} distance {} ortho {:?}: frame {frame} {error} px ({at:?} vs {cursor:?})",
            case.pitch_deg,
            case.yaw_deg,
            case.distance,
            case.ortho
        );
    }
}

#[test]
fn a_drag_keeps_the_grabbed_point_under_the_cursor_in_perspective() {
    for pitch in [30.0, 55.0, 80.0] {
        for yaw in [0.0, 137.0] {
            for distance in [8.0, 40.0] {
                check_drag(&Case::perspective(pitch, yaw, distance));
            }
        }
    }
    check_drag(&Case {
        rig_fov: Some(35.0),
        ..Case::perspective(55.0, 20.0, 20.0)
    });
}

#[test]
fn a_drag_keeps_the_grabbed_point_under_the_cursor_in_orthographic() {
    for (pitch, yaw) in [(55.0, 0.0), (70.0, 137.0)] {
        check_drag(&Case {
            ortho: Some(24.0),
            ..Case::perspective(pitch, yaw, 30.0)
        });
    }
}

const ZOOM_CURSOR: [f32; 2] = [1000.0, 500.0];

fn zoom_at_cursor(world: &mut World, ctx: &SystemCtx) {
    let notches = match ctx.frame.as_u64() {
        10 => 3.0,
        20 => -4.0,
        _ => return,
    };
    with_rig(world, |rig| {
        set_pan_cursor(rig, ZOOM_CURSOR);
        add_zoom(rig, notches);
    });
}

#[test]
fn a_zoom_keeps_the_point_under_the_cursor_fixed_in_and_out() {
    for case in [
        Case::perspective(55.0, 0.0, 20.0),
        Case::perspective(35.0, 137.0, 30.0),
        Case {
            rig_fov: Some(40.0),
            ..Case::perspective(70.0, 60.0, 15.0)
        },
    ] {
        let mut engine = engine(&case, zoom_at_cursor);
        for _ in 0..10 {
            engine.advance_live();
        }
        for zoom_frame in [10, 20] {
            while rig_of(&engine).state.pan_distance.is_none() {
                engine.advance_live();
            }
            let before = ground_under(&engine, ZOOM_CURSOR, 0.5);
            let distance = rig_of(&engine).state.pan_distance.unwrap();
            engine.advance_live();
            assert_ne!(rig_of(&engine).state.pan_distance, Some(distance));
            let at = pixel_of(&engine, before);
            let error = off_by(at, ZOOM_CURSOR);
            assert!(
                error < ERROR_PX,
                "zoom at {zoom_frame}: {error} px ({at:?})"
            );
            for _ in 0..9 {
                engine.advance_live();
            }
        }
    }
}

/// Press at frame 1, run left past the bounds by frame 10, come back by frame 20.
fn out_and_back(frame: u64) -> Option<[f32; 2]> {
    let x = match frame {
        1 => 640.0,
        2..=10 => 640.0 - 60.0 * (frame - 1) as f32,
        11..=20 => 100.0 + 54.0 * (frame - 10) as f32,
        _ => return None,
    };
    Some([x, 500.0])
}

fn drag_out_and_back(world: &mut World, ctx: &SystemCtx) {
    if let Some(pixel) = out_and_back(ctx.frame.as_u64()) {
        with_rig(world, |rig| drag_pan(rig, pixel));
    }
}

#[test]
fn a_clamped_drag_holds_the_edge_and_the_point_returns_under_the_cursor() {
    let case = Case {
        bounds: Some(3.0),
        ..Case::perspective(55.0, 0.0, 20.0)
    };
    let mut engine = engine(&case, drag_out_and_back);
    engine.advance_live();
    engine.advance_live();
    let grab = rig_of(&engine).state.pan_grab.expect("a press");
    for frame in 2..=10 {
        engine.advance_live();
        let rig = rig_of(&engine);
        assert_eq!(rig.state.pan_grab, Some(grab), "frame {frame}");
        if frame >= 4 {
            assert_eq!(rig.state.pan_focus.unwrap()[0], 3.0, "frame {frame}");
        }
    }
    for _ in 11..=20 {
        engine.advance_live();
    }
    let rig = rig_of(&engine);
    assert!(rig.state.pan_focus.unwrap()[0] < 3.0);
    let at = pixel_of(&engine, [grab[0], 0.5, grab[1]]);
    let error = off_by(at, out_and_back(20).unwrap());
    assert!(error < ERROR_PX, "{error} px ({at:?})");
}

fn idle(_: &mut World, _: &SystemCtx) {}

/// The rect's own pixels at the render extent.
fn rect_px(engine: &Engine, rect: ViewRect) -> ([f32; 2], [f32; 2]) {
    let size = engine.world().resource::<RenderExtent>().unwrap().size();
    let (w, h) = (size.0 as f32, size.1 as f32);
    (
        [rect.min[0] * w, rect.min[1] * h],
        [rect.max[0] * w, rect.max[1] * h],
    )
}

/// Glides the point under `start_px` into `rect` and returns where it ends, in pixels, with whether
/// it started outside the rect.
fn glide_from(
    case: &Case,
    start_px: [f32; 2],
    rect: ViewRect,
) -> ([f32; 2], bool, ([f32; 2], [f32; 2])) {
    let mut engine = engine(case, idle);
    engine.advance_live();
    let point = ground_under(&engine, start_px, 0.5);
    let (lo, hi) = rect_px(&engine, rect);
    let outside = (0..2).any(|i| start_px[i] < lo[i] || start_px[i] > hi[i]);
    with_rig(engine.world_mut(), |rig| {
        glide_pan(rig, [point[0], point[2]], rect);
    });
    engine.advance_live();
    assert!(rig_of(&engine).state.pan_glide.is_some() == outside);
    let mut ticks = 0;
    while rig_of(&engine).state.pan_glide.is_some() {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 400, "the glide never arrived");
    }
    engine.advance_live();
    (
        pixel_of(&engine, [point[0], 0.5, point[2]]),
        outside,
        (lo, hi),
    )
}

fn check_glide(case: &Case, start_px: [f32; 2], rect: ViewRect) {
    let (at, outside, (lo, hi)) = glide_from(case, start_px, rect);
    let label = format!(
        "pitch {} yaw {} ortho {:?} from {start_px:?}: ended at {at:?} in {lo:?}..{hi:?}",
        case.pitch_deg, case.yaw_deg, case.ortho
    );
    assert!(outside, "{label}: the case must start outside");
    for i in 0..2 {
        assert!(
            at[i] >= lo[i] - ERROR_PX && at[i] <= hi[i] + ERROR_PX,
            "{label}"
        );
    }
    let edge = (0..2)
        .flat_map(|i| [(at[i] - lo[i]).abs(), (at[i] - hi[i]).abs()])
        .fold(f32::INFINITY, f32::min);
    assert!(edge < ERROR_PX, "{label}: {edge} px from the nearest edge");
}

const SHOWN: ViewRect = ViewRect {
    min: [0.25, 0.3],
    max: [0.75, 0.8],
};

/// One start on each side of the rect, and a corner.
const STARTS: [[f32; 2]; 5] = [
    [100.0, 400.0],
    [1200.0, 400.0],
    [640.0, 130.0],
    [640.0, 700.0],
    [1100.0, 650.0],
];

#[test]
fn a_glide_ends_with_the_point_on_the_rect_edge_in_perspective() {
    for (pitch, yaw) in [(55.0, 0.0), (55.0, 137.0), (30.0, 0.0)] {
        for start in STARTS {
            check_glide(&Case::perspective(pitch, yaw, 20.0), start, SHOWN);
        }
    }
}

#[test]
fn a_glide_ends_with_the_point_on_the_rect_edge_in_orthographic() {
    for start in STARTS {
        check_glide(
            &Case {
                ortho: Some(24.0),
                ..Case::perspective(55.0, 137.0, 30.0)
            },
            start,
            SHOWN,
        );
    }
}

#[test]
fn a_single_point_rect_lands_the_point_on_it() {
    let dot = ViewRect {
        min: [0.4, 0.45],
        max: [0.4, 0.45],
    };
    for case in [
        Case::perspective(55.0, 20.0, 20.0),
        Case {
            ortho: Some(24.0),
            ..Case::perspective(55.0, 20.0, 30.0)
        },
    ] {
        let (at, _, (lo, _)) = glide_from(&case, [1000.0, 600.0], dot);
        assert!(off_by(at, lo) < ERROR_PX, "{at:?} vs {lo:?}");
    }
}

// ── the height zoom: `pan_xy`, and `pan` with `view_height` ──────────────────────────────────────

#[derive(Clone, Copy, Debug)]
enum Flat {
    /// `pan_xy` over the plane `z = 0.5`.
    Facing,
    /// `pan` with `view_height` over the ground `y = 0.5`.
    Ground,
}

impl Flat {
    fn mode(self) -> &'static str {
        match self {
            Self::Facing => "            pan_xy:\n              plane_z: 0.5\n",
            Self::Ground => {
                "            pan:\n              pitch_deg: 65.0\n              yaw_deg: 40.0\n              distance: 25.0\n              ground_y: 0.5\n              view_height:\n                start: 12.0\n                min: 4.0\n                max: 40.0\n"
            }
        }
    }

    fn world(self, [a, b]: [f32; 2]) -> [f32; 3] {
        match self {
            Self::Facing => [a, b, 0.5],
            Self::Ground => [a, 0.5, b],
        }
    }

    fn under(self, engine: &Engine, pixel: [f32; 2]) -> [f32; 3] {
        let world = engine.world();
        let id = cam(world);
        let (camera, transform) = (
            world.get::<Camera>(id).unwrap().unwrap(),
            world.get::<Transform>(id).unwrap().unwrap(),
        );
        let size = world.resource::<RenderExtent>().unwrap().size();
        let ray = math::camera_ray(
            transform.translation,
            transform.rotation,
            lens(camera),
            camera.near,
            camera.far,
            pixel,
            size,
        )
        .expect("a valid camera");
        let plane = match self {
            Self::Facing => Plane::Xy,
            Self::Ground => Plane::Xz,
        };
        math::ray_plane(&ray, plane, 0.5).expect("the pixel sees the plane")
    }
}

const EXTENTS: [(u32, u32); 2] = [(1280, 720), (720, 1280)];

fn flat_engine(flat: Flat, extent: (u32, u32), system: fn(&mut World, &SystemCtx)) -> Engine {
    let mut engine = Engine::builder()
        .system("cursor", system)
        .build()
        .expect("the game builds");
    engine.set_render_size(extent.0, extent.1);
    engine
        .load_inline_scene(&format!(
            "format: 1\nseed: 1\nentities:\n  - name: cam\n    components:\n      Transform: {{}}\n      Camera:\n        projection:\n          type: orthographic\n          height: 24.0\n      CameraRig:\n        rig:\n          mode:\n{}",
            flat.mode()
        ))
        .expect("the scene loads");
    engine
}

fn height_of(engine: &Engine) -> f32 {
    let world = engine.world();
    match world.get::<Camera>(cam(world)).unwrap().unwrap().projection {
        Projection::Orthographic { height, .. } => height,
        Projection::Perspective { .. } => panic!("an orthographic camera"),
    }
}

/// Inside both extents.
fn flat_curve(frame: u64) -> Option<[f32; 2]> {
    let t = (frame as f32 - 1.0) * 0.1;
    (1..=31)
        .contains(&frame)
        .then(|| [360.0 + 200.0 * math::cos(t), 520.0 + 140.0 * math::sin(t)])
}

fn drag_flat_curve(world: &mut World, ctx: &SystemCtx) {
    if let Some(pixel) = flat_curve(ctx.frame.as_u64()) {
        with_rig(world, |rig| drag_pan(rig, pixel));
    }
}

#[test]
fn a_drag_keeps_the_grabbed_point_under_the_cursor_when_the_rig_owns_the_height() {
    for flat in [Flat::Facing, Flat::Ground] {
        for extent in EXTENTS {
            let mut engine = flat_engine(flat, extent, drag_flat_curve);
            engine.advance_live();
            for frame in 1..=31u64 {
                engine.advance_live();
                let grab = rig_of(&engine).state.pan_grab.expect("a held grab");
                let cursor = flat_curve(frame).unwrap();
                let at = pixel_of(&engine, flat.world(grab));
                let error = off_by(at, cursor);
                assert!(
                    error < ERROR_PX,
                    "{flat:?} {extent:?}: frame {frame} {error} px ({at:?} vs {cursor:?})"
                );
            }
            assert_eq!(height_of(&engine), 12.0, "the rig writes the height");
        }
    }
}

const FLAT_CURSOR: [f32; 2] = [600.0, 500.0];

fn zoom_at_flat_cursor(world: &mut World, ctx: &SystemCtx) {
    let notches = match ctx.frame.as_u64() {
        10 => 3.0,
        20 => -4.0,
        _ => return,
    };
    with_rig(world, |rig| {
        set_pan_cursor(rig, FLAT_CURSOR);
        add_zoom(rig, notches);
    });
}

#[test]
fn a_height_zoom_keeps_the_point_under_the_cursor_fixed_in_and_out() {
    for flat in [Flat::Facing, Flat::Ground] {
        for extent in EXTENTS {
            let mut engine = flat_engine(flat, extent, zoom_at_flat_cursor);
            for _ in 0..10 {
                engine.advance_live();
            }
            for zoom_frame in [10, 20] {
                let before = flat.under(&engine, FLAT_CURSOR);
                let height = height_of(&engine);
                engine.advance_live();
                assert_ne!(height_of(&engine), height, "zoom at {zoom_frame}");
                let at = pixel_of(&engine, before);
                let error = off_by(at, FLAT_CURSOR);
                assert!(
                    error < ERROR_PX,
                    "{flat:?} {extent:?} zoom at {zoom_frame}: {error} px ({at:?})"
                );
                for _ in 0..9 {
                    engine.advance_live();
                }
            }
        }
    }
}

#[test]
fn a_glide_on_an_xy_plane_ends_with_the_point_on_the_rect_edge() {
    for extent in EXTENTS {
        for start in [[40.0, 300.0], [700.0, 300.0], [300.0, 30.0], [690.0, 700.0]] {
            let mut engine = flat_engine(Flat::Facing, extent, idle);
            engine.advance_live();
            let point = Flat::Facing.under(&engine, start);
            let (lo, hi) = rect_px(&engine, SHOWN);
            let outside = (0..2).any(|i| start[i] < lo[i] || start[i] > hi[i]);
            with_rig(engine.world_mut(), |rig| {
                glide_pan(rig, [point[0], point[1]], SHOWN);
            });
            engine.advance_live();
            assert_eq!(rig_of(&engine).state.pan_glide.is_some(), outside);
            let mut ticks = 0;
            while rig_of(&engine).state.pan_glide.is_some() {
                engine.advance_live();
                ticks += 1;
                assert!(ticks < 400, "the glide never arrived");
            }
            engine.advance_live();
            let at = pixel_of(&engine, point);
            let label = format!("{extent:?} from {start:?}: ended at {at:?} in {lo:?}..{hi:?}");
            for i in 0..2 {
                assert!(
                    at[i] >= lo[i] - ERROR_PX && at[i] <= hi[i] + ERROR_PX,
                    "{label}"
                );
            }
            if outside {
                let edge = (0..2)
                    .flat_map(|i| [(at[i] - lo[i]).abs(), (at[i] - hi[i]).abs()])
                    .fold(f32::INFINITY, f32::min);
                assert!(edge < ERROR_PX, "{label}: {edge} px from the nearest edge");
            }
        }
    }
}

// ── limits on the visible area ───────────────────────────────────────────────────────────────────

const MARGIN: [f32; 4] = [0.2, 0.05, 0.1, 0.15];
const LIMIT: f32 = 60.0;

#[derive(Clone, Copy, Debug)]
enum Limited {
    /// `pan_xy` over the plane `z = 0.5`.
    Facing,
    /// A perspective `pan` with distance zoom, at this yaw.
    Perspective(f32),
    /// `pan` with `view_height`, orthographic.
    Height,
}

impl Limited {
    /// A near plane of 1: unprojecting through the default 0.1 loses millimetres at these ranges.
    fn scene(self) -> String {
        let [left, top, right, bottom] = MARGIN;
        let limits = format!(
            "              limits:\n                min:\n                  - -{LIMIT:?}\n                  - -{LIMIT:?}\n                max:\n                  - {LIMIT:?}\n                  - {LIMIT:?}\n                margin:\n                  left: {left:?}\n                  top: {top:?}\n                  right: {right:?}\n                  bottom: {bottom:?}\n"
        );
        let ortho = "type: orthographic\n          height: 24.0";
        let (projection, mode) = match self {
            Self::Facing => (
                ortho,
                "            pan_xy:\n              plane_z: 0.5\n              pan_speed: 4.0\n".to_string(),
            ),
            Self::Perspective(yaw) => (
                "type: perspective\n          fov_y_deg: 60.0",
                format!("            pan:\n              pitch_deg: 65.0\n              yaw_deg: {yaw:?}\n              distance_max: 30.0\n              ground_y: 0.5\n              pan_speed: 4.0\n"),
            ),
            Self::Height => (
                ortho,
                "            pan:\n              pitch_deg: 65.0\n              yaw_deg: 40.0\n              distance: 25.0\n              ground_y: 0.5\n              pan_speed: 4.0\n              view_height:\n                start: 12.0\n                min: 4.0\n                max: 40.0\n".to_string(),
            ),
        };
        format!(
            "format: 1\nseed: 1\nentities:\n  - name: cam\n    components:\n      Transform: {{}}\n      Camera:\n        projection:\n          {projection}\n        near: 1.0\n        far: 100.0\n      CameraRig:\n        rig:\n          mode:\n{mode}{limits}"
        )
    }

    /// The plane coordinates under `pixel` through the camera as it stands.
    fn under(self, engine: &Engine, pixel: [f32; 2]) -> [f32; 2] {
        match self {
            Self::Facing => {
                let [x, y, _] = Flat::Facing.under(engine, pixel);
                [x, y]
            }
            Self::Perspective(_) | Self::Height => {
                let [x, _, z] = ground_under(engine, pixel, 0.5);
                [x, z]
            }
        }
    }
}

/// Four pushes, one against each side, with zooms toward a corner; then two cuts far outside.
fn batter(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    let stick = match frame / 80 {
        0 => [1.0, 0.0],
        1 => [0.0, 1.0],
        2 => [-1.0, 0.0],
        3 => [0.0, -1.0],
        _ => [1.0, 1.0],
    };
    with_rig(world, |rig| {
        add_pan(rig, stick[0], stick[1]);
        if frame % 16 == 8 {
            set_pan_cursor(rig, [700.0, 700.0]);
            add_zoom(rig, if frame % 80 < 40 { -3.0 } else { 3.0 });
        }
        match frame {
            420 => place_pan(rig, [-900.0, 900.0], None),
            430 => place_pan(rig, [900.0, -900.0], None),
            _ => {}
        }
    });
}

#[test]
fn the_view_less_its_margins_never_leaves_the_limits() {
    let [left, top, right, bottom] = MARGIN;
    for case in [
        Limited::Facing,
        Limited::Perspective(0.0),
        Limited::Perspective(137.0),
        Limited::Height,
    ] {
        for extent in EXTENTS {
            let mut engine = Engine::builder()
                .system("cursor", batter)
                .build()
                .expect("the game builds");
            engine.set_render_size(extent.0, extent.1);
            engine
                .load_inline_scene(&case.scene())
                .expect("the scene loads");
            let (w, h) = (extent.0 as f32, extent.1 as f32);
            // The closest the clear part came to each side of the limits.
            let mut gap = [f32::INFINITY; 4];
            for frame in 0..440 {
                engine.advance_live();
                for x in [left * w, (1.0 - right) * w] {
                    for y in [top * h, (1.0 - bottom) * h] {
                        let at = case.under(&engine, [x, y]);
                        for i in 0..2 {
                            gap[i] = gap[i].min(at[i] + LIMIT);
                            gap[2 + i] = gap[2 + i].min(LIMIT - at[i]);
                        }
                        assert!(
                            at.iter().all(|v| v.abs() <= LIMIT + 1e-3),
                            "{case:?} {extent:?} frame {frame}: {at:?}"
                        );
                    }
                }
            }
            assert!(
                gap.iter().all(|&g| g < 1e-2),
                "{case:?} {extent:?}: not every side was reached, {gap:?}"
            );
        }
    }
}

// ── show a rectangle ─────────────────────────────────────────────────────────────────────────────

const SHOW_EXTENTS: [(u32, u32); 3] = [(1280, 720), (720, 1280), (900, 900)];

/// The pixels of the four corners of the world rectangle `min..max`.
fn corner_pixels(flat: Flat, engine: &Engine, [min, max]: [[f32; 2]; 2]) -> [[f32; 2]; 4] {
    [
        [min[0], min[1]],
        [max[0], min[1]],
        [max[0], max[1]],
        [min[0], max[1]],
    ]
    .map(|corner| pixel_of(engine, flat.world(corner)))
}

fn finish_glide(engine: &mut Engine) {
    let mut ticks = 0;
    while rig_of(engine).state.pan_glide.is_some() {
        engine.advance_live();
        ticks += 1;
        assert!(ticks < 400, "the glide never arrived");
    }
}

/// The least and greatest of each coordinate.
fn extent_of(points: &[[f32; 2]; 4]) -> ([f32; 2], [f32; 2]) {
    let least = [0, 1].map(|i| points.iter().fold(f32::MAX, |m, p| m.min(p[i])));
    let most = [0, 1].map(|i| points.iter().fold(f32::MIN, |m, p| m.max(p[i])));
    (least, most)
}

fn check_show(flat: Flat, extent: (u32, u32), shown: [[f32; 2]; 2], rect: ViewRect, cut: bool) {
    let mut engine = flat_engine(flat, extent, idle);
    engine.advance_live();
    let travel = if cut {
        PanTravel::Cut
    } else {
        PanTravel::Glide
    };
    with_rig(engine.world_mut(), |rig| {
        show_pan(rig, shown[0], shown[1], rect, travel);
    });
    engine.advance_live();
    assert_eq!(rig_of(&engine).state.pan_glide.is_none(), cut);
    finish_glide(&mut engine);
    let at = corner_pixels(flat, &engine, shown);
    let (lo, hi) = rect_px(&engine, rect);
    let label =
        format!("{flat:?} {extent:?} {shown:?} {rect:?} {travel:?}: {at:?} in {lo:?}..{hi:?}");
    let (least, most) = extent_of(&at);
    for i in 0..2 {
        assert!(
            least[i] >= lo[i] - ERROR_PX && most[i] <= hi[i] + ERROR_PX,
            "{label}"
        );
        assert!(
            (least[i] + most[i] - lo[i] - hi[i]).abs() < 2.0 * ERROR_PX,
            "off centre: {label}"
        );
    }
    assert!(
        (0..2).any(|i| (least[i] - lo[i]).abs() < ERROR_PX && (most[i] - hi[i]).abs() < ERROR_PX),
        "too far out: {label}"
    );
}

#[test]
fn a_shown_rectangle_fills_the_rect_and_is_centred_in_it() {
    let wide = [[6.0, -5.0], [16.0, -1.0]];
    let tall = [[-9.0, 3.0], [-5.0, 13.0]];
    let full = ViewRect {
        min: [0.0; 2],
        max: [1.0; 2],
    };
    let off_centre = ViewRect {
        min: [0.25, 0.1],
        max: [0.9, 0.8],
    };
    for flat in [Flat::Facing, Flat::Ground] {
        for extent in SHOW_EXTENTS {
            for shown in [wide, tall] {
                for rect in [full, off_centre] {
                    for cut in [true, false] {
                        check_show(flat, extent, shown, rect, cut);
                    }
                }
            }
        }
    }
}

/// The part of the view [`MARGIN`] leaves clear.
fn clear_rect() -> ViewRect {
    let [left, top, right, bottom] = MARGIN;
    ViewRect {
        min: [left, top],
        max: [1.0 - right, 1.0 - bottom],
    }
}

/// Every 90 frames: the widest view, then a close one past a corner of the limits.
fn show_corners(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    if frame % 45 != 1 {
        return;
    }
    let toward = [[1.0, 1.0], [-1.0, 1.0], [-1.0, -1.0], [1.0, -1.0]][(frame / 90 % 4) as usize];
    let (min, max) = if frame % 90 == 1 {
        ([-LIMIT; 2], [LIMIT; 2])
    } else {
        let centre = toward.map(|side: f32| side * (LIMIT + 6.0));
        (centre.map(|c| c - 3.0), centre.map(|c| c + 3.0))
    };
    with_rig(world, |rig| {
        show_pan(rig, min, max, clear_rect(), PanTravel::Glide);
    });
}

#[test]
fn a_show_toward_each_corner_never_leaves_the_limits() {
    for case in [Limited::Facing, Limited::Height] {
        for extent in EXTENTS {
            let mut engine = Engine::builder()
                .system("cursor", show_corners)
                .build()
                .expect("the game builds");
            engine.set_render_size(extent.0, extent.1);
            engine
                .load_inline_scene(&case.scene())
                .expect("the scene loads");
            let (mut widest, mut closest) = (0.0_f32, f32::INFINITY);
            for frame in 0..360 {
                engine.advance_live();
                widest = widest.max(height_of(&engine));
                closest = closest.min(height_of(&engine));
                let (lo, hi) = rect_px(&engine, clear_rect());
                let at = [
                    [lo[0], lo[1]],
                    [hi[0], lo[1]],
                    [hi[0], hi[1]],
                    [lo[0], hi[1]],
                ]
                .map(|pixel| case.under(&engine, pixel));
                let (least, most) = extent_of(&at);
                for i in 0..2 {
                    let held = if most[i] - least[i] > 2.0 * LIMIT {
                        (least[i] + most[i]).abs() < 2e-3
                    } else {
                        least[i] >= -LIMIT - 1e-3 && most[i] <= LIMIT + 1e-3
                    };
                    assert!(
                        held,
                        "{case:?} {extent:?} frame {frame}: {least:?}..{most:?}"
                    );
                }
            }
            assert!(widest > 38.0 && closest < 20.0, "{closest}..{widest}");
        }
    }
}

#[test]
fn a_rectangle_in_a_map_corner_is_shown_off_the_centre_of_the_clear_part() {
    let shown = [[LIMIT - 8.0; 2], [LIMIT; 2]];
    for extent in EXTENTS {
        let mut engine = Engine::builder()
            .system("cursor", idle)
            .build()
            .expect("the game builds");
        engine.set_render_size(extent.0, extent.1);
        engine
            .load_inline_scene(&Limited::Facing.scene())
            .expect("the scene loads");
        engine.advance_live();
        with_rig(engine.world_mut(), |rig| {
            show_pan(rig, shown[0], shown[1], clear_rect(), PanTravel::Cut);
        });
        engine.advance_live();
        let at = corner_pixels(Flat::Facing, &engine, shown);
        let (least, most) = extent_of(&at);
        let (lo, hi) = rect_px(&engine, clear_rect());
        for i in 0..2 {
            assert!(
                least[i] >= lo[i] - ERROR_PX && most[i] <= hi[i] + ERROR_PX,
                "{extent:?}: {at:?} in {lo:?}..{hi:?}"
            );
        }
        // Toward the corner: right of the centre, and above it.
        let off = [0, 1].map(|i| 0.5 * (least[i] + most[i]) - 0.5 * (lo[i] + hi[i]));
        assert!(off[0] > 1.0 || off[1] < -1.0, "{extent:?}: {off:?}");
    }
}

// ── the stepped height zoom ──────────────────────────────────────────────────────────────────────

fn stepped_engine(flat: Flat, extent: (u32, u32), steps: &str) -> Engine {
    let height = format!(
        "              view_height:\n                start: 12.0\n                min: 4.0\n                max: 40.0\n                steps:\n{steps}"
    );
    let mode = match flat {
        Flat::Facing => format!("            pan_xy:\n              plane_z: 0.5\n{height}"),
        Flat::Ground => format!(
            "            pan:\n              pitch_deg: 65.0\n              yaw_deg: 40.0\n              distance: 25.0\n              ground_y: 0.5\n{height}"
        ),
    };
    let mut engine = Engine::builder()
        .system("cursor", zoom_at_stepped_cursor)
        .build()
        .expect("the game builds");
    engine.set_render_size(extent.0, extent.1);
    engine
        .load_inline_scene(&format!(
            "format: 1\nseed: 1\nentities:\n  - name: cam\n    components:\n      Transform: {{}}\n      Camera:\n        projection:\n          type: orthographic\n          height: 24.0\n      CameraRig:\n        rig:\n          mode:\n{mode}"
        ))
        .expect("the scene loads");
    engine
}

/// One notch in from the start, one out from a stop, then several steps in one event both ways.
const STEPPED_NOTCHES: [(u64, f32); 4] = [(10, 1.0), (20, -1.0), (30, 3.0), (40, -2.0)];

fn zoom_at_stepped_cursor(world: &mut World, ctx: &SystemCtx) {
    let frame = ctx.frame.as_u64();
    if let Some(&(_, notches)) = STEPPED_NOTCHES.iter().find(|(at, _)| *at == frame) {
        with_rig(world, |rig| {
            set_pan_cursor(rig, FLAT_CURSOR);
            add_zoom(rig, notches);
        });
    }
}

#[test]
fn a_stepped_zoom_keeps_the_point_under_the_cursor_fixed() {
    for steps in [
        "                  heights:\n                    - 4.0\n                    - 8.0\n                    - 16.0\n                    - 32.0\n",
        "                  pixels_per_unit: 16.0\n",
    ] {
        for flat in [Flat::Facing, Flat::Ground] {
            for extent in EXTENTS {
                let mut engine = stepped_engine(flat, extent, steps);
                for _ in 0..10 {
                    engine.advance_live();
                }
                for (frame, _) in STEPPED_NOTCHES {
                    let before = flat.under(&engine, FLAT_CURSOR);
                    let height = height_of(&engine);
                    engine.advance_live();
                    assert_ne!(height_of(&engine), height, "{steps} zoom at {frame}");
                    let at = pixel_of(&engine, before);
                    let error = off_by(at, FLAT_CURSOR);
                    assert!(
                        error < ERROR_PX,
                        "{steps} {flat:?} {extent:?} zoom at {frame}: {error} px ({at:?})"
                    );
                    for _ in 0..9 {
                        engine.advance_live();
                    }
                }
            }
        }
    }
}
