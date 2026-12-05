//! Runtime proof for skinned two-bone IK (`Plan/animation-layers.md` decision 77): an `ik:` joint
//! chain on a skinned assembly, solved in extract from an `IkTargets` component.
//!
//! - **Neutral.** No component, a weight of `0` and a target on another name pose bit for bit like
//!   the same scene without `ik:`.
//! - **Reach.** A point target puts the end joint's origin on it, over a clip and at rest.
//! - **Threads.** 200 targeted figures pose the same palette bits and hash at 1, 2 and 8 threads.
//! - **Hash.** The `ik:` key is extract-only: the world hash does not see it.
//! - **Followed.** A skin a `SkinBone` part follows ignores `ik:` and its targets.
//! - **Socket.** A `ParentJoint` socket on a solved joint rides the bent pose, at rest.
//! - **Feet crowd.** 200 feet mannequins with both legs targeted pose the same bits and hash at 1
//!   and 8 threads; an ignored benchmark times the `Skin` phase on 2,000 running figures with foot
//!   targets off and on, at 1 and 8 threads, CPU only and unpinned (no inline budget):
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- skin_ik_bench --ignored --nocapture
//! ```
//!
//! The arm fixture is the gallery's skin mannequin and its `run` clip, in a scratch directory; its
//! chain is the left arm `[torso, upper_arm_l, lower_arm_l]`. The feet tests use the gallery's
//! `mannequin-feet` assembly in place, with its `leg_l` and `leg_r` chains.

use std::path::{Path, PathBuf};

use ludion_components::{Mesh, Name, ParentJoint, Transform};
use ludion_core::ids::EntityId;
use ludion_core::math::glam::{Mat4, Vec3};
use ludion_core::time::{SimTime, TickRate};
use ludion_ecs::Parent;
use ludion_engine::Engine;
use ludion_protocol::{Command, command};
use ludion_renderer::RenderScene;

use crate::skin_pose::{ITERATIONS, ROUNDS, SkinClock, median};

const IK: &str = "ik:
  arm_l:
    chain:
      - torso
      - upper_arm_l
      - lower_arm_l
    hinge:
      axis:
        - 0.0
        - 0.0
        - 1.0
      bend: 1
";

const ASSEMBLY: &str = "format: 1
kind: assembly
name: mannequin
mesh: skin-mannequin.mesh.yaml
clips:
  run: run.anim.yaml
";

const BASE: [f32; 3] = [2.0, 0.0, -1.0];

fn gallery() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery")
}

fn fixture_project(name: &str, ik: bool) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-skin-ik-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("models")).unwrap();
    let assembly = if ik {
        format!("{ASSEMBLY}{IK}")
    } else {
        ASSEMBLY.to_string()
    };
    std::fs::write(dir.join("models/mannequin.assembly.yaml"), assembly).unwrap();
    for (from, to) in [
        (
            "meshes/skin-mannequin.mesh.yaml",
            "models/skin-mannequin.mesh.yaml",
        ),
        ("clips/run.anim.yaml", "models/run.anim.yaml"),
    ] {
        std::fs::copy(gallery().join(from), dir.join(to)).unwrap();
    }
    dir
}

/// One figure entity at `at`, playing `run` when `animated`, with `targets` (a block indented 10)
/// as its `IkTargets`.
fn figure(index: usize, at: [f32; 3], animated: bool, targets: &str) -> String {
    let animation = if animated {
        "      Animation:\n        clip: run\n        started: 0\n"
    } else {
        ""
    };
    let ik = if targets.is_empty() {
        String::new()
    } else {
        format!("      IkTargets:\n        targets:\n{targets}")
    };
    format!(
        "  - name: figure-{index}
    components:
      Transform:
        translation:
          - {:?}
          - {:?}
          - {:?}
      Mesh:
        shape:
          assembly: models/mannequin.assembly.yaml
{animation}{ik}",
        at[0], at[1], at[2]
    )
}

fn scene(figures: &[String]) -> String {
    format!("format: 1\nseed: 1\nentities:\n{}", figures.concat())
}

