//! Runtime proof for skinned two-bone IK (`Plan/animation-layers.md` decision 77): an `ik:` joint
//! chain on a skinned assembly, solved in extract from an `IkTargets` component.
//!
//! - **Neutral.** No component, a weight of `0` and a target on another name pose bit for bit like
//!   the same scene without `ik:`.
//! - **Reach.** A point target puts the end joint's origin on it, over a clip and at rest.
//! - **Threads.** 200 targeted figures pose the same palette bits and hash at 1, 2 and 8 threads.
//! - **Hash.** The `ik:` key is extract-only: the world hash does not see it.
//!
//! The fixture is the gallery's skin mannequin and its `run` clip, in a scratch directory; the
//! chain is the left arm `[torso, upper_arm_l, lower_arm_l]` (the mannequin has no foot joint).

use std::path::{Path, PathBuf};

use ludion_core::math::glam::{Mat4, Vec3};
use ludion_engine::Engine;
use ludion_protocol::{Command, command};
use ludion_renderer::RenderScene;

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
