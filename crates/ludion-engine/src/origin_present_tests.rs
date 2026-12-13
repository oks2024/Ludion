//! Between extraction and the picture, two ticks may have different render origins: blending, the
//! late latch, `render.bounds` and the frozen cull camera answer as if the origin had not moved.

use std::path::Path;

use serde_json::{Value, json};

use ludion_core::ids::EntityId;
use ludion_core::math::glam::{DVec3, Vec3};
use ludion_projectiles::ProjectileDesc;
use ludion_protocol::command::{CameraChoice, CullFrom, RenderBoundsParams, ViewPose};
use ludion_renderer::{BlendData, ProjectileItem, RenderScene, UiInstance, blend, latch_camera};

use crate::extract_origin_tests::{
    FAR, VIEWPORT, block_yaml, content_root, drive, entity_named, normalise_statics, scene, step,
    visuals,
};
use crate::{DebugCategories, Engine, ProjectileConfig, Projectiles};

/// How far the origin moves in one go.
const C: Vec3 = Vec3::new(1024.0, 0.0, 0.0);

/// 0.1 mm, or 0.1 px for screen rows.
const TOLERANCE_M: f64 = 1e-4;
const TOLERANCE_PX: f32 = 0.1;

/// One f32 step between 1024 and 2048 m, where a move of `C` puts this content, so particles off
/// the grid cannot agree more closely.
const STEP_AT_1KM: f32 = 1.0 / 8192.0;

/// Two such steps: the blend delta of a turning item rounds at the item's distance from the origin.
const CHAIN_AT_1KM: f32 = 2.0 * STEP_AT_1KM;

type Tick = (RenderScene, BlendData);

/// The colour `cull_marks` outlines a frozen camera's frustum in.
const FRUSTUM: [f32; 4] = [1.0, 0.85, 0.1, 1.0];

/// The 03a fixture moved by `t`, plus a moving root and a UI row anchored to it.
fn moving_scene(t: [f32; 3]) -> Value {
    let mut document = scene(t);
    let entities = document["entities"].as_array_mut().expect("a list");
    let runner = entities.len();
    entities.push(json!({"name": "runner", "components": {
        "Transform": {"translation": [t[0] - 2.0, t[1] + 1.0, t[2] - 3.0]},
        "Mesh": {"shape": "cube"},
    }}));
    entities.push(json!({"name": "tag", "components": {
        "UiRect": {"size": [16, 16]},
        "UiWorldAnchor": {"target": {"index": runner, "generation": 0}},
    }}));
    document
}

fn engine(root: &Path, document: &Value) -> Engine {
    let mut engine = Engine::builder()
        .components(crate::trail::register)
        .patterns()
        .projectiles(ProjectileConfig {
            capacity: 8,
            ..ProjectileConfig::default()
        })
        .projectile_visuals(visuals())
        .project_root(root)
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&block_yaml(document))
        .expect("the fixture loads");
    engine.set_render_size(VIEWPORT.0, VIEWPORT.1);
    engine
}

/// One tick in which the content moves. `turn` also turns the camera's root and the chain.
fn advance(engine: &mut Engine, turn: f32) {
    drive(engine, "cockpit", [0.25, 0.0, -0.25], turn);
    drive(engine, "rig", [0.0; 3], turn);
    for name in [
        "runner",
        "badge",
        "lamp",
        "sign",
        "stain",
        "marker",
        "radar-camera",
        "radar-only",
        "sparks",
        "volley",
        "pivot",
    ] {
        drive(engine, name, [0.25, 0.0, 0.0], 0.0);
    }
    step(engine);
}

/// The fixture moved by `t` after enough ticks for a trail, bullets and particles, then three
/// shots: a billboard, a cube and a turned cube.
fn warmed(root: &Path, t: [f32; 3]) -> Engine {
    let mut engine = engine(root, &moving_scene(t));
    for _ in 0..8 {
        advance(&mut engine, 5.0);
    }
    let pool = engine
        .world_mut()
        .resource_mut::<Projectiles>()
        .expect("the pool");
    let turned = [
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    ];
    for (tag, x, orientation) in [(0, -0.5, None), (1, 0.5, None), (1, 1.5, Some(turned))] {
        let at = [x + t[0], 1.5 + t[1], 2.0 + t[2]];
        // 0.125 m per tick: on the grid at every distance.
        let mut shot = ProjectileDesc::new(at, [0.0, 0.0, -7.5]);
        shot.tag = tag;
        if let Some(orientation) = orientation {
            shot.orientation = orientation;
        }
        pool.spawn(shot).expect("room in the pool");
    }
    advance(&mut engine, 5.0);
    engine
}

