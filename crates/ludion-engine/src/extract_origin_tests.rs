//! A scene extracted around an origin is the scene extracted at the world origin, moved: translate
//! the whole world by `T`, extract with origin `T`, and every list matches bit for bit.
//!
//! [`classify`] destructures [`RenderScene`] and its items without `..`, so a new field stops this
//! module compiling until it is called a position or given a reason not to be one.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use ludion_assets::AssetRoot;
use ludion_core::ids::EntityId;
use ludion_core::math::glam::Vec3;
use ludion_core::time::{FrameIndex, SimTime, TickRate};
use ludion_projectiles::ProjectileDesc;
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_renderer::{
    BlendedMesh, CloudData, DebugSegment, DecalInstance, DropShadowInstance, EnvironmentData,
    FrameSize, GiData, GiLightPoses, GroundMarkerInstance, LayeredSource, MeshInstance,
    ParticleInstance, PointLightData, PostData, ProbeData, ProbeWorld, RainData, RenderCamera,
    RenderScene, RenderViewData, Renderer, ScreenEffectData, SpotLightData, SpriteInstance,
    StaticRange, SunData, TextRun, TrailPoint, TrailStrip, ViewmodelData, ViewmodelLocal,
    ViewmodelParticle, WorldVoxelGrid,
};

use crate::asset_cache::AssetCache;
use crate::components::Transform;
use crate::projectile_draw::ProjectileDraw;
use crate::static_scene::StaticScene;
use crate::{
    Engine, ProjectileConfig, ProjectileLook, ProjectileVisual, ProjectileVisuals, Projectiles,
};

pub(crate) const VIEWPORT: (u32, u32) = (320, 180);

/// The two distances, on the 1/256 m grid every coordinate of the fixture is on, so that adding one
/// to a coordinate is exact.
pub(crate) const FAR: [[f32; 3]; 2] = [
    [10_240.0, 1_024.0, -10_240.0],
    [51_200.0, 1_024.0, -51_200.0],
];

/// A copy of the gallery's content plus the pattern document, unique to this process and `tag`.
pub(crate) fn content_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-origin-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let gallery = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery");
    copy_tree(&gallery, &dir);
    std::fs::create_dir_all(dir.join("patterns")).unwrap();
    std::fs::write(dir.join("patterns/ring.yaml"), block_yaml(&pattern())).unwrap();
    dir
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if ["goldens", "target", ".ludion"]
            .iter()
            .any(|skip| name == *skip)
        {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &to.join(&name));
        } else {
            std::fs::copy(entry.path(), to.join(&name)).unwrap();
        }
    }
}

/// `value` as block-style YAML: scene files refuse flow collections.
pub(crate) fn block_yaml(value: &Value) -> String {
    fn nested(value: &Value) -> bool {
        match value {
            Value::Object(map) => !map.is_empty(),
            Value::Array(items) => !items.is_empty(),
            _ => false,
        }
    }
    fn emit(value: &Value, indent: usize, out: &mut String) {
        let entries: Vec<(String, &Value)> = match value {
            Value::Object(map) => map.iter().map(|(k, v)| (format!("{k}:"), v)).collect(),
            Value::Array(items) => items.iter().map(|v| ("-".to_string(), v)).collect(),
            _ => unreachable!("a document is a collection"),
        };
        for (head, value) in entries {
            out.push_str(&" ".repeat(indent));
            out.push_str(&head);
            if nested(value) {
                out.push('\n');
                emit(value, indent + 2, out);
            } else {
                out.push_str(&format!(" {value}\n"));
            }
        }
    }
    let mut out = String::new();
    emit(value, 0, &mut out);
    out
}

fn pattern() -> Value {
    json!({
        "format": 1,
        "kind": "pattern",
        "bullets": {"pellet": {
            "atlas": "sprites/gallery.atlas.yaml",
            "frame": "ship/idle",
            "size": [0.25, 0.25],
            "life": 600,
            "hit_radius": 0.1,
        }},
        "timeline": [
            {"at": 0, "every": 6, "shape": "ring", "bullet": "pellet", "count": 6, "speed": 2.0},
        ],
    })
}

