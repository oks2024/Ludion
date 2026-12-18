//! `UiShape` through `extract` and `ui_hit` (`Plan/ui-hud.md` decisions 53-61, an external game's request 0020
//! W3b): one `UiInstance::Shape` per visible shape in `(order, EntityId)` order, tweens and groups
//! composed about the shape's origin, and a hit test that follows the draw. None of it needs a GPU; the
//! pixel agreement lives in `ui_clip_draw.rs`.

use ludion_components::ui::{
    UiClipShape, UiClock, UiEase, UiGroup, UiTween, UiTweenField, UiTweenRepeat, UiTweenTrack,
};
use ludion_core::ids::EntityId;
use ludion_core::time::{SimTime, TickRate};
use ludion_engine::Engine;
use ludion_engine::components::{
    Anchor, UiDash, UiGlow, UiGlowFalloff, UiGradient, UiLineCap, UiLineJoin, UiRect, UiShape,
    UiShapeType, UiStroke,
};
use ludion_engine::ui::{ui_hit, ui_shape_hit, ui_tween_sample};
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_renderer::{
    RenderScene, UiClip, UiGlowCurve, UiInstance, UiRotation, UiShapeGeometry, UiShapeSoft,
};

const SCENE: &str = "\
format: 1
seed: 3
entities:
  - name: cam
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 10.0
      Camera: {}
";

fn engine() -> Engine {
    let mut engine = Engine::builder().build().expect("the engine builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn extract(engine: &mut Engine) -> RenderScene {
    engine.extract_present_scene().expect("extracts").0
}

fn step(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(SimStepParams { ticks, hash: false }))
        .expect("the sim steps");
}

fn disc(radius: f32, order: i32) -> UiShape {
    UiShape {
        anchor: Anchor::Center,
        shape: UiShapeType::Circle { radius },
        fill: Some([1.0; 4]),
        order,
        ..UiShape::default()
    }
}

fn ring() -> UiShape {
    UiShape {
        anchor: Anchor::Center,
        shape: UiShapeType::Ring {
            radius: 100.0,
            thickness: 40.0,
            start_deg: 0.0,
            sweep_deg: 360.0,
        },
        stroke: Some(UiStroke {
            width: 8.0,
            color: [1.0; 4],
        }),
        ..UiShape::default()
    }
}

fn spawn(engine: &mut Engine, shape: UiShape) -> EntityId {
    let id = engine.world_mut().spawn_presentation();
    engine.world_mut().insert(id, shape).unwrap();
    id
}

fn track(field: UiTweenField, from: &[f32], to: &[f32]) -> UiTween {
    UiTween {
        tracks: vec![UiTweenTrack {
            field,
            from: from.to_vec(),
            to: to.to_vec(),
            start: 0,
            duration: 1.0,
            ease: UiEase::Linear,
            repeat: UiTweenRepeat::Once,
            clock: UiClock::Real,
        }],
    }
}

fn shapes(scene: &RenderScene) -> Vec<&UiInstance> {
    scene
        .ui
        .iter()
        .filter(|instance| matches!(instance, UiInstance::Shape { .. }))
        .collect()
}

/// Pinned before `feather`, `glow` and `gradient` existed: a scene that never names them hashes to
/// the same `WorldHash` after they were added.
#[test]
fn a_scene_without_soft_fields_keeps_its_world_hash() {
    let entities = "
  - components:
      UiShape:
        shape:
          type: circle
          radius: 40.0
        fill:
          - 1.0
          - 0.5
          - 0.25
          - 1.0
        stroke:
          width: 4.0
          color:
            - 1.0
            - 1.0
            - 1.0
            - 1.0
        dash:
          on: 8.0
          off: 4.0
  - components:
      UiShape:
        shape:
          type: ring
          radius: 100.0
          thickness: 20.0
          sweep_deg: 270.0
        fill:
          - 0.1
          - 0.2
          - 0.3
          - 1.0
  - components:
      UiShape:
        shape:
          type: line
          from:
            - 0.0
            - 0.0
          to:
            - 120.0
            - 40.0
        stroke:
          width: 6.0
          color:
            - 1.0
            - 0.0
            - 0.0
            - 1.0
";
    let scene = [SCENE, entities].concat();
    let mut engine = Engine::builder().build().expect("the engine builds");
    engine.load_inline_scene(&scene).expect("the scene loads");
    let hash = engine.world_hash().expect("the world hashes").to_string();
    assert_eq!(hash, "c940c9f8c9e811c7");
}