fn point_target(name: &str, point: [f32; 3], weight: f32) -> String {
    format!(
        "          {name}:\n            point:\n              - {:?}\n              - {:?}\n              - {:?}\n            weight: {weight:?}\n",
        point[0], point[1], point[2]
    )
}

fn engine_at(root: &Path, text: &str) -> Engine {
    let mut engine = Engine::with_project_root(root);
    engine.load_inline_scene(text).expect("the scene loads");
    engine
}

fn step(engine: &mut Engine, ticks: u64) {
    engine
        .execute(Command::SimStep(command::SimStepParams {
            ticks,
            hash: false,
        }))
        .expect("steps");
}

fn extract(engine: &mut Engine) -> RenderScene {
    engine.extract_present_scene().expect("extracts").0
}

fn palette_bits(scene: &RenderScene) -> Vec<[u32; 16]> {
    scene
        .bone_palette
        .iter()
        .map(|m| m.to_cols_array().map(f32::to_bits))
        .collect()
}

/// Joint `name`'s bind-pose origin in the mesh's model space, and its skin index.
fn bind_origin(name: &str) -> (usize, Vec3) {
    let source =
        std::fs::read_to_string(gallery().join("meshes/skin-mannequin.mesh.yaml")).unwrap();
    let joints = ludion_scene::read_mesh_joints(&source)
        .expect("the mesh reads")
        .expect("the mesh is skinned");
    let index = joints.iter().position(|j| j.name == name).unwrap();
    let inverse_bind = Mat4::from_cols_array(&joints[index].inverse_bind.map(|c| c as f32));
    let bind = ludion_core::math::mat4_inverse(inverse_bind);
    (index, bind.transform_point3(Vec3::ZERO))
}

/// The world origin of skin joint `name` on the first skinned instance, as the palette poses it.
fn joint_world(scene: &RenderScene, name: &str) -> Vec3 {
    let (index, bind) = bind_origin(name);
    let mesh = scene
        .meshes
        .iter()
        .find(|m| m.bone_offset != 0)
        .expect("a skinned instance");
    // `bone_offset` indexes the uploaded buffer, whose entry 0 is the renderer's identity.
    let entry = scene.bone_palette[mesh.bone_offset as usize - 1 + index];
    mesh.model.transform_point3(entry.transform_point3(bind))
}