/// The fixture scene moved by `t`: every root and every absolute world value.
///
/// Entity indices are the list's order; `Parent` and entity references use them.
#[allow(clippy::too_many_lines)]
pub(crate) fn scene(t: [f32; 3]) -> Value {
    // A world point, and a world height.
    let p = |x: f32, y: f32, z: f32| json!([x + t[0], y + t[1], z + t[2]]);
    let h = |y: f32| y + t[1];
    let of = |index: u32| json!({"index": index, "generation": 0});
    let at = |x: f32, y: f32, z: f32| json!({"translation": p(x, y, z)});
    let entity = |name: &str, components: Value| json!({"name": name, "components": components});
    let cube = json!({"shape": "cube"});
    let puppet = "voxels/humanoid-grounded.assembly.yaml";

    let entities = vec![
        // 0: the cockpit, a rotated root the camera rides.
        entity(
            "cockpit",
            json!({"Transform": {"translation": p(0.0, 3.0, 8.0), "rotation": [0.0, 10.0, 0.0]}}),
        ),
        // 1
        entity(
            "camera",
            json!({
                "Parent": of(0),
                "Transform": {"translation": [0.0, 0.5, 0.0], "rotation": [-14.0, 0.0, 0.0]},
                "Camera": {},
                // What makes this the viewmodel's camera; a parented rig is refused and writes
                // nothing, so the cockpit still carries it.
                "CameraRig": {"target": of(2), "rig": {"mode": {"first_person": {}}}},
            }),
        ),
        // 2
        entity("hero", json!({"Transform": at(0.0, 0.0, 0.0)})),
        // 3
        entity(
            "sun",
            json!({
                "Transform": at(4.0, 8.0, 4.0),
                "DirectionalLight": {"direction": [0.5, -1.0, -0.5]},
            }),
        ),
        // 4
        entity(
            "sky",
            // The cloud field is anchored to the world: translating the world translates it too.
            json!({"Environment": {"clouds": {"altitude": h(280.0), "offset": [t[0], t[2]]}}}),
        ),
        // 5
        entity(
            "post",
            json!({"PostProcess": {
                "fog_density": 0.01, "fog_height": h(3.5), "fog_height_falloff": 0.25,
            }}),
        ),
        // 6
        entity(
            "lamp",
            json!({
                "Transform": at(1.0, 3.0, 1.0),
                "PointLight": {"intensity": 3.0, "range": 12.0, "cast_shadows": true},
            }),
        ),
        // 7, 8, 9: three rotated levels ending in a spot light.
        entity(
            "rig",
            json!({"Transform": {"translation": p(-3.0, 1.0, 0.0), "rotation": [0.0, 30.0, 0.0]}}),
        ),
        entity(
            "arm",
            json!({
                "Parent": of(7),
                "Transform": {"translation": [1.0, 0.5, 0.0], "rotation": [0.0, 0.0, 25.0]},
                "Mesh": cube,
            }),
        ),
        entity(
            "head",
            json!({
                "Parent": of(8),
                "Transform": {"translation": [0.5, 0.25, 0.75], "rotation": [15.0, 40.0, 0.0]},
                "SpotLight": {"intensity": 4.0, "range": 8.0, "direction": [0.0, -1.0, 0.0]},
                "Mesh": cube,
                "Sprite": {},
            }),
        ),
        // 10
        entity(
            "floor",
            json!({
                "Transform": {"translation": p(0.0, -0.5, 0.0), "scale": [20.0, 1.0, 20.0]},
                "Mesh": cube,
                "Collider": {"shape": {"box": {"half_extents": [10.0, 0.5, 10.0]}}, "body": "static"},
            }),
        ),
        // 11
        entity(
            "static-crate",
            json!({"Transform": at(3.0, 0.5, -2.0), "Mesh": cube, "Static": {}}),
        ),
        // 12
        entity(
            "pillar",
            json!({
                "Transform": at(2.0, 1.5, -5.0),
                "Mesh": cube,
                "Collider": {
                    "shape": {"box": {"half_extents": [0.5, 1.5, 0.5]}},
                    "body": "static",
                    "layer": "sight_blocker",
                },
            }),
        ),
        // 13
        entity(
            "marker",
            json!({
                "Transform": at(0.0, 0.125, -3.0),
                "GroundMarker": {"shape": {"type": "disc", "radius": 4.0}},
                "GroundMarkerClip": {"bins": 16, "layers": ["sight_blocker"]},
            }),
        ),
        // 14: a voxel assembly aimed at a point and at an entity.
        entity(
            "puppet",
            json!({
                "Transform": {"translation": p(1.5, 1.5, -1.0), "scale": [0.125, 0.125, 0.125]},
                "Mesh": {"shape": {"assembly": puppet}},
                "IkTargets": {"targets": {
                    "foot_l": {"point": p(1.25, 0.25, -1.0), "weight": 1.0},
                    "foot_r": {"entity": of(2), "offset": [1.0, 0.5, -0.5], "weight": 1.0},
                }},
            }),
        ),
        // 15: the same assembly left to its ground casts.
        entity(
            "walker",
            json!({
                "Transform": {"translation": p(-1.0, 0.125, 1.0), "scale": [0.125, 0.125, 0.125]},
                "Mesh": {"shape": {"assembly": puppet}},
            }),
        ),
        // 16: a part socket on the assembly.
        entity(
            "flashlight",
            json!({
                "Parent": of(14),
                "Transform": {"translation": [0.0, 4.0, 0.0]},
                "ParentJoint": {"joint": "head"},
                "Mesh": cube,
            }),
        ),
        // 17: a skinned mesh, one foot at a point and one at an entity.
        entity(
            "skin",
            json!({
                "Transform": at(-1.5, 0.0, -1.0),
                "Mesh": {"shape": {"assembly": "characters/mannequin-feet.assembly.yaml"}},
                "IkTargets": {"targets": {
                    "leg_l": {"point": p(-1.75, 0.25, -1.0), "weight": 1.0},
                    "leg_r": {"entity": of(2), "offset": [-1.5, 0.25, -1.0], "weight": 1.0},
                }},
            }),
        ),
        // 18
        entity(
            "badge",
            json!({
                "Transform": at(0.0, 3.0, -4.0),
                "Sprite": {"atlas": "sprites/gallery.atlas.yaml", "frame": "ship/idle"},
            }),
        ),
        // 19
        entity(
            "tiles",
            json!({
                "Transform": at(-4.0, 2.0, -5.0),
                "Tilemap": {
                    "cell_size": 0.5,
                    "legend": {"s": {"color": [1.0, 0.5, 0.25, 1.0]}},
                    "rows": ["ss", "ss"],
                },
            }),
        ),
        // 20
        entity(
            "sign",
            json!({"Transform": at(0.0, 4.0, -5.0), "Text": {"text": "AB", "size": 0.5}}),
        ),
        // 21
        entity(
            "stain",
            json!({"Transform": at(0.0, 0.0, -1.0), "Decal": {}}),
        ),
        // 22
        entity(
            "blob",
            json!({
                "Parent": of(7),
                "Transform": {"translation": [0.0, 1.0, 1.0]},
                "DropShadow": {"shape": {"type": "disc", "radius": 0.5}},
            }),
        ),
        // 23
        entity(
            "sparks",
            json!({
                "Transform": at(2.0, 2.0, 0.0),
                "ParticleEmitter": {
                    "rate": 240.0, "life": [1.0, 2.0], "spread_deg": 180.0, "floor": h(2.0),
                },
            }),
        ),
        // 24..27: a trail on a pivot with two socket children.
        entity("pivot", json!({"Transform": at(-2.0, 1.0, 2.0)})),
        entity(
            "sword",
            json!({
                "Parent": of(24),
                "Transform": {"translation": [0.0, 0.0, -0.75]},
                "Mesh": cube,
                "Trail": {"tip": of(26), "base": of(27), "life": 1.0},
            }),
        ),
        entity(
            "tip",
            json!({"Parent": of(24), "Transform": {"translation": [0.0, 0.0, -1.25]}}),
        ),
        entity(
            "base",
            json!({"Parent": of(24), "Transform": {"translation": [0.0, 0.0, -0.25]}}),
        ),
        // 28
        entity(
            "volley",
            json!({
                "Transform": at(0.0, 1.0, -2.0),
                "Volley": {
                    "pattern": "patterns/ring.yaml", "bullet": "pellet", "count": 4,
                    "speed": [1.0, 1.0],
                },
            }),
        ),
        // 29
        entity(
            "probe",
            json!({"Transform": at(0.0, 1.0, 0.0), "ReflectionProbe": {}}),
        ),
        // 30
        entity(
            "ground",
            json!({
                "Transform": at(0.0, -64.0, 0.0),
                "Terrain": {"source": "terrain/valley.terrain.yaml"},
            }),
        ),
        // 31
        entity(
            "faded",
            json!({
                "Transform": at(4.0, 1.0, -1.0),
                "Mesh": cube,
                "Fade": {"fade": 0.5, "height_min": h(1.0)},
            }),
        ),
        // 32
        entity(
            "glass",
            json!({"Transform": at(-4.0, 1.0, -1.0), "Mesh": {"shape": "cube", "blend": "alpha"}}),
        ),
        // 33
        entity(
            "ghost",
            json!({"Transform": at(4.0, 1.0, -3.0), "Mesh": cube, "OccludedSilhouette": {}}),
        ),
        // 34
        entity(
            "radar-camera",
            json!({
                "Transform": {"translation": p(0.0, 20.0, 0.0), "rotation": [-90.0, 0.0, 0.0]},
                "Camera": {},
                "RenderView": {"name": "radar", "size": [128, 128], "layers": ["default", "radar"]},
            }),
        ),
        // 35
        entity(
            "radar-only",
            json!({
                "Transform": at(1.0, 1.0, 1.0),
                "Mesh": cube,
                "RenderLayers": {"layers": ["radar"]},
            }),
        ),
        // 36: the viewmodel, which also names the projectiles' muzzle.
        json!({"name": "muzzle", "presentation": true, "components": {
            "Parent": of(1),
            "Transform": {"translation": [0.25, -0.25, -0.75], "scale": [0.125, 0.125, 0.125]},
            "Viewmodel": {},
            "Mesh": cube,
            "ParticleEmitter": {"rate": 60.0, "life": [1.0, 2.0]},
        }}),
        // 37
        json!({"name": "kick", "presentation": true, "components": {
            "CameraOffset": {"translation": [0.25, 0.0, 0.0]},
        }}),
    ];
    json!({
        "format": 1,
        "seed": 1,
        "physics": {
            "space": "free",
            "layers": [{"name": "sight_blocker"}],
            "surfaces": ["grass", "rock", "sand"],
        },
        "entities": entities,
    })
}