/// Extracts around `origin`, without the frozen probe world, which keeps its own origin.
fn grab(engine: &mut Engine, origin: Vec3) -> Tick {
    engine.set_render_origin(origin);
    let (mut scene, data) = engine.extract_present_scene().expect("extracts");
    scene.probe_world = None;
    if let Some(layered) = scene.layered.as_mut() {
        layered.scene.probe_world = None;
    }
    (scene, data)
}

fn between(prev: &Tick, next: &Tick, alpha: f32) -> RenderScene {
    blend(&prev.0, &prev.1, &next.0, &next.1, alpha)
}

/// `scene` without its origin, its UI rows and the payloads no position is in.
fn comparable(mut scene: RenderScene) -> String {
    normalise_statics(&mut scene);
    scene.origin = Vec3::ZERO;
    scene.ui = Vec::new();
    scene.textures = Default::default();
    scene.mesh_assets = Default::default();
    scene.prewarm = Default::default();
    scene.terrain = None;
    scene.voxel = None;
    // World space, so the translation stays in it (`origin_bake_tests`).
    for probe in &mut scene.probes {
        probe.world_position = probe.position;
    }
    scene.lut = None;
    let layered = scene
        .layered
        .take()
        .map(|layered| comparable(layered.scene));
    format!("{scene:?} {layered:?}")
}