#[test]
fn no_component_a_zero_weight_and_another_name_pose_like_no_ik_key() {
    let with_ik = fixture_project("neutral", true);
    let without = fixture_project("neutral-plain", false);
    let far = [BASE[0], BASE[1] + 0.5, BASE[2] + 0.3];
    for animated in [true, false] {
        let mut plain = engine_at(&without, &scene(&[figure(0, BASE, animated, "")]));
        let mut cases = [
            engine_at(&with_ik, &scene(&[figure(0, BASE, animated, "")])),
            engine_at(
                &with_ik,
                &scene(&[figure(0, BASE, animated, &point_target("arm_l", far, 0.0))]),
            ),
            engine_at(
                &with_ik,
                &scene(&[figure(0, BASE, animated, &point_target("arm_r", far, 1.0))]),
            ),
        ];
        for _ in 0..3 {
            step(&mut plain, 5);
            let want = palette_bits(&extract(&mut plain));
            for (case, engine) in cases.iter_mut().enumerate() {
                step(engine, 5);
                assert_eq!(
                    want,
                    palette_bits(&extract(engine)),
                    "case {case}, animated {animated}"
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&with_ik);
    let _ = std::fs::remove_dir_all(&without);
}

#[test]
fn a_point_target_lands_the_end_joint_on_it() {
    let root = fixture_project("point", true);
    for animated in [true, false] {
        let mut plain = engine_at(&root, &scene(&[figure(0, BASE, animated, "")]));
        step(&mut plain, 7);
        let before = extract(&mut plain);
        let target = (joint_world(&before, "lower_arm_l") + Vec3::new(0.04, -0.05, 0.0)).to_array();
        let mut engine = engine_at(
            &root,
            &scene(&[figure(
                0,
                BASE,
                animated,
                &point_target("arm_l", target, 1.0),
            )]),
        );
        step(&mut engine, 7);
        let posed = extract(&mut engine);
        let reached = joint_world(&posed, "lower_arm_l");
        assert!(
            (reached - Vec3::from(target)).length() < 1e-4,
            "animated {animated}: {reached:?} vs {target:?}"
        );
        // A joint outside the chain's subtree does not move.
        assert_eq!(
            joint_world(&posed, "upper_leg_l"),
            joint_world(&before, "upper_leg_l"),
            "animated {animated}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// 200 figures (2,200 joints, past the wide-pose threshold) with targets.
fn crowd(root: &Path) -> Engine {
    let figures: Vec<String> = (0..200)
        .map(|i| {
            let at = [(i % 20) as f32 * 1.5, 0.0, (i / 20) as f32 * 1.5];
            let target = [at[0] + 0.25, 0.55, at[2] + 0.1 + (i % 7) as f32 * 0.02];
            figure(i, at, i % 3 != 0, &point_target("arm_l", target, 1.0))
        })
        .collect();
    engine_at(root, &scene(&figures))
}

#[test]
fn a_targeted_crowd_poses_the_same_bits_at_1_2_and_8_threads() {
    let root = fixture_project("crowd", true);
    let run = |threads: usize| {
        ludion_core::par::with_threads(threads, || {
            let mut engine = crowd(&root);
            let mut frames = Vec::new();
            for _ in 0..4 {
                step(&mut engine, 3);
                frames.push(palette_bits(&extract(&mut engine)));
            }
            (frames, engine.world_hash().unwrap())
        })
    };
    let one = run(1);
    assert!(
        one == run(2),
        "palettes or hash differ between 1 and 2 threads"
    );
    assert!(
        one == run(8),
        "palettes or hash differ between 1 and 8 threads"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_ik_key_does_not_move_the_world_hash() {
    let with_ik = fixture_project("hash", true);
    let without = fixture_project("hash-plain", false);
    let hash = |root: &Path| {
        let mut engine = crowd(root);
        step(&mut engine, 20);
        extract(&mut engine);
        engine.world_hash().unwrap()
    };
    assert_eq!(hash(&with_ik), hash(&without));
    let _ = std::fs::remove_dir_all(&with_ik);
    let _ = std::fs::remove_dir_all(&without);
}

const FEET: &str = "characters/mannequin-feet.assembly.yaml";

/// [`figure`] on the feet mannequin.
fn feet_figure(index: usize, at: [f32; 3], animated: bool, targets: &str) -> String {
    figure(index, at, animated, targets).replace("models/mannequin.assembly.yaml", FEET)
}

fn gallery_engine(text: &str) -> Engine {
    let mut engine = Engine::builder()
        .project_root(gallery())
        .build()
        .expect("boots");
    engine.load_inline_scene(text).expect("the scene loads");
    engine
}

fn now(engine: &Engine) -> SimTime {
    SimTime::from_ticks(engine.frame().as_u64(), TickRate::DEFAULT)
}

fn posed_world(engine: &Engine, skin: EntityId, joint: &str) -> Vec3 {
    let pose = ludion_engine::posed_joint_world(engine.world(), skin, joint, now(engine))
        .expect("a host read")
        .expect("the skin has the joint");
    Vec3::from(pose.trs.translation)
}

fn first_figure(engine: &Engine) -> EntityId {
    let world = engine.world();
    world
        .entities()
        .find(|&id| world.has::<Mesh>(id))
        .expect("a figure")
}

/// The left and right ankle origins of an untargeted feet mannequin at rest at the origin.
fn rest_ankles() -> [Vec3; 2] {
    let mut engine = gallery_engine(&scene(&[feet_figure(0, [0.0; 3], false, "")]));
    step(&mut engine, 1);
    let figure = first_figure(&engine);
    [
        posed_world(&engine, figure, "foot_l"),
        posed_world(&engine, figure, "foot_r"),
    ]
}

/// A skin a `SkinBone` part follows poses from the part: `ik:` and a live target change no bit.
#[test]
fn a_skin_bone_followed_skin_ignores_ik() {
    let [ankle_l, _] = rest_ankles();
    let target = (ankle_l + Vec3::new(0.0, 0.05, 0.0)).to_array();
    let part = "  - name: shin\n    components:\n      SkinBone:\n        skin:\n          index: 0\n          generation: 0\n        bone: lower_leg_l\n";
    let run = |targets: &str| {
        let mut engine = gallery_engine(&format!(
            "{}{part}",
            scene(&[feet_figure(0, [0.0; 3], false, targets)])
        ));
        let mut frames = Vec::new();
        for _ in 0..3 {
            step(&mut engine, 2);
            frames.push(palette_bits(&extract(&mut engine)));
        }
        frames
    };
    assert!(
        run("") == run(&point_target("leg_l", target, 1.0)),
        "a followed skin's palette moved with an IK target"
    );
}

/// At rest, a `ParentJoint` socket on `foot_l` lands on the solved foot, not the rest one.
#[test]
fn a_socket_on_a_solved_joint_reads_the_ik_pose_at_rest() {
    let [ankle_l, _] = rest_ankles();
    let target = (ankle_l + Vec3::new(0.0, 0.05, 0.0)).to_array();
    let socket = |targets: &str| {
        let mut engine = gallery_engine(&scene(&[feet_figure(0, [0.0; 3], false, targets)]));
        let figure = first_figure(&engine);
        let world = engine.world_mut();
        let prop = world.spawn();
        world.insert(prop, Parent(figure)).unwrap();
        world
            .insert(
                prop,
                ParentJoint {
                    joint: "foot_l".into(),
                },
            )
            .unwrap();
        world.insert(prop, Transform::default()).unwrap();
        world.insert(prop, Mesh::default()).unwrap();
        step(&mut engine, 3);
        let scene = extract(&mut engine);
        let prop_model = scene
            .meshes
            .iter()
            .find(|m| m.bone_offset == 0)
            .expect("the socket prop draws")
            .model;
        (
            prop_model.transform_point3(Vec3::ZERO),
            posed_world(&engine, figure, "foot_l"),
        )
    };
    let (solved, foot) = socket(&point_target("leg_l", target, 1.0));
    assert!(
        (solved - foot).length() < 1e-5,
        "socket {solved:?} vs posed foot {foot:?}"
    );
    let (rest, _) = socket("");
    assert!(
        (solved - rest).length() > 1e-3,
        "the target did not move the socket: {solved:?} vs {rest:?}"
    );
}

/// `count` feet mannequins on a 50-wide grid at 1.5 m, all playing `run`; with `targeted`, each
/// leg aims at its rest ankle lifted by a per-figure height in [0, 0.06] m.
fn feet_crowd(count: usize, targeted: bool) -> Engine {
    let ankles = rest_ankles();
    let figures: Vec<String> = (0..count)
        .map(|i| {
            let at = [(i % 50) as f32 * 1.5, 0.0, (i / 50) as f32 * 1.5];
            let targets = if targeted {
                let lift = Vec3::new(at[0], (i % 7) as f32 * 0.01, at[2]);
                point_target("leg_l", (ankles[0] + lift).to_array(), 1.0)
                    + &point_target("leg_r", (ankles[1] + lift).to_array(), 1.0)
            } else {
                String::new()
            };
            feet_figure(i, at, true, &targets)
        })
        .collect();
    gallery_engine(&scene(&figures))
}

#[test]
fn the_feet_crowd_poses_the_same_bits_at_1_and_8_threads() {
    let run = |threads: usize| {
        ludion_core::par::with_threads(threads, || {
            let mut engine = feet_crowd(200, true);
            let mut frames = Vec::new();
            for _ in 0..4 {
                step(&mut engine, 3);
                frames.push(palette_bits(&extract(&mut engine)));
            }
            (frames, engine.world_hash().unwrap())
        })
    };
    assert!(
        run(1) == run(8),
        "palettes or hash differ between 1 and 8 threads"
    );
}

/// The `Skin`-phase median of one engine, best of [`ROUNDS`].
fn skin_phase_ms(mut engine: Engine) -> f64 {
    let clock = SkinClock::default();
    engine.set_extract_observer(Some(Box::new(clock.clone())));
    step(&mut engine, 60);
    let mut best = f64::INFINITY;
    for _ in 0..ROUNDS {
        let mut samples = Vec::new();
        for _ in 0..ITERATIONS {
            step(&mut engine, 1);
            engine.extract_present_scene().expect("extracts");
            let mut clock = clock.0.lock().unwrap();
            samples.push(std::mem::take(&mut clock.skin).as_secs_f64() * 1_000.0);
        }
        best = best.min(median(&mut samples));
    }
    best
}

#[test]
#[ignore = "release-mode benchmark; run explicitly"]
fn skin_ik_bench() {
    for threads in [1, 8] {
        ludion_core::par::with_threads(threads, || {
            let off = skin_phase_ms(feet_crowd(2_000, false));
            let on = skin_phase_ms(feet_crowd(2_000, true));
            println!(
                "skin ik T={threads}: 2000 figures, Skin off {off:.3} ms, on {on:.3} ms, foot IK {:.3} ms (best of {ROUNDS} rounds)",
                on - off
            );
        });
    }
}

/// The gallery's `skinned-ik-slope` scene: the targeted figure's ankles sit at the round sole's
/// clearance over the ramp under each foot; the untargeted one's do not.
#[test]
fn the_slope_gallery_scene_validates_and_plants_both_feet() {
    /// The foot sphere's centre sits this far below the ankle.
    const SPHERE_DROP: f32 = 0.01;
    const FOOT_RADIUS: f32 = 0.04;
    let text = std::fs::read_to_string(gallery().join("skinned-ik-slope.yaml")).unwrap();
    let mut engine = Engine::with_project_root(gallery());
    engine
        .load_inline_scene(&text)
        .expect("the scene validates");
    step(&mut engine, 30);
    let named = |name: &str| {
        let world = engine.world();
        world
            .entities()
            .find(|&id| matches!(world.get::<Name>(id), Ok(Some(n)) if n.0 == name))
            .unwrap_or_else(|| panic!("the scene names {name}"))
    };
    let ramp = *engine
        .world()
        .get::<Transform>(named("ramp"))
        .unwrap()
        .unwrap();
    // A sphere touches a plane tilted by θ at `r / cos θ` below its centre.
    let clearance =
        SPHERE_DROP + FOOT_RADIUS / ludion_core::math::cos(ramp.rotation[2].to_radians());
    let miss = |figure: EntityId, joint: &str| {
        let foot = posed_world(&engine, figure, joint);
        foot.y - (ramp_surface_y(&ramp, foot.x, foot.z) + clearance)
    };
    let planted = named("planted");
    for joint in ["foot_l", "foot_r"] {
        let miss = miss(planted, joint);
        assert!(
            miss.abs() < 1e-3,
            "planted {joint} misses the ramp by {miss}"
        );
    }
    let unplanted = named("unplanted");
    let off = [miss(unplanted, "foot_l"), miss(unplanted, "foot_r")];
    assert!(
        off.iter().any(|m| m.abs() > 0.05),
        "the untargeted figure's feet sit on the ramp too: {off:?}"
    );
    let scene = extract(&mut engine);
    let skinned = scene.meshes.iter().filter(|m| m.bone_offset != 0).count();
    assert_eq!(skinned, 2, "both figures draw skinned");
}

/// The height at `(x, z)` of the top face of a unit cube posed by `ramp`.
fn ramp_surface_y(ramp: &Transform, x: f32, z: f32) -> f32 {
    let rotation = ludion_core::math::glam::Quat::from_array(
        ludion_core::math::euler_xyz_degrees_to_quat(ramp.rotation),
    );
    let normal = rotation * Vec3::Y;
    let center = Vec3::from(ramp.translation) + rotation * Vec3::new(0.0, ramp.scale[1] * 0.5, 0.0);
    center.y - (normal.x * (x - center.x) + normal.z * (z - center.z)) / normal.y
}