/// An engine holding the fixture moved by `t`.
fn engine(root: &Path, t: [f32; 3]) -> Engine {
    let mut engine = Engine::builder()
        .components(crate::trail::register)
        .patterns()
        .projectiles(ProjectileConfig {
            capacity: 8,
            ..ProjectileConfig::default()
        })
        .project_root(root)
        .build()
        .expect("boots");
    engine
        .load_inline_scene(&block_yaml(&scene(t)))
        .expect("the fixture loads");
    engine
}

pub(crate) fn entity_named(engine: &Engine, name: &str) -> EntityId {
    let world = engine.world();
    world
        .entities()
        .find(|&id| {
            world
                .get::<crate::components::Name>(id)
                .ok()
                .flatten()
                .is_some_and(|n| n.0 == name)
        })
        .expect("the fixture names it")
}

/// Moves a root by a grid step and turns it.
pub(crate) fn drive(engine: &mut Engine, name: &str, step: [f32; 3], turn: f32) {
    let id = entity_named(engine, name);
    let transform = engine
        .world_mut()
        .get_mut::<Transform>(id)
        .unwrap()
        .expect("it has a Transform");
    for (value, step) in transform.translation.iter_mut().zip(step) {
        *value += step;
    }
    transform.rotation[1] += turn;
}