/// The text of `value` split at its numbers: the text between them, and the numbers.
fn split(value: &str) -> (Vec<&str>, Vec<f64>) {
    let (mut words, mut numbers) = (Vec::new(), Vec::new());
    let bytes = value.as_bytes();
    let (mut from, mut at) = (0, 0);
    while at < bytes.len() {
        let starts = bytes[at].is_ascii_digit()
            && (at == 0 || !(bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_'));
        if !starts {
            at += 1;
            continue;
        }
        let begin = if at > 0 && bytes[at - 1] == b'-' {
            at - 1
        } else {
            at
        };
        while at < bytes.len()
            && (bytes[at].is_ascii_digit()
                || bytes[at] == b'.'
                || (bytes[at] == b'e' && bytes.get(at + 1).is_some_and(|c| *c != b' '))
                || (bytes[at] == b'-' && bytes[at - 1] == b'e'))
        {
            at += 1;
        }
        words.push(&value[from..begin]);
        numbers.push(value[begin..at].parse().expect("a number"));
        from = at;
    }
    words.push(&value[from..]);
    (words, numbers)
}

fn row(scene: &RenderScene) -> [f32; 2] {
    scene
        .ui
        .iter()
        .find_map(|row| match row {
            UiInstance::Rect { rect_px, .. } => Some([rect_px[0], rect_px[1]]),
            _ => None,
        })
        .expect("the anchored rect")
}

/// Checks the particles and the rotating chain's items to their bounds per component, then gives
/// `b` their positions, so that the rest is compared at its own bound.
fn level_off_grid(
    a: &RenderScene,
    b: &mut RenderScene,
    keys: &BlendData,
    chain: &[EntityId],
    case: &str,
) {
    let level = |got: Vec3, want: &mut Vec3, bound: f32, what: &str| {
        let off = (got - *want).abs().max_element();
        assert!(off <= bound, "{case}: {what} {got} != {want}");
        *want = got;
    };
    let in_chain = |key: &Option<EntityId>| key.is_some_and(|id| chain.contains(&id));
    assert_eq!(a.particles.len(), b.particles.len(), "{case}");
    for (got, want) in a.particles.iter().zip(&mut b.particles) {
        level(got.center, &mut want.center, STEP_AT_1KM, "particle");
    }
    let (shared, tail) = b.meshes.tail_mut();
    for (i, key) in keys.meshes.iter().enumerate() {
        if in_chain(key) {
            let want = &mut tail[i - shared].model;
            let mut position = want.w_axis.truncate();
            let got = a.meshes[i].model.w_axis.truncate();
            level(got, &mut position, CHAIN_AT_1KM, "mesh");
            want.w_axis = position.extend(want.w_axis.w);
        }
    }
    for (i, key) in keys.sprites.iter().enumerate() {
        if in_chain(key) {
            let want = &mut b.sprites[i].center;
            level(a.sprites[i].center, want, CHAIN_AT_1KM, "sprite");
        }
    }
    for (i, key) in keys.spot_lights.iter().enumerate() {
        if in_chain(key) {
            let want = &mut b.spot_lights[i].position;
            level(a.spot_lights[i].position, want, CHAIN_AT_1KM, "spot light");
        }
    }
    if let (Some(a), Some(b), Some(keys)) = (&a.layered, &mut b.layered, &keys.layered) {
        level_off_grid(&a.scene, &mut b.scene, keys, chain, case);
    }
}

/// Equal but for rounding: the particles within one f32 step and the rotating chain within two,
/// every other number within 0.1 mm, everything else the same.
fn assert_close(a: &RenderScene, b: &RenderScene, engine: &Engine, keys: &BlendData, case: &str) {
    let chain = ["arm", "head"].map(|name| entity_named(engine, name));
    let mut levelled = b.clone();
    level_off_grid(a, &mut levelled, keys, &chain, case);
    let b = &levelled;
    for (got, want) in row(a).into_iter().zip(row(b)) {
        assert!(
            (got - want).abs() <= TOLERANCE_PX,
            "{case}: UI {got} != {want}"
        );
    }
    let (a, b) = (comparable(a.clone()), comparable(b.clone()));
    let ((words_a, a), (words_b, b)) = (split(&a), split(&b));
    assert!(words_a == words_b, "{case}: the scenes differ in shape");
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert!(
            (x - y).abs() <= TOLERANCE_M,
            "{case}: {x} != {y} after {:?}",
            &words_a[i.saturating_sub(4)..=i]
        );
    }
}

fn keyed(keys: impl IntoIterator<Item = Option<EntityId>>, id: EntityId) -> usize {
    keys.into_iter()
        .position(|key| key == Some(id))
        .expect("the fixture keys it")
}

/// The bits of the positions on the 1/256 m grid: moving roots, the trail and the cube shot.
fn on_grid(
    engine: &Engine,
    scene: &RenderScene,
    data: &BlendData,
) -> Vec<(&'static str, Vec<u32>)> {
    let id = |name| entity_named(engine, name);
    let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
    let at = |v: Vec3| bits(&v.to_array());
    let mesh = keyed(data.meshes.iter().copied(), id("runner"));
    let sprite = keyed(data.sprites.iter().copied(), id("badge"));
    let light = keyed(data.lights.iter().copied(), id("lamp"));
    let text = keyed(data.texts.iter().copied(), id("sign"));
    let decal = keyed(data.decals.iter().copied(), id("stain"));
    let marker = keyed(data.ground_markers.iter().copied(), id("marker"));
    let strip = keyed(data.trails.iter().copied(), id("sword"));
    let shot = data
        .projectiles
        .iter()
        .find_map(|(_, item)| match item {
            ProjectileItem::Mesh(i) => Some(*i as usize),
            _ => None,
        })
        .expect("the cube shot");
    let head = scene.trails[strip].points[0];
    vec![
        ("mesh", at(scene.meshes[mesh].model.w_axis.truncate())),
        ("sprite", at(scene.sprites[sprite].center)),
        ("light", at(scene.lights[light].position)),
        ("text", at(scene.texts[text].position)),
        (
            "decal",
            at(scene.decals[decal].box_to_world.w_axis.truncate()),
        ),
        (
            "marker",
            at(scene.ground_markers[marker].model.w_axis.truncate()),
        ),
        ("trail tip", bits(&head.tip)),
        ("trail base", bits(&head.base)),
        ("shot", at(scene.meshes[shot].model.w_axis.truncate())),
    ]
}

/// The fixture holds what the blend moves: without these the comparisons would prove little.
fn assert_covers(tick: &Tick) {
    let (scene, data) = tick;
    let shots: Vec<_> = data.projectiles.iter().map(|(_, item)| *item).collect();
    assert!(
        shots.iter().any(|i| matches!(i, ProjectileItem::Mesh(_))),
        "{shots:?}"
    );
    assert!(
        shots.iter().any(|i| matches!(i, ProjectileItem::Posed(_))),
        "{shots:?}"
    );
    assert!(
        shots
            .iter()
            .any(|i| matches!(i, ProjectileItem::Particle(_))),
        "{shots:?}"
    );
    assert!(!data.particles.is_empty() && !data.bullets.is_empty());
    assert!(!data.trails.is_empty() && !data.ui_anchors.is_empty());
    assert!(data.camera.is_some() && data.views.iter().any(Option::is_some));
    assert!(data.layered.is_some() && scene.layered.is_some());
    assert!(
        scene
            .viewmodel
            .as_ref()
            .is_some_and(|vm| !vm.locals.is_empty())
    );
}

#[test]
fn moving_the_origin_between_two_ticks_blends_like_not_moving_it() {
    let root = content_root("present-move");
    for t in FAR {
        let mut engine = warmed(&root, t);
        let (here, there) = (Vec3::from(t), Vec3::from(t) + C);
        let before_move = grab(&mut engine, here);
        let kept = grab(&mut engine, there);
        advance(&mut engine, 5.0);
        let next = grab(&mut engine, there);
        assert_covers(&before_move);
        assert_covers(&next);
        let moved = between(&before_move, &next, 0.5);
        let still = between(&kept, &next, 0.5);
        assert_eq!(moved.origin, there);
        assert_close(&moved, &still, &engine, &next.1, &format!("at {t:?}"));
        assert_eq!(
            on_grid(&engine, &moved, &next.1),
            on_grid(&engine, &still, &next.1),
            "at {t:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_move_blends_the_same_far_from_the_world_origin() {
    let root = content_root("present-far");
    let mut near = warmed(&root, [0.0; 3]);
    let near_prev = grab(&mut near, C);
    advance(&mut near, 5.0);
    let near_next = grab(&mut near, C);
    for t in FAR {
        let mut far = warmed(&root, t);
        let far_prev = grab(&mut far, Vec3::from(t));
        advance(&mut far, 5.0);
        let far_next = grab(&mut far, Vec3::from(t) + C);
        for alpha in [0.25, 0.5] {
            let got = between(&far_prev, &far_next, alpha);
            let want = between(&near_prev, &near_next, alpha);
            assert_eq!(got.origin, Vec3::from(t) + C);
            let case = format!("at {t:?}, alpha {alpha}");
            assert_close(&got, &want, &far, &far_next.1, &case);
            assert_eq!(
                on_grid(&far, &got, &far_next.1),
                on_grid(&near, &want, &near_next.1),
                "at {t:?}, alpha {alpha}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn content_advances_evenly_through_a_move() {
    let root = content_root("present-sequence");
    let t = FAR[1];
    let here = Vec3::from(t);
    let mut engine = warmed(&root, t);
    // Each tick's extract around the origin that stays and around the one that moves half way.
    let mut ticks = Vec::new();
    for k in 0..8 {
        let origin = if k < 4 { here } else { here + C };
        ticks.push((grab(&mut engine, here), grab(&mut engine, origin)));
        advance(&mut engine, 0.0);
    }
    let runner = entity_named(&engine, "runner");
    let world = |scene: &RenderScene, data: &BlendData| {
        let mesh = keyed(data.meshes.iter().copied(), runner);
        let at = |p: Vec3| p.as_dvec3() + scene.origin.as_dvec3();
        [
            at(scene.meshes[mesh].model.w_axis.truncate()),
            at(scene.camera.position),
        ]
    };
    let mut samples: Vec<[DVec3; 2]> = Vec::new();
    for pair in ticks.windows(2) {
        let ((still_prev, prev), (still_next, next)) = (&pair[0], &pair[1]);
        for alpha in [0.0, 0.25, 0.5, 0.75] {
            let still = between(still_prev, still_next, alpha);
            let moved = between(prev, next, alpha);
            for (got, want) in row(&moved).into_iter().zip(row(&still)) {
                assert!((got - want).abs() <= TOLERANCE_PX, "UI {got} != {want}");
            }
            let got = world(&moved, &next.1);
            for (got, want) in got.iter().zip(world(&still, &still_next.1)) {
                assert!(got.distance(want) <= TOLERANCE_M, "{got} != {want}");
            }
            samples.push(got);
        }
    }
    for i in 0..2 {
        let first = samples[1][i] - samples[0][i];
        assert!(first.length() > 0.01, "it moves");
        for w in samples.windows(2) {
            let off = (w[1][i] - w[0][i] - first).length();
            assert!(off <= TOLERANCE_M, "item {i} steps by {off} m");
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A rig camera in `mode` holding a viewmodel, its target at `t`.
fn rig(t: [f32; 3], mode: &str) -> Value {
    json!({
        "format": 1,
        "seed": 1,
        "entities": [
            {"name": "camera", "components": {
                "Transform": {"translation": t},
                "Camera": {},
                "CameraRig": {
                    "target": {"index": 1, "generation": 0},
                    "rig": {"mode": {mode: {}}},
                    "trauma": 0.5,
                    "kick_deg": [0.5, -2.0, 1.0],
                },
            }},
            {"name": "hero", "components": {
                "Transform": {"translation": [t[0] + 1.0, t[1], t[2] - 2.0]},
            }},
            {"name": "gun", "presentation": true, "components": {
                "Parent": {"index": 0, "generation": 0},
                "Transform": {"translation": [0.25, -0.25, -0.75], "scale": [0.125, 0.125, 0.125]},
                "Viewmodel": {},
                "Mesh": {"shape": "cube"},
            }},
        ],
    })
}

#[test]
fn a_still_latch_is_the_extracted_camera_around_a_far_origin() {
    let root = content_root("present-latch");
    for (mode, t) in [
        ("first_person", FAR[0]),
        ("chase", FAR[0]),
        ("first_person", FAR[1]),
        ("chase", FAR[1]),
    ] {
        let mut engine = engine(&root, &rig(t, mode));
        for _ in 0..3 {
            engine.advance_live();
        }
        let tick = grab(&mut engine, Vec3::from(t));
        let camera = tick.1.camera.expect("a camera");
        let latch = engine.present_camera_latch().expect("a rig");
        assert_eq!(latch.resolve([0.0; 2]), Some(camera), "{mode} at {t:?}");
        assert!(camera.model.w_axis.truncate().length() < 100.0, "relative");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_latched_frame_across_a_move_keeps_the_viewmodel_on_the_camera() {
    let root = content_root("present-viewmodel");
    let t = FAR[1];
    let (here, there) = (Vec3::from(t), Vec3::from(t) + C);
    let mut engine = engine(&root, &rig(t, "first_person"));
    for _ in 0..3 {
        engine.advance_live();
    }
    let before_move = grab(&mut engine, here);
    let kept = grab(&mut engine, there);
    drive(&mut engine, "hero", [0.25, 0.0, 0.25], 0.0);
    engine.advance_live();
    let next = grab(&mut engine, there);
    let latch = engine.present_camera_latch().expect("a rig");
    let tick = next.1.camera.expect("a camera");
    let latched = latch.resolve([20.0, 5.0]).expect("resolves");
    let [moved, still] = [&before_move, &kept].map(|prev| {
        let mut out = between(prev, &next, 0.5);
        latch_camera(&mut out, &tick, &latched);
        out
    });
    let viewmodel = moved.viewmodel.as_ref().expect("the gun");
    assert!(!viewmodel.locals.is_empty());
    for local in &viewmodel.locals {
        let seen = moved.camera.view * moved.meshes[local.mesh as usize].model;
        assert!(
            seen.abs_diff_eq(local.model, 5e-4),
            "{seen} != {}",
            local.model
        );
    }
    for (a, b) in [
        (moved.camera.position, still.camera.position),
        (
            moved.meshes[viewmodel.locals[0].mesh as usize]
                .model
                .w_axis
                .truncate(),
            still.meshes[viewmodel.locals[0].mesh as usize]
                .model
                .w_axis
                .truncate(),
        ),
    ] {
        assert!(a.distance(b) <= TOLERANCE_M as f32, "{a} != {b}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn bounds_around_a_far_origin_are_the_originals_moved() {
    let root = content_root("present-bounds");
    let queries = [
        (CameraChoice::Scene, None),
        (CameraChoice::View, None),
        (CameraChoice::Scene, Some("radar".to_string())),
    ];
    let ask = |t: [f32; 3], origin: Vec3, camera: CameraChoice, view: &Option<String>| {
        let mut engine = engine(&root, &moving_scene(t));
        engine.set_view_override(Some(ViewPose {
            translation: [t[0], t[1] + 10.0, t[2] + 10.0],
            rotation: [-45.0, 0.0, 0.0],
            fov_y_deg: None,
        }));
        engine.set_render_origin(origin);
        let params = RenderBoundsParams {
            camera,
            view: view.clone(),
        };
        engine.render_bounds(&params).expect("bounds").1
    };
    for (camera, view) in &queries {
        let still = ask([0.0; 3], Vec3::ZERO, *camera, view);
        assert!(still.iter().any(|e| e.screen_rect.is_some()));
        for t in FAR {
            let moved = ask(t, Vec3::from(t), *camera, view);
            assert_eq!(moved.len(), still.len());
            for (got, want) in moved.iter().zip(&still) {
                let case = format!("{camera:?} {view:?} at {t:?}: {:?}", want.entity);
                assert_eq!(got.screen_rect, want.screen_rect, "{case}");
                assert_eq!(got.on_screen, want.on_screen, "{case}");
                let plus_t = |v: [f32; 3]| [0, 1, 2].map(|i| v[i] + t[i]);
                assert_eq!(got.world_aabb.min, plus_t(want.world_aabb.min), "{case}");
                assert_eq!(got.world_aabb.max, plus_t(want.world_aabb.max), "{case}");
            }
        }
        let far = ask(FAR[1], Vec3::ZERO, *camera, view);
        assert!(
            far.iter()
                .zip(&still)
                .any(|(a, b)| a.screen_rect != b.screen_rect),
            "{camera:?} {view:?}: the rects do not depend on the origin"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_frozen_cull_camera_keeps_its_world_frustum_when_the_origin_moves() {
    let root = content_root("present-cull");
    let here = Vec3::from(FAR[1]);
    let mut engine = engine(&root, &moving_scene(FAR[1]));
    step(&mut engine);
    engine.set_debug_draw(DebugCategories::parse("cull"));
    engine.set_render_origin(here);
    engine.set_cull_from(CullFrom::Frozen).expect("captures");
    // The box marks, the camera frustum's near-plane outline, fixed world points seen through
    // that frustum and the camera's position, all back in world space. The frustum's other edges
    // end on a far corner and are left out: `cull_marks` draws those corners through an f32 inverse
    // of the view-projection, which is off by metres without any move.
    let marks = |tick: &Tick| {
        let origin = tick.0.origin.as_dvec3();
        let at = |p: [f32; 3]| Vec3::from(p).as_dvec3() + origin;
        let camera = tick.0.cull_camera.expect("frozen");
        let eye = camera.position.as_dvec3() + origin;
        // A near corner is within a metre of the eye; a far one is at the far plane.
        let near = |p: [f32; 3]| at(p).distance(eye) < 1.0;
        let (frustum, mut lines): (Vec<_>, Vec<_>) = tick
            .0
            .debug_lines
            .iter()
            .copied()
            .partition(|line| line.color == FRUSTUM);
        assert_eq!(frustum.len(), 12, "a frustum");
        let outline: Vec<_> = frustum
            .into_iter()
            .filter(|line| near(line.a) && near(line.b))
            .collect();
        assert_eq!(outline.len(), 4, "the near plane");
        assert!(!lines.is_empty(), "box marks");
        lines.extend(outline);
        let lines: Vec<_> = lines
            .into_iter()
            .map(|line| (at(line.a), at(line.b), line.color))
            .collect();
        let view_proj = camera.projection * camera.view;
        let probes = [[-5.0, 0.0, -10.0], [5.0, 2.0, -30.0], [0.0, 1.0, 0.0]].map(|p| {
            let world = here.as_dvec3() + DVec3::from_array(p);
            let clip = view_proj * (world - origin).as_vec3().extend(1.0);
            clip.truncate() / clip.w
        });
        (lines, probes, eye)
    };
    let before = marks(&grab(&mut engine, here));
    let after = marks(&grab(&mut engine, here + C));
    assert_eq!(before.0.len(), after.0.len());
    for (a, b) in before.0.iter().zip(&after.0) {
        assert_eq!(a.2, b.2, "the same verdict");
        assert!(
            a.0.distance(b.0) <= 1e-3 && a.1.distance(b.1) <= 1e-3,
            "{a:?} != {b:?}"
        );
    }
    assert!(before.2.distance(after.2) <= 1e-3);
    // Normalised device coordinates: measured 3e-6.
    for (a, b) in before.1.into_iter().zip(after.1) {
        assert!(a.distance(b) <= 1e-5, "{a} != {b}");
    }
    let _ = std::fs::remove_dir_all(&root);
}