#[test]
fn one_shape_per_visible_shape_in_order_between_rects() {
    let mut engine = engine();
    spawn(
        &mut engine,
        UiShape {
            visible: false,
            ..disc(10.0, 0)
        },
    );
    spawn(&mut engine, disc(30.0, 5));
    spawn(&mut engine, disc(20.0, 1));
    let behind = engine.world_mut().spawn_presentation();
    engine
        .world_mut()
        .insert(
            behind,
            UiRect {
                order: 0,
                ..UiRect::default()
            },
        )
        .unwrap();
    let above = engine.world_mut().spawn_presentation();
    engine
        .world_mut()
        .insert(
            above,
            UiRect {
                order: 3,
                ..UiRect::default()
            },
        )
        .unwrap();
    // A shape with neither fill nor stroke draws nothing, silently.
    spawn(
        &mut engine,
        UiShape {
            fill: None,
            ..disc(5.0, 2)
        },
    );

    let scene = extract(&mut engine);
    let kinds: Vec<(&str, f32)> = scene
        .ui
        .iter()
        .map(|instance| match instance {
            UiInstance::Rect { .. } => ("rect", 0.0),
            UiInstance::Shape {
                geometry: UiShapeGeometry::Sector { radius_outer, .. },
                ..
            } => ("shape", *radius_outer),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    let ps = engine.render_size().1 as f32 / 1080.0;
    assert_eq!(
        kinds,
        vec![
            ("rect", 0.0),
            ("shape", 20.0 * ps),
            ("rect", 0.0),
            ("shape", 30.0 * ps),
        ]
    );
}

#[test]
fn a_scale_tween_scales_the_radius_about_the_origin() {
    let mut engine = engine();
    let id = spawn(&mut engine, disc(50.0, 0));
    let tween = track(UiTweenField::Scale, &[1.0], &[3.0]);
    engine.world_mut().insert(id, tween.clone()).unwrap();
    step(&mut engine, 30);
    let frame = engine.frame().as_u64();
    let k = ui_tween_sample(&tween, UiTweenField::Scale, frame, frame, TickRate::DEFAULT)
        .expect("the track is live")[0];
    assert!(k > 1.0 && k < 3.0, "mid-way: {k}");
    let scene = extract(&mut engine);
    let ps = engine.render_size().1 as f32 / 1080.0;
    let (w, h) = engine.render_size();
    let [
        UiInstance::Shape {
            origin_px,
            geometry: UiShapeGeometry::Sector { radius_outer, .. },
            ..
        },
    ] = shapes(&scene)[..]
    else {
        panic!("one disc");
    };
    assert_eq!(*origin_px, [w as f32 * 0.5, h as f32 * 0.5]);
    assert!(
        (radius_outer - 50.0 * ps * k).abs() < 1e-2,
        "{radius_outer}"
    );
}

#[test]
fn a_rotation_tween_adds_to_the_authored_rotation_about_the_origin() {
    let mut engine = engine();
    let id = spawn(
        &mut engine,
        UiShape {
            rotation: 30.0,
            ..disc(50.0, 0)
        },
    );
    let tween = track(UiTweenField::Rotation, &[0.0], &[60.0]);
    engine.world_mut().insert(id, tween.clone()).unwrap();
    step(&mut engine, 30);
    let frame = engine.frame().as_u64();
    let turn = ui_tween_sample(
        &tween,
        UiTweenField::Rotation,
        frame,
        frame,
        TickRate::DEFAULT,
    )
    .expect("the track is live")[0];
    let scene = extract(&mut engine);
    let [
        UiInstance::Shape {
            origin_px,
            rotation,
            ..
        },
    ] = shapes(&scene)[..]
    else {
        panic!("one disc");
    };
    assert!((rotation.radians - (30.0 + turn).to_radians()).abs() < 1e-5);
    assert_eq!(rotation.pivot_px, *origin_px);
}

#[test]
fn a_grouped_shape_takes_the_groups_clip() {
    let mut engine = engine();
    let group = engine.world_mut().spawn_presentation();
    engine
        .world_mut()
        .insert(
            group,
            UiGroup {
                offset: [100.0, 100.0],
                size: [200.0, 200.0],
                clip: UiClipShape::Circle,
                ..UiGroup::default()
            },
        )
        .unwrap();
    spawn(
        &mut engine,
        UiShape {
            group: Some(group),
            ..disc(60.0, 0)
        },
    );
    let scene = extract(&mut engine);
    let [UiInstance::Shape { clip, rotation, .. }] = shapes(&scene)[..] else {
        panic!("one disc");
    };
    assert_ne!(*clip, UiClip::NONE);
    assert!(clip.boxes[0].is_some());
    assert_eq!(*rotation, UiRotation::NONE);
}

#[test]
fn ui_hit_is_true_on_a_stroked_rings_band_and_false_at_its_centre() {
    let mut engine = engine();
    let id = spawn(&mut engine, ring());
    let (w, h) = engine.render_size();
    let ps = h as f32 / 1080.0;
    let centre = [w as f32 * 0.5, h as f32 * 0.5];
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    let at = |dx: f32| [centre[0] + dx * ps, centre[1]];
    // The stroke is centred on the outer edge (radius 100) and the inner edge (radius 60).
    assert!(ui_hit(
        engine.world(),
        id,
        engine.render_size(),
        at(100.0),
        now
    ));
    assert!(ui_hit(
        engine.world(),
        id,
        engine.render_size(),
        at(60.0),
        now
    ));
    assert!(!ui_hit(
        engine.world(),
        id,
        engine.render_size(),
        at(80.0),
        now
    ));
    assert!(!ui_hit(
        engine.world(),
        id,
        engine.render_size(),
        centre,
        now
    ));
}

#[test]
fn ui_hit_follows_a_filled_shape_through_its_group_and_clip() {
    let mut engine = engine();
    let group = engine.world_mut().spawn_presentation();
    engine
        .world_mut()
        .insert(
            group,
            UiGroup {
                offset: [100.0, 100.0],
                size: [200.0, 200.0],
                clip: UiClipShape::Circle,
                ..UiGroup::default()
            },
        )
        .unwrap();
    let id = spawn(
        &mut engine,
        UiShape {
            group: Some(group),
            anchor: Anchor::TopLeft,
            ..disc(150.0, 0)
        },
    );
    let viewport = engine.render_size();
    let ps = viewport.1 as f32 / 1080.0;
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    // The disc is centred on the group's top-left corner; the group's circle clip keeps a quadrant of it.
    let inside_both = [(150.0) * ps, 150.0 * ps];
    let outside_clip = [(100.0 + 5.0) * ps, 105.0 * ps];
    assert!(ui_hit(engine.world(), id, viewport, inside_both, now));
    assert!(!ui_hit(engine.world(), id, viewport, outside_clip, now));
}

#[test]
fn a_world_without_shapes_extracts_only_what_it_always_did() {
    let mut engine = engine();
    let id = engine.world_mut().spawn_presentation();
    engine
        .world_mut()
        .insert(
            id,
            UiRect {
                offset: [10.0, 20.0],
                size: [30.0, 40.0],
                color: [0.2, 0.4, 0.6, 0.8],
                ..UiRect::default()
            },
        )
        .unwrap();
    let scene = extract(&mut engine);
    let ps = engine.render_size().1 as f32 / 1080.0;
    assert_eq!(
        scene.ui,
        vec![UiInstance::Rect {
            rect_px: [10.0 * ps, 20.0 * ps, 30.0 * ps, 40.0 * ps],
            texture: None,
            color: [0.2, 0.4, 0.6, 0.8],
            uv: [0.0, 0.0, 1.0, 1.0],
            clip: UiClip::NONE,
            view: None,
            rotation: UiRotation::NONE,
        }]
    );
}

// --- polygons (`Plan/ui-hud.md` decisions 67-73) ---

fn polygon(points: &[[f32; 2]], order: i32) -> UiShape {
    UiShape {
        shape: UiShapeType::Polygon {
            points: points.to_vec(),
            join: UiLineJoin::default(),
        },
        fill: Some([1.0; 4]),
        offset: [100.0, 100.0],
        order,
        ..UiShape::default()
    }
}

/// A "U": the notch between its arms is inside the convex hull but outside the polygon.
const NOTCHED: [[f32; 2]; 8] = [
    [0.0, 0.0],
    [100.0, 0.0],
    [100.0, 200.0],
    [70.0, 200.0],
    [70.0, 50.0],
    [30.0, 50.0],
    [30.0, 200.0],
    [0.0, 200.0],
];

/// A bow-tie whose edges cross and whose signed area is not zero.
const BOW_TIE: [[f32; 2]; 4] = [[0.0, 0.0], [100.0, 100.0], [100.0, 0.0], [0.0, 120.0]];

fn polygons(scene: &RenderScene) -> Vec<&UiInstance> {
    scene
        .ui
        .iter()
        .filter(|instance| matches!(instance, UiInstance::Polygon { .. }))
        .collect()
}

#[test]
fn a_polygon_emits_one_instance_in_order_and_scales_its_points() {
    let mut engine = engine();
    spawn(&mut engine, polygon(&NOTCHED, 4));
    spawn(&mut engine, disc(10.0, 1));
    let scene = extract(&mut engine);
    let ps = engine.render_size().1 as f32 / 1080.0;
    assert!(matches!(scene.ui[0], UiInstance::Shape { .. }));
    let UiInstance::Polygon {
        origin_px,
        points,
        triangles,
        ..
    } = &scene.ui[1]
    else {
        panic!("the polygon draws after the lower-order disc");
    };
    assert_eq!(*origin_px, [100.0 * ps, 100.0 * ps]);
    assert_eq!(points.len(), NOTCHED.len());
    assert_eq!(points[1], [100.0 * ps, 0.0]);
    assert_eq!(triangles.len(), NOTCHED.len() - 2);
    assert_eq!(polygons(&scene).len(), 1);
}

#[test]
fn a_bow_tie_draws_nothing_and_warns_once() {
    let mut engine = engine();
    spawn(&mut engine, polygon(&BOW_TIE, 0));
    for _ in 0..3 {
        let scene = extract(&mut engine);
        assert!(polygons(&scene).is_empty());
        assert!(scene.ui.is_empty());
    }
    let reported = engine
        .world()
        .resource::<ludion_engine::Diagnostics>()
        .map_or(0, |d| {
            d.reported(ludion_core::codes::code::UI_POLYGON_DEGENERATE)
                .count()
        });
    assert_eq!(reported, 1);
}

#[test]
fn ui_hit_is_true_inside_a_concave_polygon_and_false_in_its_notch() {
    let mut engine = engine();
    let id = spawn(&mut engine, polygon(&NOTCHED, 0));
    let ps = engine.render_size().1 as f32 / 1080.0;
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    let at = |x: f32, y: f32| [(100.0 + x) * ps, (100.0 + y) * ps];
    let hit = |p: [f32; 2]| ui_hit(engine.world(), id, engine.render_size(), p, now);
    assert!(hit(at(10.0, 100.0)), "the left arm");
    assert!(hit(at(50.0, 20.0)), "the bridge");
    assert!(!hit(at(50.0, 120.0)), "the notch");
    assert!(!hit(at(-10.0, 100.0)), "outside");
}

#[test]
fn a_degenerate_polygon_never_hits() {
    let mut engine = engine();
    let id = spawn(&mut engine, polygon(&BOW_TIE, 0));
    let ps = engine.render_size().1 as f32 / 1080.0;
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    assert!(!ui_hit(
        engine.world(),
        id,
        engine.render_size(),
        [(100.0 + 90.0) * ps, (100.0 + 20.0) * ps],
        now
    ));
}

#[test]
fn a_polygon_follows_its_groups_scale_and_rotation() {
    let mut engine = engine();
    let group = engine.world_mut().spawn_presentation();
    engine
        .world_mut()
        .insert(
            group,
            UiGroup {
                size: [400.0, 400.0],
                scale: 2.0,
                rotation: 30.0,
                ..UiGroup::default()
            },
        )
        .unwrap();
    let mut shape = polygon(&NOTCHED, 0);
    shape.group = Some(group);
    spawn(&mut engine, shape);
    let scene = extract(&mut engine);
    let ps = engine.render_size().1 as f32 / 1080.0;
    let UiInstance::Polygon {
        points, rotation, ..
    } = &scene.ui[0]
    else {
        panic!("a grouped polygon draws");
    };
    assert_eq!(points[1], [100.0 * ps * 2.0, 0.0]);
    assert!((rotation.radians - 30.0f32.to_radians()).abs() < 1e-5);
}

// --- strokes and polylines (`Plan/ui-hud.md` decisions 74-80) ---

const ZIGZAG: [[f32; 2]; 4] = [[0.0, 0.0], [60.0, 0.0], [60.0, 60.0], [120.0, 60.0]];

fn polyline(points: &[[f32; 2]], width: f32) -> UiShape {
    UiShape {
        shape: UiShapeType::Polyline {
            points: points.to_vec(),
            closed: false,
            join: UiLineJoin::default(),
            cap: UiLineCap::Butt,
        },
        stroke: Some(UiStroke {
            width,
            color: [1.0, 0.5, 0.25, 1.0],
        }),
        offset: [100.0, 100.0],
        ..UiShape::default()
    }
}

fn reported_degenerate(engine: &Engine) -> usize {
    engine
        .world()
        .resource::<ludion_engine::Diagnostics>()
        .map_or(0, |d| {
            d.reported(ludion_core::codes::code::UI_POLYGON_DEGENERATE)
                .count()
        })
}

#[test]
fn a_polyline_emits_one_stroke_only_open_instance() {
    let mut engine = engine();
    spawn(&mut engine, polyline(&ZIGZAG, 10.0));
    let scene = extract(&mut engine);
    let ps = engine.render_size().1 as f32 / 1080.0;
    let UiInstance::Polygon {
        points,
        closed,
        triangles,
        fill,
        stroke,
        ..
    } = &scene.ui[0]
    else {
        panic!("a polyline draws as a path");
    };
    assert_eq!(points.len(), ZIGZAG.len());
    assert!(!closed);
    assert!(triangles.is_empty());
    assert!(fill.is_none());
    assert_eq!(stroke.map(|s| s.width_px), Some(10.0 * ps));
}

#[test]
fn a_polygon_with_a_stroke_keeps_its_fill_triangles_and_a_stroke_only_one_has_none() {
    let mut engine = engine();
    let mut both = polygon(&NOTCHED, 0);
    both.stroke = Some(UiStroke {
        width: 6.0,
        color: [0.0, 1.0, 0.0, 1.0],
    });
    let mut outline = both.clone();
    outline.fill = None;
    outline.order = 1;
    spawn(&mut engine, both);
    spawn(&mut engine, outline);
    let scene = extract(&mut engine);
    let paths = polygons(&scene);
    assert_eq!(paths.len(), 2);
    let UiInstance::Polygon {
        triangles,
        fill,
        stroke,
        closed,
        ..
    } = paths[0]
    else {
        unreachable!()
    };
    assert_eq!(triangles.len(), NOTCHED.len() - 2);
    assert!(fill.is_some() && stroke.is_some() && *closed);
    let UiInstance::Polygon {
        triangles, fill, ..
    } = paths[1]
    else {
        unreachable!()
    };
    assert!(triangles.is_empty() && fill.is_none());
}

#[test]
fn a_one_point_polyline_draws_nothing_and_warns_once() {
    let mut engine = engine();
    spawn(&mut engine, polyline(&[[5.0, 5.0], [5.0, 5.0]], 4.0));
    for _ in 0..3 {
        let scene = extract(&mut engine);
        assert!(scene.ui.is_empty());
    }
    assert_eq!(reported_degenerate(&engine), 1);
}

#[test]
fn a_stroked_bow_tie_still_warns_once() {
    let mut engine = engine();
    let mut bow = polygon(&BOW_TIE, 0);
    bow.fill = None;
    bow.stroke = Some(UiStroke {
        width: 4.0,
        color: [1.0; 4],
    });
    spawn(&mut engine, bow);
    for _ in 0..3 {
        assert!(extract(&mut engine).ui.is_empty());
    }
    assert_eq!(reported_degenerate(&engine), 1);
}

#[test]
fn ui_hit_follows_a_polyline_band_and_a_group_scales_its_width() {
    let mut engine = engine();
    let id = spawn(&mut engine, polyline(&ZIGZAG, 10.0));
    let ps = engine.render_size().1 as f32 / 1080.0;
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    let at = |x: f32, y: f32| [(100.0 + x) * ps, (100.0 + y) * ps];
    let hit = |p: [f32; 2]| ui_hit(engine.world(), id, engine.render_size(), p, now);
    assert!(hit(at(30.0, 3.0)), "on the first leg");
    assert!(hit(at(60.0, 30.0)), "on the riser");
    assert!(!hit(at(30.0, 12.0)), "beside the band");
    assert!(!hit(at(30.0, 30.0)), "inside the zigzag");

    let group = engine.world_mut().spawn_presentation();
    engine
        .world_mut()
        .insert(
            group,
            UiGroup {
                size: [400.0, 400.0],
                scale: 2.0,
                ..UiGroup::default()
            },
        )
        .unwrap();
    let mut shape = polyline(&ZIGZAG, 10.0);
    shape.group = Some(group);
    spawn(&mut engine, shape);
    let scene = extract(&mut engine);
    let stroke = scene
        .ui
        .iter()
        .find_map(|i| match i {
            UiInstance::Polygon { stroke, .. }
                if stroke.is_some_and(|s| s.width_px > 10.0 * ps * 1.5) =>
            {
                *stroke
            }
            _ => None,
        })
        .expect("the grouped polyline's stroke doubles");
    assert!((stroke.width_px - 20.0 * ps).abs() < 1e-3);
}

// --- dashes (`Plan/ui-hud.md` decisions 81-87) ---

fn reported_dense(engine: &Engine) -> usize {
    engine
        .world()
        .resource::<ludion_engine::Diagnostics>()
        .map_or(0, |d| {
            d.reported(ludion_core::codes::code::UI_DASH_TOO_DENSE)
                .count()
        })
}

#[test]
fn a_dashed_polyline_emits_one_path_with_its_dash_in_pixels() {
    let mut engine = engine();
    let mut dashed = polyline(&ZIGZAG, 10.0);
    dashed.dash = Some(UiDash { on: 12.0, off: 8.0 });
    spawn(&mut engine, dashed);
    let scene = extract(&mut engine);
    let ps = engine.render_size().1 as f32 / 1080.0;
    assert_eq!(scene.ui.len(), 1);
    let UiInstance::Polygon { stroke, .. } = &scene.ui[0] else {
        panic!("a polyline draws as a path");
    };
    assert_eq!(stroke.and_then(|s| s.dash), Some([12.0 * ps, 8.0 * ps]));
}

#[test]
fn a_dashed_ring_emits_its_outlines_under_one_order() {
    let mut engine = engine();
    let mut dashed = ring();
    dashed.fill = Some([0.0, 1.0, 0.0, 1.0]);
    dashed.dash = Some(UiDash { on: 10.0, off: 6.0 });
    spawn(&mut engine, dashed);
    let scene = extract(&mut engine);
    let kinds: Vec<&str> = scene
        .ui
        .iter()
        .map(|row| match row {
            UiInstance::Shape { stroke, .. } => {
                assert!(stroke.is_none(), "the fill row carries no stroke");
                "shape"
            }
            UiInstance::Polygon { stroke, closed, .. } => {
                assert!(*closed && stroke.is_some_and(|s| s.dash.is_some()));
                "outline"
            }
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["shape", "outline", "outline"]);
}

#[test]
fn a_too_dense_dash_draws_solid_and_warns_once() {
    let mut engine = engine();
    let mut dense = ring();
    dense.dash = Some(UiDash { on: 0.1, off: 0.1 });
    spawn(&mut engine, dense);
    for _ in 0..3 {
        let scene = extract(&mut engine);
        assert!(matches!(
            scene.ui.as_slice(),
            [UiInstance::Shape {
                stroke: Some(_),
                ..
            }]
        ));
    }
    assert_eq!(reported_dense(&engine), 1);
}

#[test]
fn ui_hit_misses_in_a_dash_gap() {
    let mut engine = engine();
    let mut dashed = polyline(&[[0.0, 0.0], [200.0, 0.0]], 10.0);
    dashed.dash = Some(UiDash {
        on: 20.0,
        off: 20.0,
    });
    let id = spawn(&mut engine, dashed);
    let ps = engine.render_size().1 as f32 / 1080.0;
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    let hit = |x: f32| {
        ui_hit(
            engine.world(),
            id,
            engine.render_size(),
            [(100.0 + x) * ps, 100.0 * ps],
            now,
        )
    };
    assert!(hit(10.0), "on a dash");
    assert!(!hit(30.0), "in a gap");
    assert!(hit(50.0), "on the next dash");
}

fn glowing_disc() -> UiShape {
    UiShape {
        feather: 10.0,
        glow: Some(UiGlow {
            color: [1.0, 0.5, 0.0, 0.5],
            width: 100.0,
            falloff: UiGlowFalloff::Exp,
        }),
        ..disc(40.0, 0)
    }
}

fn soft_of(scene: &RenderScene) -> (UiShapeSoft, Option<[f32; 4]>) {
    let [UiInstance::Shape { soft, fill, .. }] = shapes(scene)[..] else {
        panic!("one shape");
    };
    (*soft, *fill)
}

#[test]
fn soft_fields_extract_in_pixels_with_the_gradient_default_reaching_the_outer_extent() {
    let mut engine = engine();
    let gradient = UiGradient {
        inner: [1.0, 0.0, 0.0, 1.0],
        outer: [0.0, 0.0, 1.0, 0.0],
        radius: None,
    };
    spawn(
        &mut engine,
        UiShape {
            gradient: Some(gradient),
            ..glowing_disc()
        },
    );
    let ps = engine.render_size().1 as f32 / 1080.0;
    let (soft, _) = soft_of(&extract(&mut engine));
    assert!((soft.feather_px - 10.0 * ps).abs() < 1e-4);
    let glow = soft.glow.expect("a glow");
    assert!((glow.width_px - 100.0 * ps).abs() < 1e-3);
    assert_eq!(
        (glow.color, glow.curve),
        ([1.0, 0.5, 0.0, 0.5], UiGlowCurve::Exp)
    );
    let g = soft.gradient.expect("a gradient");
    assert_eq!((g.inner, g.outer), (gradient.inner, gradient.outer));
    assert!((g.radius_px - 40.0 * ps).abs() < 1e-3, "{}", g.radius_px);
}

#[test]
fn a_zero_width_glow_and_absent_fields_extract_as_none() {
    let mut engine = engine();
    spawn(
        &mut engine,
        UiShape {
            glow: Some(UiGlow {
                color: [1.0; 4],
                width: 0.0,
                falloff: UiGlowFalloff::Linear,
            }),
            ..disc(40.0, 0)
        },
    );
    assert_eq!(soft_of(&extract(&mut engine)).0, UiShapeSoft::NONE);
}

#[test]
fn a_colour_track_on_a_gradient_shape_is_skipped_with_one_l2300() {
    let mut engine = engine();
    let gradient = UiGradient {
        inner: [1.0, 0.0, 0.0, 1.0],
        outer: [0.0, 0.0, 1.0, 1.0],
        radius: Some(30.0),
    };
    let id = spawn(
        &mut engine,
        UiShape {
            fill: None,
            gradient: Some(gradient),
            ..disc(40.0, 0)
        },
    );
    let tween = track(UiTweenField::Color, &[0.0; 4], &[0.0, 1.0, 0.0, 1.0]);
    engine.world_mut().insert(id, tween).unwrap();
    step(&mut engine, 30);
    let (soft, fill) = soft_of(&extract(&mut engine));
    let kept = soft.gradient.expect("the gradient stays");
    assert_eq!((kept.inner, kept.outer), (gradient.inner, gradient.outer));
    assert_eq!(fill, None);
    extract(&mut engine);
    let reported = engine
        .world()
        .resource::<ludion_engine::Diagnostics>()
        .map_or(0, |d| {
            d.reported(ludion_core::codes::code::UI_MOTION_UNSUPPORTED)
                .count()
        });
    assert_eq!(reported, 1);
}

#[test]
fn a_colour_track_on_a_plain_circle_still_replaces_the_fill() {
    let mut engine = engine();
    let id = spawn(&mut engine, disc(40.0, 0));
    let to = [0.0, 1.0, 0.0, 1.0];
    engine
        .world_mut()
        .insert(id, track(UiTweenField::Color, &to, &to))
        .unwrap();
    step(&mut engine, 30);
    assert_eq!(soft_of(&extract(&mut engine)).1, Some(to));
}

#[test]
fn an_opacity_track_fades_the_glow_and_both_gradient_stops() {
    let mut engine = engine();
    let id = spawn(
        &mut engine,
        UiShape {
            fill: None,
            gradient: Some(UiGradient {
                inner: [1.0; 4],
                outer: [1.0; 4],
                radius: Some(30.0),
            }),
            ..glowing_disc()
        },
    );
    engine
        .world_mut()
        .insert(id, track(UiTweenField::Opacity, &[0.5], &[0.5]))
        .unwrap();
    step(&mut engine, 30);
    let (soft, _) = soft_of(&extract(&mut engine));
    let g = soft.gradient.unwrap();
    assert_eq!((g.inner[3], g.outer[3]), (0.5, 0.5));
    assert_eq!(soft.glow.unwrap().color[3], 0.25);
}

#[test]
fn ui_hit_ignores_glow_and_feather() {
    let mut engine = engine();
    let plain = spawn(&mut engine, disc(40.0, 0));
    let soft = spawn(&mut engine, glowing_disc());
    let (w, h) = engine.render_size();
    let ps = h as f32 / 1080.0;
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    for r in [0.0, 39.0, 41.0, 80.0] {
        let at = [w as f32 * 0.5 + r * ps, h as f32 * 0.5];
        let hit = |id| ui_hit(engine.world(), id, engine.render_size(), at, now);
        assert_eq!(hit(soft), hit(plain), "radius {r}");
    }
}

#[test]
fn a_gradient_only_shape_hits_inside_and_misses_in_its_glow() {
    let mut engine = engine();
    let mut shape = glowing_disc();
    shape.fill = None;
    shape.gradient = Some(UiGradient {
        inner: [1.0; 4],
        outer: [0.0; 4],
        radius: None,
    });
    let id = spawn(&mut engine, shape.clone());
    let (w, h) = engine.render_size();
    let ps = h as f32 / 1080.0;
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    for (r, want) in [(0.0, true), (39.0, true), (50.0, false)] {
        let at = [w as f32 * 0.5 + r * ps, h as f32 * 0.5];
        assert_eq!(
            ui_hit(engine.world(), id, engine.render_size(), at, now),
            want,
            "ui_hit at radius {r}"
        );
    }
    let viewport = engine.render_size();
    assert!(ludion_engine::ui::ui_shape_hit(
        &shape,
        viewport,
        [viewport.0 as f32 * 0.5 + 10.0 * ps, viewport.1 as f32 * 0.5]
    ));
    assert!(!ludion_engine::ui::ui_shape_hit(
        &shape,
        viewport,
        [viewport.0 as f32 * 0.5 + 50.0 * ps, viewport.1 as f32 * 0.5]
    ));
}

// --- soft fields on paths and dashes ---

const SQUARE: [[f32; 2]; 4] = [[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]];

fn glow_of(width: f32) -> Option<UiGlow> {
    Some(UiGlow {
        color: [1.0, 0.5, 0.0, 0.5],
        width,
        falloff: UiGlowFalloff::Smooth,
    })
}

#[test]
fn a_polygon_row_carries_its_soft_fields_and_a_default_gradient_radius() {
    let mut engine = engine();
    let mut shape = polygon(&SQUARE, 0);
    shape.feather = 4.0;
    shape.glow = glow_of(20.0);
    shape.gradient = Some(UiGradient {
        inner: [1.0; 4],
        outer: [0.0; 4],
        radius: None,
    });
    spawn(&mut engine, shape);
    let scene = extract(&mut engine);
    let ps = engine.render_size().1 as f32 / 1080.0;
    let [
        UiInstance::Polygon {
            soft, triangles, ..
        },
    ] = polygons(&scene)[..]
    else {
        panic!("one polygon");
    };
    assert!(!triangles.is_empty());
    assert!((soft.feather_px - 4.0 * ps).abs() < 1e-4);
    assert!((soft.glow.expect("a glow").width_px - 20.0 * ps).abs() < 1e-4);
    // The farthest corner from the origin, in pixels.
    let reach = soft.gradient.expect("a gradient").radius_px;
    assert!((reach - 100.0 * ps * 2f32.sqrt()).abs() < 1e-2, "{reach}");
}

#[test]
fn a_gradient_only_polygon_still_draws_and_a_polyline_drops_its_gradient() {
    let mut engine = engine();
    let mut shape = polygon(&SQUARE, 0);
    shape.fill = None;
    shape.gradient = Some(UiGradient {
        inner: [1.0; 4],
        outer: [0.0; 4],
        radius: Some(50.0),
    });
    let id = spawn(&mut engine, shape.clone());
    let scene = extract(&mut engine);
    let [
        UiInstance::Polygon {
            triangles, fill, ..
        },
    ] = polygons(&scene)[..]
    else {
        panic!("a gradient polygon draws");
    };
    assert!(fill.is_none() && !triangles.is_empty());
    let ps = engine.render_size().1 as f32 / 1080.0;
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    let hit = |x: f32, y: f32| {
        ui_hit(
            engine.world(),
            id,
            engine.render_size(),
            [(100.0 + x) * ps, (100.0 + y) * ps],
            now,
        )
    };
    assert!(hit(50.0, 50.0) && !hit(150.0, 50.0));
}

#[test]
fn ui_hit_ignores_glow_and_feather_on_a_polygon() {
    let mut engine = engine();
    let plain = spawn(&mut engine, polygon(&SQUARE, 0));
    let mut soft = polygon(&SQUARE, 1);
    soft.feather = 12.0;
    soft.glow = glow_of(30.0);
    let soft = spawn(&mut engine, soft);
    let ps = engine.render_size().1 as f32 / 1080.0;
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    for (x, y) in [
        (50.0, 50.0),
        (99.0, 50.0),
        (101.0, 50.0),
        (-1.0, 50.0),
        (115.0, 50.0),
        (50.0, 125.0),
    ] {
        let at = [(100.0 + x) * ps, (100.0 + y) * ps];
        let hit = |id| ui_hit(engine.world(), id, engine.render_size(), at, now);
        assert_eq!(hit(soft), hit(plain), "at ({x}, {y})");
    }
}

#[test]
fn a_dashed_filled_circle_puts_its_glow_on_the_fill_row_only() {
    let mut engine = engine();
    let mut shape = disc(60.0, 0);
    shape.stroke = Some(UiStroke {
        width: 6.0,
        color: [1.0; 4],
    });
    shape.dash = Some(UiDash {
        on: 20.0,
        off: 10.0,
    });
    shape.feather = 3.0;
    shape.glow = glow_of(20.0);
    spawn(&mut engine, shape);
    let scene = extract(&mut engine);
    let [UiInstance::Shape { soft: fill, .. }, rest @ ..] = &scene.ui[..] else {
        panic!("the fill row leads");
    };
    assert!(fill.glow.is_some() && fill.feather_px > 0.0);
    assert!(!rest.is_empty());
    for row in rest {
        let UiInstance::Polygon { soft, .. } = row else {
            panic!("dash rows are paths");
        };
        assert!(soft.glow.is_none() && soft.gradient.is_none());
        assert_eq!(soft.feather_px, fill.feather_px);
    }
}

#[test]
fn a_dashed_line_carries_its_glow_on_the_dash_row() {
    let mut engine = engine();
    let mut shape = polyline(&[[0.0, 0.0], [200.0, 0.0]], 8.0);
    shape.dash = Some(UiDash {
        on: 20.0,
        off: 10.0,
    });
    shape.glow = glow_of(20.0);
    spawn(&mut engine, shape);
    let scene = extract(&mut engine);
    let [UiInstance::Polygon { soft, stroke, .. }] = &scene.ui[..] else {
        panic!("one dashed path");
    };
    assert!(soft.glow.is_some() && stroke.is_some_and(|s| s.dash.is_some()));
}

/// Outlines at 100 and 60 canvas units, dashed, with a 4-unit stroke.
fn dashed_ring(glow: Option<UiGlow>) -> UiShape {
    let mut shape = ring();
    shape.stroke = Some(UiStroke {
        width: 4.0,
        color: [1.0; 4],
    });
    shape.dash = Some(UiDash {
        on: 30.0,
        off: 20.0,
    });
    shape.feather = 1.0;
    shape.glow = glow;
    shape
}

#[test]
fn a_dashed_rings_glow_rows_come_before_its_stroke_rows() {
    let mut engine = engine();
    spawn(&mut engine, dashed_ring(glow_of(20.0)));
    let glowing = extract(&mut engine);
    let rows: Vec<(f32, bool, f32, &[[f32; 2]])> = glowing
        .ui
        .iter()
        .map(|row| {
            let UiInstance::Polygon {
                stroke: Some(stroke),
                soft,
                points,
                ..
            } = row
            else {
                panic!("dash rows are stroked paths");
            };
            (
                stroke.color[3],
                soft.glow.is_some(),
                soft.feather_px,
                points.as_slice(),
            )
        })
        .collect();
    let [outer_glow, inner_glow, outer, inner] = rows[..] else {
        panic!("two glow rows then two stroke rows: {}", rows.len());
    };
    for (glow, stroke) in [(outer_glow, outer), (inner_glow, inner)] {
        assert_eq!((glow.0, glow.1), (0.0, true));
        assert_eq!((stroke.0, stroke.1), (1.0, false));
        assert!(glow.2 > 0.0 && glow.2 == stroke.2);
        assert_eq!(glow.3, stroke.3);
    }
    assert_ne!(outer.3, inner.3);

    let mut plain = self::engine();
    spawn(&mut plain, dashed_ring(None));
    assert_eq!(extract(&mut plain).ui.len(), 2);
}

#[test]
fn a_dashed_rings_glow_rows_never_change_the_hit() {
    let mut engine = engine();
    let plain = dashed_ring(None);
    let glowing = dashed_ring(glow_of(20.0));
    let plain_id = spawn(&mut engine, plain.clone());
    let glowing_id = spawn(&mut engine, glowing.clone());
    let viewport = engine.render_size();
    let ps = viewport.1 as f32 / 1080.0;
    let centre = [viewport.0 as f32 * 0.5, viewport.1 as f32 * 0.5];
    let now = SimTime::from_ticks(0, TickRate::DEFAULT);
    let mut hits = 0;
    // Each outline's centreline and edges, the gap between them, and the glow-lit bands outside.
    for radius in [
        50.0f32, 58.0, 60.0, 62.0, 80.0, 90.0, 98.0, 100.0, 102.0, 110.0,
    ] {
        for edge in [-1.0f32, 0.0, 1.0] {
            for deg in 0..360 {
                let (sin, cos) = ludion_core::math::sin_cos((deg as f32).to_radians());
                let r = radius * ps + edge;
                let at = [centre[0] + r * cos, centre[1] + r * sin];
                let expected = ui_shape_hit(&plain, viewport, at);
                assert_eq!(ui_shape_hit(&glowing, viewport, at), expected, "{at:?}");
                assert_eq!(
                    ui_hit(engine.world(), glowing_id, viewport, at, now),
                    ui_hit(engine.world(), plain_id, viewport, at, now),
                    "{at:?}"
                );
                hits += usize::from(expected);
            }
        }
    }
    assert!(hits > 0);
}

// --- glow tweens (`Plan/ui-hud.md` decision 112) ---

fn glow_track(
    field: UiTweenField,
    from: &[f32],
    to: &[f32],
    ease: UiEase,
    repeat: UiTweenRepeat,
    duration: f32,
) -> UiTweenTrack {
    UiTweenTrack {
        field,
        from: from.to_vec(),
        to: to.to_vec(),
        start: 0,
        duration,
        ease,
        repeat,
        clock: UiClock::Real,
    }
}

fn tracks(tracks: Vec<UiTweenTrack>) -> UiTween {
    UiTween { tracks }
}

fn width_ramp() -> UiTween {
    track(UiTweenField::GlowWidth, &[0.0], &[20.0])
}

fn reported_unsupported(engine: &Engine) -> Vec<String> {
    engine
        .world()
        .resource::<ludion_engine::Diagnostics>()
        .map_or_else(Vec::new, |d| {
            d.reported(ludion_core::codes::code::UI_MOTION_UNSUPPORTED)
                .map(str::to_string)
                .collect()
        })
}

#[test]
fn a_glow_width_track_animates_the_width_on_a_circle_and_a_polygon() {
    let mut engine = engine();
    let circle = spawn(
        &mut engine,
        UiShape {
            glow: glow_of(4.0),
            ..disc(40.0, 0)
        },
    );
    let mut square = polygon(&SQUARE, 1);
    square.glow = glow_of(4.0);
    let square = spawn(&mut engine, square);
    for id in [circle, square] {
        engine.world_mut().insert(id, width_ramp()).unwrap();
    }
    step(&mut engine, 30);
    let ps = engine.render_size().1 as f32 / 1080.0;
    let scene = extract(&mut engine);
    let (soft, _) = soft_of(&scene);
    let [UiInstance::Polygon { soft: poly, .. }] = polygons(&scene)[..] else {
        panic!("one polygon");
    };
    for soft in [soft, *poly] {
        let width = soft.glow.expect("a glow").width_px;
        assert!((width - 10.0 * ps).abs() < 1e-3, "{width}");
    }
}

#[test]
fn a_glow_colour_track_replaces_the_colour_and_opacity_then_halves_its_alpha() {
    let mut engine = engine();
    let id = spawn(
        &mut engine,
        UiShape {
            glow: glow_of(30.0),
            ..disc(40.0, 0)
        },
    );
    let to = [0.0, 1.0, 0.0, 0.8];
    engine
        .world_mut()
        .insert(
            id,
            tracks(vec![
                glow_track(
                    UiTweenField::GlowColor,
                    &to,
                    &to,
                    UiEase::Linear,
                    UiTweenRepeat::Once,
                    1.0,
                ),
                glow_track(
                    UiTweenField::Opacity,
                    &[0.5],
                    &[0.5],
                    UiEase::Linear,
                    UiTweenRepeat::Once,
                    1.0,
                ),
            ]),
        )
        .unwrap();
    step(&mut engine, 30);
    let glow = soft_of(&extract(&mut engine)).0.glow.expect("a glow");
    assert_eq!(glow.color, [0.0, 1.0, 0.0, 0.4]);
}

#[test]
fn a_glow_width_track_without_a_glow_is_one_l2300_and_a_colour_track_still_applies() {
    let mut engine = engine();
    let id = spawn(&mut engine, disc(40.0, 0));
    let to = [0.0, 1.0, 0.0, 1.0];
    engine
        .world_mut()
        .insert(
            id,
            tracks(vec![
                glow_track(
                    UiTweenField::GlowWidth,
                    &[0.0],
                    &[20.0],
                    UiEase::Linear,
                    UiTweenRepeat::Once,
                    1.0,
                ),
                glow_track(
                    UiTweenField::Color,
                    &to,
                    &to,
                    UiEase::Linear,
                    UiTweenRepeat::Once,
                    1.0,
                ),
            ]),
        )
        .unwrap();
    step(&mut engine, 30);
    let (soft, fill) = soft_of(&extract(&mut engine));
    assert!(soft.glow.is_none());
    assert_eq!(fill, Some(to));
    extract(&mut engine);
    let reported = reported_unsupported(&engine);
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert!(reported[0].ends_with("/ui-tween-field"), "{}", reported[0]);
}

#[test]
fn a_negative_sampled_glow_width_draws_no_glow() {
    let mut engine = engine();
    let id = spawn(
        &mut engine,
        UiShape {
            glow: glow_of(4.0),
            ..disc(40.0, 0)
        },
    );
    let tween = tracks(vec![glow_track(
        UiTweenField::GlowWidth,
        &[20.0],
        &[0.0],
        UiEase::OutBack,
        UiTweenRepeat::Once,
        1.0,
    )]);
    engine.world_mut().insert(id, tween.clone()).unwrap();
    step(&mut engine, 45);
    let frame = engine.frame().as_u64();
    let sampled = ui_tween_sample(
        &tween,
        UiTweenField::GlowWidth,
        frame,
        frame,
        TickRate::DEFAULT,
    )
    .expect("the track is live")[0];
    assert!(sampled < 0.0, "the ease overshoots: {sampled}");
    assert!(soft_of(&extract(&mut engine)).0.glow.is_none());
}

#[test]
fn a_scale_tween_and_a_group_scale_double_a_tweened_glow_width() {
    let ps_of = |engine: &Engine| engine.render_size().1 as f32 / 1080.0;
    let tweened = |scale: Option<f32>, group_scale: Option<f32>| {
        let mut engine = engine();
        let mut shape = UiShape {
            glow: glow_of(4.0),
            ..disc(40.0, 0)
        };
        if let Some(k) = group_scale {
            let group = engine.world_mut().spawn_presentation();
            engine
                .world_mut()
                .insert(
                    group,
                    UiGroup {
                        size: [400.0, 400.0],
                        scale: k,
                        ..UiGroup::default()
                    },
                )
                .unwrap();
            shape.group = Some(group);
        }
        let id = spawn(&mut engine, shape);
        let mut list = vec![glow_track(
            UiTweenField::GlowWidth,
            &[10.0],
            &[10.0],
            UiEase::Linear,
            UiTweenRepeat::Once,
            1.0,
        )];
        if let Some(k) = scale {
            list.push(glow_track(
                UiTweenField::Scale,
                &[k],
                &[k],
                UiEase::Linear,
                UiTweenRepeat::Once,
                1.0,
            ));
        }
        engine.world_mut().insert(id, tracks(list)).unwrap();
        step(&mut engine, 10);
        let width = soft_of(&extract(&mut engine)).0.glow.unwrap().width_px;
        (width, ps_of(&engine))
    };
    let (base, ps) = tweened(None, None);
    assert!((base - 10.0 * ps).abs() < 1e-3, "{base}");
    let (by_tween, _) = tweened(Some(2.0), None);
    assert!((by_tween - 2.0 * base).abs() < 1e-3, "{by_tween}");
    let (by_group, _) = tweened(None, Some(2.0));
    assert!((by_group - 2.0 * base).abs() < 1e-3, "{by_group}");
}

#[test]
fn glow_tweens_extract_bit_identically_across_independent_engines_mid_ping_pong() {
    let build = || {
        let mut engine = engine();
        let id = spawn(
            &mut engine,
            UiShape {
                glow: glow_of(4.0),
                ..disc(40.0, 0)
            },
        );
        let mut square = polygon(&SQUARE, 1);
        square.glow = glow_of(4.0);
        let square = spawn(&mut engine, square);
        for id in [id, square] {
            engine
                .world_mut()
                .insert(
                    id,
                    tracks(vec![
                        glow_track(
                            UiTweenField::GlowWidth,
                            &[2.0],
                            &[30.0],
                            UiEase::OutBack,
                            UiTweenRepeat::PingPong,
                            0.4,
                        ),
                        glow_track(
                            UiTweenField::GlowColor,
                            &[1.0, 0.0, 0.0, 1.0],
                            &[0.0, 0.0, 1.0, 0.25],
                            UiEase::Smooth,
                            UiTweenRepeat::PingPong,
                            0.4,
                        ),
                        glow_track(
                            UiTweenField::Opacity,
                            &[1.0],
                            &[0.3],
                            UiEase::Linear,
                            UiTweenRepeat::Loop,
                            0.7,
                        ),
                    ]),
                )
                .unwrap();
        }
        engine
    };
    let (mut a, mut b) = (build(), build());
    for _ in 0..4 {
        step(&mut a, 13);
        step(&mut b, 13);
        let (sa, sb) = (extract(&mut a), extract(&mut b));
        assert!(!sa.ui.is_empty());
        assert_eq!(sa.ui, sb.ui);
    }
}