pub(crate) fn step(engine: &mut Engine) {
    engine
        .execute(Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        }))
        .expect("the sim steps");
}

fn fire(engine: &mut Engine, t: [f32; 3]) {
    let pool = engine
        .world_mut()
        .resource_mut::<Projectiles>()
        .expect("the pool");
    for (tag, x) in [(0, -0.5), (1, 0.5)] {
        let at = [x + t[0], 1.5 + t[1], 2.0 + t[2]];
        let mut shot = ProjectileDesc::new(at, [0.0, 0.0, -8.0]);
        shot.tag = tag;
        pool.spawn(shot).expect("room in the pool");
    }
}

pub(crate) fn visuals() -> ProjectileVisuals {
    ProjectileVisuals {
        muzzle: Some("muzzle".to_string()),
        fallback: ProjectileVisual {
            look: ProjectileLook::Billboard { softness: 0.5 },
            from_muzzle: true,
            ..ProjectileVisual::default()
        },
        tags: std::iter::once((
            1,
            ProjectileVisual {
                look: ProjectileLook::Cube,
                ..ProjectileVisual::default()
            },
        ))
        .collect(),
        ..ProjectileVisuals::default()
    }
}

pub(crate) struct Host {
    root: PathBuf,
    cache: AssetCache,
    projectiles: ProjectileDraw,
}

impl Host {
    #[allow(clippy::field_reassign_with_default)] // the convergence state is private
    pub(crate) fn new(root: &Path) -> Self {
        let mut projectiles = ProjectileDraw::default();
        projectiles.visuals = visuals();
        Self {
            root: root.to_path_buf(),
            cache: AssetCache::new(),
            projectiles,
        }
    }

    /// Extracts around `origin`, then adds what a host adds after the extract.
    pub(crate) fn extract(
        &mut self,
        engine: &Engine,
        origin: Vec3,
        statics: Option<(&mut StaticScene, crate::static_scene::Feed)>,
    ) -> RenderScene {
        let world = engine.world();
        let now = SimTime::from_ticks(engine.frame().as_u64(), TickRate::DEFAULT);
        let mut degraded = Vec::new();
        let mut scene = crate::extract::extract_through_blend(
            world,
            VIEWPORT,
            AssetRoot::content(&self.root),
            &mut self.cache,
            now,
            1.0,
            None,
            origin,
            &mut degraded,
            None,
            Some(&mut self.projectiles),
            statics,
        )
        .expect("the fixture extracts");
        assert!(degraded.is_empty(), "{degraded:?}");
        scene.debug_lines = crate::debug_draw::segments(
            world,
            &crate::debug_draw::DebugCategories::parse("colliders"),
            scene.origin,
        );
        scene.cull_camera = crate::extract::stream_camera(world, VIEWPORT, None, scene.origin).ok();
        scene
    }
}

/// The two ticks of the fixture moved by `t`, extracted around `t`.
fn two_ticks(root: &Path, t: [f32; 3]) -> [RenderScene; 2] {
    let mut engine = engine(root, t);
    let mut host = Host::new(root);
    for _ in 0..3 {
        drive(&mut engine, "pivot", [0.25, 0.0, 0.0], 0.0);
        step(&mut engine);
    }
    let first = host.extract(&engine, Vec3::from(t), None);
    drive(&mut engine, "cockpit", [0.25, 0.0, -0.25], 5.0);
    drive(&mut engine, "pivot", [0.25, 0.0, 0.0], 0.0);
    step(&mut engine);
    fire(&mut engine, t);
    let second = host.extract(&engine, Vec3::from(t), None);
    [first, second]
}

/// Records every position `scene` carries under its class. Every field is named: a position is
/// recorded when the list holds one, anything else says why it is not a position.
#[allow(clippy::too_many_lines)]
fn classify(scene: &RenderScene, seen: &mut BTreeSet<&'static str>) {
    let mut see = |present: bool, class: &'static str| {
        if present {
            seen.insert(class);
        }
    };
    let RenderScene {
        origin: _, // the carrier itself
        camera,
        cull_camera,
        lod: _,     // tuning
        ambient: _, // a colour
        background: _,
        unlit: _,
        textures: _,    // pixels
        mesh_assets: _, // model space
        prewarm: _,     // model space, never drawn
        statics,        // counts and a content key of the prefix of `meshes`
        meshes,
        blended,
        sprites,
        ground_markers,
        ground_marker_profiles, // distances from a marker's apex
        silhouettes: _,         // indices into `meshes`
        drop_shadows,
        decals,
        surface_ribbons: _, // the extract lists none
        debug_lines,
        debug_view: _,
        particles,
        trails,
        lights,
        spot_lights,
        probes,
        probe_world: _, // a whole scene around its own origin
        sun,
        environment,
        post,
        lut: _,
        texts,
        ui: _, // screen pixels; a world anchor is projected at extract
        voxel,
        terrain,
        gi,
        gi_lights,
        bone_palette: _, // model space
        viewmodel,
        views,
        rain,
        clouds,
        stars: _,      // directions only
        nebula: _,     // directions only
        sky_bodies: _, // directions only
        sky: _,        // a mode
        layered,
        screen_effects,
        motion: _, // steps, not positions
    } = scene;

    for EnvironmentData {
        sky_zenith: _, // colours
        sky_horizon: _,
        sky_ground: _,
        sun_disc_size: _, // degrees
        sun_disc_intensity: _,
        ambient: _,
        ibl_intensity: _,
    } in environment.iter()
    {}
    // What GI bakes is in world space whatever the origin (`origin_bake_tests`): nothing to see.
    let GiLightPoses {
        points: _,          // world space
        spots: _,           // world space
        spot_directions: _, // directions
    } = gi_lights;
    for GiData {
        probe_spacing: _,
        normal_bias: _, // an offset along the surface normal
        sky_visibility: _,
        bounce: _,
        count: _,
        origin: _, // world space
        span: _,   // an extent
    } in gi.iter()
    {}
    for grid in voxel.iter() {
        let WorldVoxelGrid {
            origin: _, // world space
            cell_size: _,
            extent: _, // in cells
            occupancy: _,
            albedo: _,
            emissive: _,
            hash: _,
        } = &**grid;
    }
    for RainData {
        radius: _, // around the camera
        height: _, // relative to the camera
        cell: _,
        fall_speed: _,
        wind: _, // a velocity
        gust: _,
        drop_width: _,
        streak: _,
        color: _,
        lit: _,
        medium: _,
        occlusion: _,
        wetness: _,
        ripples: _,
        splash_rate: _,
        shadowed: _,
        backlight: _,
        seed: _,
        time_s: _,
        per_tile: _,
    } in rain.iter()
    {}
    let effect_of = |effect: &ScreenEffectData| {
        let ScreenEffectData {
            rect_px: _, // output pixels
            ui_start: _,
            time_s: _,
            frame: _,
            seed: _,
            scanlines: _,
            mask_strength: _,
            curvature: _,
            glow: _,
            chroma_bleed: _,
            noise: _,
            tracking: _,
            roll: _,
            jitter: _,
            flicker: _,
            sweep: _,
            sweep_period: _,
            scanline_count: _,
            posterize: _,
            mask: _,
            phosphor: _,
            interlace: _,
        } = effect;
    };
    screen_effects.iter().for_each(effect_of);

    let camera_of = |camera: &RenderCamera| {
        let RenderCamera {
            view: _,       // world to camera: holds the position
            projection: _, // lens
            position: _,
        } = camera;
    };
    camera_of(camera);
    see(true, "camera");
    see(cull_camera.is_some(), "cull camera");
    cull_camera.iter().for_each(camera_of);
    see(statics.count > 0, "static meshes");

    let mesh_of = |mesh: &MeshInstance| {
        let MeshInstance {
            shape: _,
            model: _, // position
            normal_matrix: _,
            color: _,
            material: _,
            use_vertex_material: _,
            fade: _,
            fade_height_min: _, // height
            flash: _,
            flash_color: _,
            wrap: _,
            scatter_color: _,
            bone_offset: _,
            cast_shadows: _,
            rain_occluder: _,
            viewmodel: _,
            rim: _,
            medium: _,
            porosity: _,
            coat: _,
        } = mesh;
    };
    see(!meshes.is_empty(), "meshes");
    see(
        meshes.iter().any(|m| m.fade_height_min > -f32::MAX),
        "fade height",
    );
    meshes.iter().for_each(mesh_of);
    see(!blended.is_empty(), "blended");
    for BlendedMesh {
        instance,
        mode: _,
        lit: _,
        nearest: _,
        group: _,
    } in blended
    {
        mesh_of(instance);
    }
    see(!sprites.is_empty(), "sprites");
    for SpriteInstance {
        center: _, // position
        right: _,
        up: _,
        color: _,
        texture: _,
        uv: _,
        lit: _,
        cloud_per_pixel: _,
        layer: _,
        additive: _,
        flash: _,
        flash_color: _,
        uv_repeat: _,
        uv_offset: _,
        medium: _,
    } in sprites
    {}
    see(!ground_markers.is_empty(), "ground markers");
    see(!ground_marker_profiles.is_empty(), "clipped marker");
    for GroundMarkerInstance {
        shape: _,
        model: _, // position
        color: _,
        inner_color: _,
        style: _,
        flicker_seed: _,
        clip: _,
        layer: _,
    } in ground_markers
    {}
    see(!drop_shadows.is_empty(), "drop shadows");
    for DropShadowInstance {
        shape: _,
        anchor: _, // position
        yaw: _,
        opacity: _,
        softness: _,
        max_distance: _,
        fade_distance: _,
        exclude: _,
    } in drop_shadows
    {}
    see(!decals.is_empty(), "decals");
    for DecalInstance {
        box_to_world: _, // position
        world_to_box: _, // position
        blend: _,
        color: _,
        opacity: _,
        roughness: _,
        metallic: _,
        ripples: _,
        uv_rect: _,
        angle_fade: _,
        layer: _,
        maps: _,
        receivers: _,
    } in decals
    {}
    see(!debug_lines.is_empty(), "debug lines");
    for DebugSegment {
        a: _,
        b: _,
        color: _,
    } in debug_lines
    {} // both ends
    see(!particles.is_empty(), "particles");
    see(particles.iter().any(|p| p.viewmodel), "viewmodel particles");
    for ParticleInstance {
        center: _, // position
        right: _,
        up: _,
        size: _,
        color: _,
        softness: _,
        additive: _,
        lit: _,
        shadowed: _,
        streak: _,
        viewmodel: _,
        medium: _,
        texture: _,
        uv: _,
        soft: _,
        light_wrap: _,
    } in particles
    {}
    see(!trails.is_empty(), "trails");
    for TrailStrip {
        points,
        time: _,
        life: _,
        color: _,
        additive: _,
        medium: _,
        end_color: _,
        ribbon: _,
    } in trails
    {
        for TrailPoint {
            tip: _,  // position
            base: _, // position
            age: _,
        } in points
        {}
    }
    see(!lights.is_empty(), "point lights");
    for PointLightData {
        position: _, // position
        color: _,
        intensity: _,
        range: _,
        dynamic: _,
        shadow: _, // bias and distances
        scatter: _,
    } in lights
    {}
    see(!spot_lights.is_empty(), "spot lights");
    for SpotLightData {
        position: _, // position
        direction: _,
        color: _,
        intensity: _,
        range: _,
        cos_inner: _,
        cos_outer: _,
        dynamic: _,
        shadow: _,
        scatter: _,
    } in spot_lights
    {}
    see(!probes.is_empty(), "probes");
    for ProbeData {
        entity: _,
        position: _,       // position
        world_position: _, // world space, what the store key hashes
        rotation: _,
        volume: _, // extents
        blend: _,
        priority: _,
    } in probes
    {}
    see(sun.is_some(), "sun");
    for SunData {
        direction: _,
        color: _,
        light_space: _, // built around the sun's position
        bias: _,
        angular_radius: _,
        cascades: _, // distances
    } in sun.iter()
    {}
    see(post.is_some(), "fog height");
    for PostData {
        bloom_threshold: _,
        bloom_strength: _,
        exposure: _,
        tonemap: _,
        exposure_compensation: _,
        meter: _,
        dither: _,
        contrast: _,
        saturation: _,
        temperature: _,
        tint: _,
        lift: _,
        gamma: _,
        gain: _,
        fog_density: _,
        fog_color: _,
        fog_start: _,  // a distance from the camera
        fog_height: _, // height
        fog_height_falloff: _,
        fog_albedo: _,
        fog_sky: _,
        fog_anisotropy: _,
        vignette: _,
        vignette_radius: _,
        ssao: _,
        ssao_radius: _,
        ssao_bias: _,
        ssao_direct: _,
        shafts: _,
        dof: _,
        focus_distance: _, // a distance from the camera
        chromatic_aberration: _,
        halation: _,
        halation_color: _,
        anamorphic: _,
        anamorphic_length: _,
        anamorphic_tint: _,
        anamorphic_threshold: _,
        grain: _,
        grain_size: _,
        grain_tick: _,
        ssr: _,
        ssr_fade: _,
        ssr_max_distance: _,
        ssr_thickness: _,
        paint: _,
        paint_size: _,
        paint_near: _,
    } in post.iter()
    {}
    see(!texts.is_empty(), "world text");
    for TextRun {
        position: _, // position
        size: _,
        color: _,
        text: _,
        quads: _, // corners in the scene's space
        extent: _,
        font: _,
    } in texts
    {}
    // Its `origin`; the fields are private, and `ludion-renderer/src/terrain/tests.rs` names them.
    see(terrain.is_some(), "terrain");
    see(viewmodel.is_some(), "viewmodel");
    for ViewmodelData {
        fov_y_deg: _,
        near: _,
        depth_slice: _,
        projection: _,
        locals,
        particles,
    } in viewmodel.iter()
    {
        for ViewmodelLocal {
            mesh: _,
            owner: _,
            model: _, // camera-local
            normal_matrix: _,
        } in locals
        {}
        for ViewmodelParticle {
            particle: _,
            center: _, // camera-local
            right: _,
            up: _,
        } in particles
        {}
    }
    see(!views.is_empty(), "views");
    for RenderViewData {
        name: _,
        size: _,
        camera,
        layers: _,
        lights: _,
        sun: _,
        background: _,
        unlit: _,
        fog: _,
        post: _, // a `PostData` built by the same function as the main one
        screen_effects,
    } in views
    {
        camera_of(camera);
        screen_effects.iter().for_each(effect_of);
    }
    see(clouds.is_some(), "cloud altitude");
    for CloudData {
        offset: _,
        inv_scale: _,
        cover: _,
        softness: _,
        altitude: _, // height
        color: _,
        shadow: _,
        mode: _,
    } in clouds.iter()
    {}
    see(layered.is_some(), "layered");
    if let Some(layered) = layered {
        let LayeredSource {
            scene: full,
            masks: _, // bit sets
        } = &**layered;
        classify(full, seen);
    }
}

/// The fields in which two scenes differ, for a failure that names them.
pub(crate) fn differing(a: &RenderScene, b: &RenderScene) -> Vec<&'static str> {
    macro_rules! compare {
        ($($field:ident),*) => {{
            let mut out = Vec::new();
            $(if a.$field != b.$field { out.push(stringify!($field)); })*
            out
        }};
    }
    compare!(
        origin,
        camera,
        cull_camera,
        lod,
        ambient,
        background,
        unlit,
        textures,
        mesh_assets,
        prewarm,
        statics,
        meshes,
        blended,
        sprites,
        ground_markers,
        ground_marker_profiles,
        silhouettes,
        drop_shadows,
        decals,
        surface_ribbons,
        debug_lines,
        debug_view,
        particles,
        trails,
        lights,
        spot_lights,
        probes,
        probe_world,
        sun,
        environment,
        post,
        lut,
        texts,
        ui,
        voxel,
        terrain,
        gi,
        gi_lights,
        bone_palette,
        viewmodel,
        views,
        rain,
        clouds,
        stars,
        nebula,
        sky,
        layered,
        screen_effects,
        motion
    )
}

const CLASSES: [&str; 26] = [
    "blended",
    "camera",
    "clipped marker",
    "cloud altitude",
    "cull camera",
    "debug lines",
    "decals",
    "drop shadows",
    "fade height",
    "fog height",
    "ground markers",
    "layered",
    "meshes",
    "particles",
    "point lights",
    "probes",
    "spot lights",
    "sprites",
    "static meshes",
    "sun",
    "terrain",
    "trails",
    "viewmodel",
    "viewmodel particles",
    "views",
    "world text",
];

/// A probe's world position is where it is, whatever the origin: checks that and takes `t` out.
fn unmove_probes(probes: &mut [ProbeData], t: Vec3) {
    for probe in probes {
        assert_eq!(probe.world_position, probe.position + t);
        probe.world_position = probe.position;
    }
}

#[test]
fn a_translated_world_extracts_the_same_scene_around_its_own_origin() {
    let root = content_root("equal");
    let at_zero = two_ticks(&root, [0.0; 3]);
    let mut seen = BTreeSet::new();
    for scene in &at_zero {
        classify(scene, &mut seen);
    }
    assert_eq!(seen.into_iter().collect::<Vec<_>>(), CLASSES);
    assert_ne!(at_zero[0].camera, at_zero[1].camera, "the cockpit moved");
    // The frozen probe world is a whole scene that keeps its own origin.
    let at_zero = at_zero.map(|mut scene| {
        scene.probe_world = None;
        scene
    });
    for t in FAR {
        for (tick, (mut moved, still)) in two_ticks(&root, t).into_iter().zip(&at_zero).enumerate()
        {
            assert_eq!(moved.origin, Vec3::from(t));
            moved.probe_world = None;
            moved.origin = Vec3::ZERO;
            unmove_probes(&mut moved.probes, Vec3::from(t));
            if let Some(layered) = moved.layered.as_mut() {
                layered.scene.origin = Vec3::ZERO;
                unmove_probes(&mut layered.scene.probes, Vec3::from(t));
            }
            assert!(
                moved == *still,
                "tick {tick} at {t:?} differs in {:?}",
                differing(&moved, still)
            );
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Builds the static range of `scene`, and of the scenes it carries, afresh: a kept scene that moved
/// keys its range by the origin, a fresh one by its bytes. The instances themselves are compared.
pub(crate) fn normalise_statics(scene: &mut RenderScene) {
    let range = scene.statics;
    scene.statics = StaticRange::of(
        &scene.meshes.slice(..range.count),
        &scene.mesh_assets[..range.assets],
    );
    if let Some(layered) = &mut scene.layered {
        normalise_statics(&mut layered.scene);
    }
    if let Some(frozen) = &scene.probe_world {
        let mut inner = frozen.scene().clone();
        normalise_statics(&mut inner);
        scene.probe_world = Some(ProbeWorld::new(inner));
    }
}

#[test]
fn a_kept_static_scene_places_again_when_the_origin_moves() {
    let root = content_root("statics");
    let mut engine = engine(&root, [0.0; 3]);
    step(&mut engine);
    let mut statics = StaticScene::default();
    let (mut kept, mut fresh) = (Host::new(&root), Host::new(&root));
    for origin in [[0.0; 3], FAR[1], [0.0; 3]].map(Vec3::from) {
        let feed = statics.feed(engine.world_mut(), 1, FrameIndex::ZERO);
        let got = kept.extract(&engine, origin, Some((&mut statics, feed)));
        let mut expected = fresh.extract(&engine, origin, None);
        assert!(got.statics.count > 0);
        let mut got = got;
        normalise_statics(&mut got);
        normalise_statics(&mut expected);
        assert!(
            got == expected,
            "around {origin:?}: {:?}",
            differing(&got, &expected)
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A small lit scene moved by `t`: parents, shadows, text, a sprite and fog, and none of the passes
/// that keep their own world space.
fn picture(t: [f32; 3]) -> Value {
    let p = |x: f32, y: f32, z: f32| json!([x + t[0], y + t[1], z + t[2]]);
    let entity = |name: &str, components: Value| json!({"name": name, "components": components});
    let parent = |index: u32| json!({"index": index, "generation": 0});
    let cube = json!({"shape": "cube"});
    json!({
        "format": 1,
        "seed": 1,
        "entities": [
            entity("rig", json!({"Transform": {
                "translation": p(0.0, 3.0, 7.0), "rotation": [0.0, 10.0, 0.0],
            }})),
            entity("camera", json!({
                "Parent": parent(0),
                "Transform": {"rotation": [-18.0, -10.0, 0.0]},
                "Camera": {},
            })),
            entity("sun", json!({
                "Transform": {"translation": p(0.0, 0.0, 0.0)},
                "DirectionalLight": {"direction": [0.5, -1.0, -0.5]},
            })),
            entity("lamp", json!({
                "Transform": {"translation": p(1.5, 2.0, 1.0)},
                "PointLight": {
                    "intensity": 4.0, "range": 10.0, "color": [1.0, 0.5, 0.25],
                    "cast_shadows": true,
                },
            })),
            entity("post", json!({"PostProcess": {
                "fog_density": 0.03, "fog_height": t[1] + 1.0, "fog_height_falloff": 0.25,
            }})),
            entity("floor", json!({
                "Transform": {"translation": p(0.0, -0.5, 0.0), "scale": [14.0, 1.0, 14.0]},
                "Mesh": cube,
            })),
            entity("base", json!({
                "Transform": {"translation": p(-1.0, 0.5, 0.0), "rotation": [0.0, 30.0, 0.0]},
                "Mesh": cube,
            })),
            entity("arm", json!({
                "Parent": parent(6),
                "Transform": {"translation": [1.0, 0.75, 0.0], "rotation": [20.0, 0.0, 35.0]},
                "Mesh": cube,
            })),
            entity("badge", json!({
                "Transform": {"translation": p(2.0, 1.0, 0.0)},
                "Sprite": {"atlas": "sprites/gallery.atlas.yaml", "frame": "ship/idle"},
            })),
            entity("sign", json!({
                "Transform": {"translation": p(0.0, 2.5, -2.0)},
                "Text": {"text": "ORIGIN", "size": 0.75},
            })),
        ],
    })
}

/// The picture of the fixture moved by `t`, extracted around `origin`.
fn render(renderer: &Renderer, root: &Path, t: [f32; 3], origin: Vec3) -> Vec<u8> {
    let mut engine = engine(root, [0.0; 3]);
    engine
        .load_inline_scene(&block_yaml(&picture(t)))
        .expect("the picture loads");
    let scene = Host::new(root).extract(&engine, origin, None);
    assert!(scene.sun.is_some() && !scene.lights.is_empty() && !scene.texts.is_empty());
    assert!(!scene.sprites.is_empty() && scene.post.is_some());
    let (width, height) = VIEWPORT;
    let image = renderer
        .render(&scene, FrameSize::native(width, height))
        .expect("renders");
    if let (Ok(path), true) = (std::env::var("LUDION_ORIGIN_PICTURE"), t == [0.0; 3]) {
        image.write_png(path).expect("writes");
    }
    image.rgba
}

#[test]
fn needs_gpu_a_translated_world_draws_the_same_picture_around_its_own_origin() {
    let renderer = match Renderer::new() {
        Ok(renderer) => renderer,
        Err(d) if ludion_core::require_gpu::is_no_adapter(std::slice::from_ref(&d)) => {
            eprintln!("SKIPPED origin picture: no GPU adapter");
            return;
        }
        Err(d) => panic!("{d:?}"),
    };
    let root = content_root("picture");
    let still = render(&renderer, &root, [0.0; 3], Vec3::ZERO);
    for t in FAR {
        let moved = render(&renderer, &root, t, Vec3::from(t));
        let off = still.iter().zip(&moved).filter(|(a, b)| a != b).count();
        assert_eq!(off, 0, "bytes differ at {t:?}");
    }
    let far = render(&renderer, &root, FAR[1], Vec3::ZERO);
    assert_ne!(still, far, "the picture does not depend on the origin");
    let _ = std::fs::remove_dir_all(&root);
}
