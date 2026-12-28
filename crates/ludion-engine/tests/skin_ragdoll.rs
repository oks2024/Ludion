//! `switch_skin_to_ragdoll`: parts land at the bone rest pose where a scene load puts them, carry the
//! skin's velocity, the skin sheds its animation and collider, every refusal leaves the world
//! untouched, and a switch from a sim system is deterministic.

use ludion_testkit::ScratchDir;
use std::path::Path;

use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_ecs::{Parent, SystemCtx, World};
use ludion_engine::{Animation, Engine, Mesh, SkinBone, Transform, switch_skin_to_ragdoll};
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_scene::{JointRest, MeshDocument, MeshJoint, MeshSkin};
use ludion_spatial::{Collider, Velocity};

const PARTS: &str = "parts.prefab.yaml";

fn fresh_dir(name: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("skin-ragdoll-{name}"));
    std::fs::create_dir_all(dir.join("meshes")).unwrap();
    dir
}

fn identity16() -> [f64; 16] {
    let mut m = [0.0; 16];
    for i in 0..4 {
        m[i * 5] = 1.0;
    }
    m
}

/// A quaternion `[x, y, z, w]` for a rotation of `degrees` about `+Z` (pure-Rust libm, never `f64::sin`).
fn quat_deg_z(degrees: f64) -> [f64; 4] {
    use ludion_core::math::f64::{cos, sin};
    let half = degrees.to_radians() / 2.0;
    [0.0, 0.0, sin(half), cos(half)]
}

/// Writes `meshes/<file>`: a two-joint skin whose child rest carries a translation and a rotation.
fn write_rig(dir: &Path, file: &str) {
    let joint = |name: &str, parent: Option<u32>, translation, rotation| MeshJoint {
        name: name.to_string(),
        parent,
        rest: JointRest {
            translation,
            rotation,
            scale: [1.0, 1.0, 1.0],
        },
        inverse_bind: identity16(),
    };
    let doc = MeshDocument {
        positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        skin: Some(MeshSkin {
            joints: vec![
                joint("root", None, [0.0; 3], [0.0, 0.0, 0.0, 1.0]),
                joint("child", Some(0), [0.0, 1.0, 0.0], quat_deg_z(45.0)),
            ],
            weights: vec![1.0, 0.0, 0.0, 0.0, 0.5, 0.5, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            bone_indices: vec![0, 0, 0, 0, 0, 1, 0, 0, 1, 0, 0, 0],
        }),
        indices: vec![0, 1, 2],
        ..MeshDocument::default()
    };
    std::fs::write(dir.join("meshes").join(file), ludion_scene::emit_mesh(&doc)).unwrap();
}

/// A fixture root with two identical rigs and the plain parts prefab.
fn fixture(name: &str) -> ScratchDir {
    let dir = fresh_dir(name);
    write_rig(&dir, "rig.mesh.yaml");
    write_rig(&dir, "other.mesh.yaml");
    let plain = MeshDocument {
        positions: vec![0.0; 3],
        ..MeshDocument::default()
    };
    std::fs::write(
        dir.join("meshes/plain.mesh.yaml"),
        ludion_scene::emit_mesh(&plain),
    )
    .unwrap();
    std::fs::write(dir.join(PARTS), PARTS_TEXT).unwrap();
    dir
}

const COLLIDER: &str = "      Collider:\n        shape:\n          sphere:\n            radius: 0.4\n        body:\n          rigid:\n            mass: 1.0\n";

/// The parts prefab: `root`, `child` (jointed to root) and `$skin` last.
const PARTS_TEXT: &str = "\
format: 1
kind: prefab
name: parts
entities:
  - name: root
    components:
      SkinBone:
        skin:
          index: 2
          generation: 0
        bone: root
      Collider:
        shape:
          sphere:
            radius: 0.4
        body:
          rigid:
            mass: 1.0
  - name: child
    components:
      SkinBone:
        skin:
          index: 2
          generation: 0
        bone: child
      Collider:
        shape:
          sphere:
            radius: 0.4
        body:
          rigid:
            mass: 1.0
      Joint:
        a:
          index: 0
          generation: 0
        b:
          index: 1
          generation: 0
        kind:
          fixed: {}
  - name: $skin
    components:
      Mesh:
        shape:
          asset: \"meshes/rig.mesh.yaml\"
";

const MESH: &str = "      Mesh:\n        shape:\n          asset: \"meshes/rig.mesh.yaml\"\n";
const TRANSFORM: &str = "      Transform:\n        translation:\n          - 2.0\n          - 0.0\n          - 0.0\n        rotation:\n          - 0.0\n          - 90.0\n          - 0.0\n        scale:\n          - 2.0\n          - 2.0\n          - 2.0\n";
const UNIT_TRANSFORM: &str = "      Transform:\n        translation:\n          - 2.0\n          - 0.0\n          - 0.0\n        rotation:\n          - 0.0\n          - 90.0\n          - 0.0\n";

fn skin_scene(components: &str) -> String {
    format!(
        "format: 1\nseed: 3\nphysics:\n  space: free\nentities:\n  - name: enemy\n    components:\n{components}"
    )
}

fn engine_with(dir: &Path, scene: &str) -> Engine {
    let mut engine = Engine::builder()
        .project_root(dir)
        .build()
        .expect("the game builds");
    engine.load_inline_scene(scene).expect("the scene loads");
    engine
}

fn skin_id() -> EntityId {
    EntityId::new(0, 0)
}

fn transform(engine: &Engine, id: EntityId) -> Transform {
    *engine
        .world()
        .get::<Transform>(id)
        .unwrap()
        .expect("a Transform")
}

#[test]
fn parts_land_where_a_scene_load_puts_them() {
    let dir = fixture("placement");
    let mut engine = engine_with(&dir, &skin_scene(&format!("{MESH}{TRANSFORM}")));
    let ids = switch_skin_to_ragdoll(engine.world_mut(), skin_id(), PARTS).expect("switches");
    assert_eq!(ids.len(), 2, "`$skin` spawns nothing");

    let inline = format!(
        "{}  - name: root\n    components:\n      SkinBone:\n        skin:\n          index: 0\n          generation: 0\n        bone: root\n  - name: child\n    components:\n      SkinBone:\n        skin:\n          index: 0\n          generation: 0\n        bone: child\n",
        skin_scene(&format!("{MESH}{TRANSFORM}"))
    );
    let reference = engine_with(&dir, &inline);
    for (id, expected) in ids.iter().zip([1u32, 2]) {
        let got = transform(&engine, *id);
        let want = transform(&reference, EntityId::new(expected, 0));
        for axis in 0..3 {
            assert!(
                (got.translation[axis] - want.translation[axis]).abs() < 1e-4,
                "{got:?} vs {want:?}"
            );
            assert!(
                (got.rotation[axis] - want.rotation[axis]).abs() < 1e-3,
                "{got:?} vs {want:?}"
            );
            assert!(
                (got.scale[axis] - want.scale[axis]).abs() < 1e-4,
                "{got:?} vs {want:?}"
            );
        }
    }

    for (id, bone) in ids.iter().zip(["root", "child"]) {
        let link = engine
            .world()
            .get::<SkinBone>(*id)
            .unwrap()
            .expect("a SkinBone");
        assert_eq!(link.skin, skin_id());
        assert_eq!(link.bone, bone);
    }
    let names: Vec<_> = ids
        .iter()
        .map(|id| {
            engine
                .world()
                .get::<ludion_engine::Name>(*id)
                .unwrap()
                .unwrap()
                .0
                .clone()
        })
        .collect();
    assert_eq!(names, ["enemy/root", "enemy/child"]);
}

#[test]
fn the_skin_keeps_its_mesh_and_sheds_its_animation_collider_and_velocity() {
    let dir = fixture("shed");
    let components = format!(
        "{MESH}{UNIT_TRANSFORM}{COLLIDER}      Velocity:\n        linear:\n          - 1.0\n          - 0.0\n          - 0.0\n"
    );
    let mut engine = engine_with(&dir, &skin_scene(&components));
    let animation: Animation = serde_json::from_value(serde_json::json!({})).unwrap();
    engine.world_mut().insert(skin_id(), animation).unwrap();

    switch_skin_to_ragdoll(engine.world_mut(), skin_id(), PARTS).expect("switches");
    let world = engine.world();
    assert!(world.is_alive(skin_id()));
    assert!(world.get::<Mesh>(skin_id()).unwrap().is_some());
    assert!(world.get::<Animation>(skin_id()).unwrap().is_none());
    assert!(world.get::<Collider>(skin_id()).unwrap().is_none());
    assert!(world.get::<Velocity>(skin_id()).unwrap().is_none());
    engine
        .execute(Command::SimStep(SimStepParams {
            ticks: 3,
            hash: false,
        }))
        .expect("the ragdoll steps");
}

#[test]
fn rigid_parts_inherit_the_skin_velocity_at_their_own_point() {
    let dir = fixture("velocity");
    let moving = format!(
        "{MESH}{UNIT_TRANSFORM}      Velocity:\n        linear:\n          - 1.0\n          - 2.0\n          - 3.0\n        angular:\n          - 0.0\n          - 4.0\n          - 0.0\n"
    );
    let mut engine = engine_with(&dir, &skin_scene(&moving));
    let skin_at = transform(&engine, skin_id()).translation;
    let ids = switch_skin_to_ragdoll(engine.world_mut(), skin_id(), PARTS).expect("switches");
    for id in ids {
        let at = transform(&engine, id).translation;
        let velocity = engine
            .world()
            .get::<Velocity>(id)
            .unwrap()
            .expect("a Velocity");
        let r = [at[0] - skin_at[0], at[1] - skin_at[1], at[2] - skin_at[2]];
        let omega = [0.0f32, 4.0, 0.0];
        let cross = [
            omega[1] * r[2] - omega[2] * r[1],
            omega[2] * r[0] - omega[0] * r[2],
            omega[0] * r[1] - omega[1] * r[0],
        ];
        let want = [1.0 + cross[0], 2.0 + cross[1], 3.0 + cross[2]];
        for axis in 0..3 {
            assert!(
                (velocity.linear[axis] - want[axis]).abs() < 1e-4,
                "{velocity:?} vs {want:?}"
            );
        }
        assert_eq!(velocity.angular, omega);
    }

    let mut still = engine_with(&dir, &skin_scene(&format!("{MESH}{UNIT_TRANSFORM}")));
    for id in switch_skin_to_ragdoll(still.world_mut(), skin_id(), PARTS).expect("switches") {
        let velocity = still
            .world()
            .get::<Velocity>(id)
            .unwrap()
            .expect("a Velocity");
        assert_eq!((velocity.linear, velocity.angular), ([0.0; 3], [0.0; 3]));
    }
}

/// Switches under `scene` with the parts text `parts` (written to `parts.prefab.yaml`) and returns
/// the diagnostic codes of a refusal, asserting the world did not move.
fn refused(tag: &str, scene: &str, parts: &str, path: &str, kill_skin: bool) -> Vec<String> {
    let dir = fixture(tag);
    std::fs::write(dir.join(PARTS), parts).unwrap();
    let mut engine = engine_with(&dir, scene);
    if kill_skin {
        engine.world_mut().despawn(skin_id()).unwrap();
    }
    let hash = engine.world_hash().unwrap();
    let count = engine.world().entity_count();
    let Err(errors) = switch_skin_to_ragdoll(engine.world_mut(), skin_id(), path) else {
        panic!("{tag}: the switch must be refused");
    };
    assert_eq!(engine.world_hash().unwrap(), hash, "{tag}: the hash moved");
    assert_eq!(
        engine.world().entity_count(),
        count,
        "{tag}: entities spawned"
    );
    errors.iter().map(|d| d.code.as_str().to_owned()).collect()
}

#[test]
fn every_refusal_mutates_nothing() {
    let good = skin_scene(&format!("{MESH}{UNIT_TRANSFORM}"));
    let l3036 = [code::RAGDOLL_SWITCH_INVALID.as_str().to_owned()];
    let check = |tag: &str, scene: &str, parts: &str, path: &str, kill: bool, want: &[String]| {
        let got = refused(tag, scene, parts, path, kill);
        assert_eq!(got, want, "{tag}");
    };

    check("dead", &good, PARTS_TEXT, PARTS, true, &l3036);
    check(
        "no-transform",
        &skin_scene(MESH),
        PARTS_TEXT,
        PARTS,
        false,
        &l3036,
    );
    let skewed =
        "      Transform:\n        scale:\n          - 1.0\n          - 2.0\n          - 1.0\n";
    check(
        "skewed",
        &skin_scene(&format!("{MESH}{skewed}")),
        PARTS_TEXT,
        PARTS,
        false,
        &l3036,
    );
    let zero =
        "      Transform:\n        scale:\n          - 0.0\n          - 0.0\n          - 0.0\n";
    check(
        "zero",
        &skin_scene(&format!("{MESH}{zero}")),
        PARTS_TEXT,
        PARTS,
        false,
        &l3036,
    );
    let cube = "      Mesh:\n        shape: cube\n";
    check(
        "cube",
        &skin_scene(&format!("{cube}{UNIT_TRANSFORM}")),
        PARTS_TEXT,
        PARTS,
        false,
        &l3036,
    );
    let plain = "      Mesh:\n        shape:\n          asset: \"meshes/plain.mesh.yaml\"\n";
    check(
        "no-joints",
        &skin_scene(&format!("{plain}{UNIT_TRANSFORM}")),
        PARTS_TEXT,
        PARTS,
        false,
        &l3036,
    );

    check(
        "no-skin-part",
        &good,
        &PARTS_TEXT.replace("name: $skin", "name: tail"),
        PARTS,
        false,
        &l3036,
    );
    let moved = format!("{PARTS_TEXT}  - name: extra\n    components: {{}}\n");
    check("skin-not-last", &good, &moved, PARTS, false, &l3036);
    let other = PARTS_TEXT.replace("meshes/rig.mesh.yaml", "meshes/other.mesh.yaml");
    check("mesh-mismatch", &good, &other, PARTS, false, &l3036);
    let joint_to_skin = PARTS_TEXT.replace(
        "        b:\n          index: 1",
        "        b:\n          index: 2",
    );
    check(
        "joint-names-skin",
        &good,
        &joint_to_skin,
        PARTS,
        false,
        &l3036,
    );

    let bare = "format: 1\nkind: prefab\nname: parts\nentities:\n  - name: $skin\n    components:\n      Mesh:\n        shape:\n          asset: \"meshes/rig.mesh.yaml\"\n";
    check("no-bone-part", &good, bare, PARTS, false, &l3036);

    let unknown = PARTS_TEXT.replace("bone: child", "bone: chld");
    check(
        "unknown-bone",
        &good,
        &unknown,
        PARTS,
        false,
        &[code::SKIN_BONE_UNKNOWN_BONE.as_str().to_owned()],
    );
    check(
        "missing-file",
        &good,
        PARTS_TEXT,
        "missing.prefab.yaml",
        false,
        &[code::PREFAB_UNRESOLVED.as_str().to_owned()],
    );
}

/// Switches at frame 2 from a sim system.
fn switcher(world: &mut World, ctx: &SystemCtx) {
    if ctx.frame.as_u64() == 2 {
        switch_skin_to_ragdoll(world, skin_id(), PARTS).expect("switches");
    }
}

fn trace(tag: &str) -> Vec<String> {
    let dir = fixture(tag);
    let mut engine = Engine::builder()
        .project_root(&*dir)
        .system("switcher", switcher)
        .build()
        .expect("the game builds");
    engine
        .load_inline_scene(&skin_scene(&format!("{MESH}{UNIT_TRANSFORM}{COLLIDER}")))
        .expect("the scene loads");
    let mut hashes = Vec::new();
    for _ in 0..60 {
        engine
            .execute(Command::SimStep(SimStepParams {
                ticks: 1,
                hash: false,
            }))
            .expect("the sim steps");
        hashes.push(format!("{:?}", engine.world_hash().unwrap()));
    }
    assert_eq!(
        engine.world().entity_count(),
        3,
        "the switch spawned two parts"
    );
    hashes
}

#[test]
fn a_switch_from_a_sim_system_is_deterministic() {
    assert_eq!(trace("sim-a"), trace("sim-b"));
}

/// `scene.save` of a switched skin is refused with `L1234`: the parts are prefab-instance members and
/// the save's prefab re-expansion cannot drop `$skin`. The refusal writes no file and leaves the world
/// untouched; `engine.snapshot` is how a switched skin persists.
#[test]
fn saving_a_switched_skin_is_refused_with_l1234_and_changes_nothing() {
    let dir = fixture("save");
    let mut engine = engine_with(
        &dir,
        &skin_scene(&format!("{MESH}{UNIT_TRANSFORM}{COLLIDER}")),
    );
    switch_skin_to_ragdoll(engine.world_mut(), skin_id(), PARTS).expect("switches");
    let hash = engine.world_hash().unwrap();
    let entities = engine.world().entity_count();

    let refusal = engine
        .execute(Command::SceneSave(
            ludion_protocol::command::SceneSaveParams {
                path: "switched.yaml".into(),
                force: false,
            },
        ))
        .expect_err("a switched skin does not save");
    assert_eq!(refusal.code, code::PREFAB_INSTANCE_SAVE);
    assert!(!dir.join("switched.yaml").exists(), "nothing is written");
    assert_eq!(engine.world().entity_count(), entities);
    assert_eq!(engine.world_hash().unwrap(), hash);
}

#[test]
fn a_second_switch_on_the_same_skin_is_refused_and_changes_nothing() {
    let dir = fixture("twice");
    let mut engine = engine_with(&dir, &skin_scene(&format!("{MESH}{UNIT_TRANSFORM}")));
    switch_skin_to_ragdoll(engine.world_mut(), skin_id(), PARTS).expect("switches");
    let hash = engine.world_hash().unwrap();
    let entities = engine.world().entity_count();
    let errors =
        switch_skin_to_ragdoll(engine.world_mut(), skin_id(), PARTS).expect_err("already driven");
    assert_eq!(errors[0].code, code::RAGDOLL_SWITCH_INVALID);
    assert!(errors[0].message.contains("already driven"), "{errors:?}");
    assert_eq!(engine.world().entity_count(), entities);
    assert_eq!(engine.world_hash().unwrap(), hash);
}

#[test]
fn a_presentation_skin_is_refused_naming_the_phase() {
    let dir = fixture("presentation");
    let mut engine = engine_with(&dir, &skin_scene(&format!("{MESH}{UNIT_TRANSFORM}")));
    let skin = engine.world_mut().spawn_presentation();
    let count = engine.world().entity_count();
    let errors =
        switch_skin_to_ragdoll(engine.world_mut(), skin, PARTS).expect_err("a presentation skin");
    assert_eq!(errors[0].code, code::RAGDOLL_SWITCH_INVALID);
    assert!(errors[0].message.contains("presentation"), "{errors:?}");
    assert_eq!(engine.world().entity_count(), count);
}

#[test]
fn a_switch_suspends_the_motor_on_the_skins_root() {
    let dir = fixture("motor-root");
    let scene = format!(
        "format: 1\nseed: 3\nphysics:\n  space: free\nentities:\n  - name: enemy\n    components:\n{MESH}{UNIT_TRANSFORM}      Parent:\n        index: 1\n        generation: 0\n  - name: boss\n    components:\n      Transform: {{}}\n      CharacterMotor: {{}}\n"
    );
    let mut engine = engine_with(&dir, &scene);
    let root = EntityId::new(1, 0);
    let suspended = |engine: &Engine| {
        engine
            .world()
            .get::<ludion_physics::CharacterMotorState>(root)
            .unwrap()
            .is_some_and(|state| state.suspended)
    };
    assert!(!suspended(&engine));
    switch_skin_to_ragdoll(engine.world_mut(), skin_id(), PARTS).expect("switches");
    assert!(suspended(&engine), "the switch parked the root's motor");
    engine
        .execute(Command::SimStep(SimStepParams {
            ticks: 3,
            hash: false,
        }))
        .expect("steps");
    let bodies = engine
        .world()
        .resource::<ludion_physics::PhysicsWorld>()
        .expect("physics is installed")
        .body_count();
    assert_eq!(bodies, 2, "only the two parts have bodies, no capsule");
}

#[test]
fn parts_switched_in_for_a_skin_that_died_still_save_and_load() {
    let dir = fixture("save-skin-died");
    let mut engine = Engine::with_project_root(&*dir);
    let scene = format!(
        "format: 1\nseed: 3\nphysics:\n  space: free\nentities:\n  - name: enemy\n    components:\n{MESH}{TRANSFORM}"
    );
    engine.load_inline_scene(&scene).expect("loads");
    let skin = engine.world().entities().next().unwrap();
    switch_skin_to_ragdoll(engine.world_mut(), skin, PARTS).expect("switches");
    engine.world_mut().despawn(skin).unwrap();
    let text = engine.scene_text().expect("the world saves");
    Engine::with_project_root(&*dir)
        .load_inline_scene(&text)
        .expect("the save loads");
}

/// The `SkinBone`s and `Joint`s of `engine`'s world, and each part's pose by name.
fn parts_of(engine: &Engine) -> (usize, usize, Vec<(String, [f32; 3])>) {
    let world = engine.world();
    let ids: Vec<EntityId> = world.entities().collect();
    let count =
        |has: fn(&World, EntityId) -> bool| ids.iter().filter(|&&id| has(world, id)).count();
    let mut poses: Vec<(String, [f32; 3])> = ids
        .iter()
        .filter_map(|&id| {
            let name = world.get::<ludion_engine::Name>(id).unwrap()?.0.clone();
            let at = world.get::<Transform>(id).unwrap()?.translation;
            name.starts_with("enemy/").then_some((name, at))
        })
        .collect();
    poses.sort_by(|a, b| a.0.cmp(&b.0));
    (
        count(|world, id| world.has::<SkinBone>(id)),
        count(|world, id| world.has::<ludion_spatial::Joint>(id)),
        poses,
    )
}

#[test]
fn a_ragdoll_whose_skin_died_is_saved_unpacked_beside_an_untouched_instance() {
    let dir = fixture("save-unpacked");
    std::fs::write(
        dir.join("prop.prefab.yaml"),
        "format: 1\nkind: prefab\nname: prop\nentities:\n  - name: base\n    components:\n      Transform: {}\n",
    )
    .unwrap();
    let scene = format!(
        "{}  - name: lamp\n    prefab: prop.prefab.yaml\n",
        skin_scene(&format!("{MESH}{TRANSFORM}"))
    );
    let mut engine = engine_with(&dir, &scene);
    switch_skin_to_ragdoll(engine.world_mut(), skin_id(), PARTS).expect("switches");
    engine.world_mut().despawn(skin_id()).unwrap();
    let (_, joints, poses) = parts_of(&engine);

    let text = engine.scene_text().expect("the world saves");
    assert!(text.contains("prefab: prop.prefab.yaml"), "{text}");
    assert!(!text.contains("PrefabInstance"), "{text}");
    let loaded = engine_with(&dir, &text);
    assert_eq!(parts_of(&loaded), (0, joints, poses));
    assert_eq!(loaded.scene_text().expect("the reload saves"), text);
}

#[test]
fn a_part_written_by_a_scene_file_stays_when_its_skin_is_removed() {
    let dir = fixture("save-authored");
    let scene = format!(
        "{}  - name: enemy/root\n    components:\n      SkinBone:\n        skin:\n          index: 0\n          generation: 0\n        bone: root\n",
        skin_scene(&format!("{MESH}{TRANSFORM}"))
    );
    let mut engine = engine_with(&dir, &scene);
    engine.world_mut().despawn(skin_id()).unwrap();
    let text = engine.scene_text().expect("the world saves");
    let (bones, _, poses) = parts_of(&engine_with(&dir, &text));
    assert_eq!((bones, poses.len()), (0, 1));
}

/// The `L1249` warnings of a `scene.save` to `path`.
fn save_losses(engine: &mut Engine, path: &str) -> Vec<String> {
    let body = engine
        .execute(Command::SceneSave(
            ludion_protocol::command::SceneSaveParams {
                path: path.into(),
                force: false,
            },
        ))
        .expect("the world saves");
    let ludion_protocol::ResponseBody::SceneSaved { diagnostics, .. } = body.body else {
        panic!("not a save reply");
    };
    diagnostics
        .into_iter()
        .filter(|d| d.code.as_str() == "L1249")
        .map(|d| d.message)
        .collect()
}

#[test]
fn a_save_warns_once_for_a_ragdoll_that_lost_its_skin() {
    let dir = fixture("save-warns");
    let scene = skin_scene(&format!("{MESH}{TRANSFORM}"));
    let mut engine = engine_with(&dir, &scene);
    switch_skin_to_ragdoll(engine.world_mut(), skin_id(), PARTS).expect("switches");
    engine.world_mut().despawn(skin_id()).unwrap();
    let (parts, ..) = parts_of(&engine);
    assert!(parts > 1);
    let text = engine.scene_text().expect("the world saves");

    let warnings = save_losses(&mut engine, "first.yaml");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let expected = format!(
        "the skin of `enemy` was removed: {parts} parts were saved without `SkinBone` as plain \
         entities, without their link to `{PARTS}`"
    );
    assert_eq!(warnings[0], expected);
    assert_eq!(
        std::fs::read_to_string(dir.join("first.yaml")).unwrap(),
        text
    );
    assert_eq!(save_losses(&mut engine, "second.yaml"), warnings);

    let mut loaded = engine_with(&dir, &text);
    assert_eq!(save_losses(&mut loaded, "third.yaml"), Vec::<String>::new());
}

#[test]
fn a_save_warns_for_file_written_parts_only_when_their_skin_is_gone() {
    let dir = fixture("save-warns-authored");
    let bone = |bone: &str| {
        format!(
            "  - name: enemy/{bone}\n    components:\n      SkinBone:\n        skin:\n          index: 0\n          generation: 0\n        bone: {bone}\n"
        )
    };
    let scene = format!(
        "{}{}",
        skin_scene(&format!("{MESH}{TRANSFORM}")),
        bone("root")
    );
    let mut engine = engine_with(&dir, &scene);
    assert_eq!(save_losses(&mut engine, "alive.yaml"), Vec::<String>::new());
    engine.world_mut().despawn(skin_id()).unwrap();
    assert_eq!(
        save_losses(&mut engine, "gone.yaml"),
        ["the skin of `enemy/root` was removed: 1 part was saved without `SkinBone`"]
    );
}

// --- Saving a prefab instance that holds bone parts ----------------------------------------------

/// A skin, a bone part that stands on its own and one held under the skin.
const DOLL: &str = "\
format: 1
kind: prefab
name: doll
entities:
  - name: body
    components:
      Mesh:
        shape:
          asset: \"meshes/rig.mesh.yaml\"
      Transform: {}
  - name: loose
    components:
      SkinBone:
        skin:
          index: 0
          generation: 0
        bone: root
  - name: held
    components:
      SkinBone:
        skin:
          index: 0
          generation: 0
        bone: child
      Parent:
        index: 0
        generation: 0
";

const SHELF: &str = "\
format: 1
kind: prefab
name: shelf
entities:
  - name: inner
    prefab: doll.prefab.yaml
    transform:
      translation:
        - 0.0
        - 3.0
        - 0.0
";

fn doll_world(name: &str, prefab: &str) -> (ScratchDir, Engine) {
    let dir = fixture(name);
    std::fs::write(dir.join("doll.prefab.yaml"), DOLL).unwrap();
    std::fs::write(dir.join("shelf.prefab.yaml"), SHELF).unwrap();
    let scene =
        format!("format: 1\nseed: 3\nentities:\n  - name: d\n    prefab: {prefab}.prefab.yaml\n");
    let engine = engine_with(&dir, &scene);
    (dir, engine)
}

/// Every named entity's translation and rotation.
fn named_poses(engine: &mut Engine) -> Vec<(String, [f32; 3], [f32; 3])> {
    let mut poses: Vec<_> = engine
        .world_mut()
        .query::<(&ludion_engine::Name, &Transform)>()
        .map(|(name, at)| (name.0.clone(), at.translation, at.rotation))
        .collect();
    poses.sort_by(|a, b| a.0.cmp(&b.0));
    poses
}

fn named(engine: &mut Engine, name: &str) -> EntityId {
    engine
        .world_mut()
        .query_ids::<(&ludion_engine::Name,)>()
        .find(|(_, (held,))| held.0 == name)
        .map(|(id, _)| id)
        .expect("a named part")
}

fn shift(engine: &mut Engine, name: &str, by: [f32; 3], yaw: f32) {
    let id = named(engine, name);
    let mut at = transform(engine, id);
    for (value, by) in at.translation.iter_mut().zip(by) {
        *value += by;
    }
    at.rotation[1] += yaw;
    engine.world_mut().insert(id, at).unwrap();
}

/// Saves, checks the save left the world alone and settles, and reloads: the text and whether every
/// pose came back.
fn saved_and_reloaded(dir: &Path, engine: &mut Engine) -> String {
    let before = named_poses(engine);
    let hash = engine.world_hash().unwrap();
    let text = engine.scene_text().expect("the world saves");
    assert_eq!(engine.world_hash().unwrap(), hash);
    let mut loaded = engine_with(dir, &text);
    let after = named_poses(&mut loaded);
    assert_eq!(after.len(), before.len(), "{text}");
    for ((name, was_at, was_turned), (_, at, turned)) in before.iter().zip(&after) {
        for (was, is) in was_at.iter().chain(was_turned).zip(at.iter().chain(turned)) {
            assert!((was - is).abs() < 1e-3, "{name}: {was} became {is}\n{text}");
        }
    }
    assert_eq!(loaded.scene_text().expect("the reload saves"), text);
    text
}

#[test]
fn an_untouched_instance_with_bone_parts_saves_no_pose() {
    for prefab in ["doll", "shelf"] {
        let (dir, mut engine) = doll_world(&format!("save-still-{prefab}"), prefab);
        let text = saved_and_reloaded(&dir, &mut engine);
        assert!(!text.contains("overrides"), "{text}");
    }
}

#[test]
fn a_moved_bone_part_whose_prefab_places_it_keeps_its_pose() {
    let dir = fixture("save-authored-part");
    let placed = DOLL.replace(
        "  - name: loose\n    components:\n",
        "  - name: loose\n    components:\n      Transform: {}\n",
    );
    std::fs::write(dir.join("doll.prefab.yaml"), placed).unwrap();
    let mut engine = engine_with(
        &dir,
        "format: 1\nseed: 3\nentities:\n  - name: d\n    prefab: doll.prefab.yaml\n",
    );
    shift(&mut engine, "d/loose", [1.0, 2.0, 0.5], 30.0);
    let text = saved_and_reloaded(&dir, &mut engine);
    assert!(text.contains("loose:"), "{text}");
}

#[test]
fn an_instance_moved_as_a_whole_saves_no_bone_pose() {
    let (dir, mut engine) = doll_world("save-whole", "doll");
    shift(&mut engine, "d/body", [4.0, 0.0, 0.0], 0.0);
    shift(&mut engine, "d/loose", [4.0, 0.0, 0.0], 0.0);
    let text = saved_and_reloaded(&dir, &mut engine);
    assert!(!text.contains("overrides"), "{text}");
}

#[test]
fn a_skin_moved_alone_leaves_the_loose_part_and_takes_the_held_one() {
    let (dir, mut engine) = doll_world("save-skin-moved", "doll");
    shift(&mut engine, "d/body", [0.0, 0.0, 2.0], 0.0);
    let text = saved_and_reloaded(&dir, &mut engine);
    assert!(text.contains("loose:"), "{text}");
    assert!(!text.contains("held:"), "{text}");
}

#[test]
fn a_moved_bone_part_of_a_nested_or_turned_instance_keeps_its_pose() {
    for (prefab, part) in [("shelf", "d/inner/loose"), ("doll", "d/loose")] {
        let (dir, mut engine) = doll_world(&format!("save-part-{prefab}"), prefab);
        shift(&mut engine, part, [1.0, 2.0, 0.5], 30.0);
        let text = saved_and_reloaded(&dir, &mut engine);
        assert!(text.contains("loose:"), "{text}");
    }

    let (dir, _) = doll_world("save-turned", "doll");
    let turned = "format: 1\nseed: 3\nentities:\n  - name: d\n    prefab: doll.prefab.yaml\n    \
                  transform:\n      translation:\n        - 1.0\n        - 0.0\n        - 0.0\n      \
                  rotation:\n        - 0.0\n        - 37.0\n        - 0.0\n";
    let mut engine = engine_with(&dir, turned);
    shift(&mut engine, "d/loose", [0.3, 1.0, 0.0], 11.0);
    saved_and_reloaded(&dir, &mut engine);
}

#[test]
fn a_held_part_follows_a_moved_skin_whose_bones_are_rotated() {
    let dir = fixture("save-rotated-bones");
    let joint = |name: &str, parent: Option<u32>, translation, rotation| MeshJoint {
        name: name.to_string(),
        parent,
        rest: JointRest {
            translation,
            rotation,
            scale: [1.0, 1.0, 1.0],
        },
        inverse_bind: identity16(),
    };
    let rig = MeshDocument {
        positions: vec![0.0; 3],
        skin: Some(MeshSkin {
            joints: vec![
                joint("root", None, [0.1, 0.7, 0.3], quat_deg_z(17.0)),
                joint("child", Some(0), [0.3, 1.1, 0.2], quat_deg_z(45.0)),
            ],
            weights: vec![1.0, 0.0, 0.0, 0.0],
            bone_indices: vec![0, 0, 0, 0],
        }),
        ..MeshDocument::default()
    };
    std::fs::write(
        dir.join("meshes/rig.mesh.yaml"),
        ludion_scene::emit_mesh(&rig),
    )
    .unwrap();
    std::fs::write(dir.join("doll.prefab.yaml"), DOLL).unwrap();
    let scene = "format: 1\nseed: 3\nentities:\n  - name: d\n    prefab: doll.prefab.yaml\n";
    let mut engine = engine_with(&dir, scene);
    shift(&mut engine, "d/body", [4.0, 0.0, 0.0], 0.0);
    let text = saved_and_reloaded(&dir, &mut engine);
    assert!(!text.contains("held:"), "{text}");
}

// --- Applying an instance whose bone parts have fallen -------------------------------------------

/// Two falling bone parts and their skin, the first part the instance's anchor.
const FALLING: &str = "\
format: 1
kind: prefab
name: falling
entities:
  - name: hip
    components:
      SkinBone:
        skin:
          index: 2
          generation: 0
        bone: root
      Collider:
        shape:
          sphere:
            radius: 0.1
        body:
          rigid:
            mass: 1.0
  - name: top
    components:
      SkinBone:
        skin:
          index: 2
          generation: 0
        bone: child
      Collider:
        shape:
          sphere:
            radius: 0.1
        body:
          rigid:
            mass: 1.0
  - name: body
    components:
      Mesh:
        shape:
          asset: \"meshes/rig.mesh.yaml\"
      Transform: {}
";

const FALLING_SCENE: &str = "format: 1\nseed: 3\nphysics:\n  space: free\nentities:\n  - name: d\n    prefab: falling.prefab.yaml\n";

/// The fallen instance, its prefab file written as an apply writes one, and the root's id.
fn lying(name: &str) -> (ScratchDir, Engine, EntityId) {
    let dir = fixture(name);
    let registry_of = Engine::builder().project_root(&*dir).build().unwrap();
    let document = ludion_scene::parse_prefab(FALLING).expect("parses");
    let canonical = ludion_scene::emit_prefab(&document, registry_of.registry());
    std::fs::write(dir.join("falling.prefab.yaml"), canonical).unwrap();
    let mut engine = engine_with(&dir, FALLING_SCENE);
    let start = named_poses(&mut engine);
    for _ in 0..60 {
        engine.advance_live();
    }
    assert_ne!(start, named_poses(&mut engine), "it fell");
    let hip = named(&mut engine, "d/hip");
    (dir, engine, hip)
}

fn falling_text(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("falling.prefab.yaml")).unwrap()
}

/// The [`lying`] instance with `top`'s mass changed.
fn fallen(name: &str) -> (ScratchDir, Engine, EntityId) {
    let (dir, mut engine, hip) = lying(name);
    let top = named(&mut engine, "d/top");
    let heavier: Collider = serde_json::from_value(serde_json::json!({
        "shape": { "sphere": { "radius": 0.1 } },
        "body": { "rigid": { "mass": 3.0 } }
    }))
    .unwrap();
    engine.world_mut().insert(top, heavier).unwrap();
    (dir, engine, hip)
}

fn mass_of_top(engine: &mut Engine) -> String {
    let top = named(engine, "d/top");
    format!(
        "{:?}",
        engine.world().get::<Collider>(top).unwrap().unwrap()
    )
}

#[test]
fn applying_a_fallen_instance_writes_the_change_and_no_fallen_pose() {
    let (dir, mut engine, hip) = fallen("apply-fallen");
    let before = falling_text(&dir);
    let applied = engine.apply_prefab(hip, None).expect("applies");
    assert_eq!(applied.parts, vec!["top".to_owned()]);
    // `top` is the last part with a mass.
    let at = before.rfind("mass: 1.0").expect("a mass");
    let mut expected = before.clone();
    expected.replace_range(at..at + "mass: 1.0".len(), "mass: 3.0");
    assert_eq!(falling_text(&dir), expected);

    let mut fresh = engine_with(&dir, FALLING_SCENE);
    let mut authored = engine_with(&dir, FALLING_SCENE);
    assert_eq!(named_poses(&mut fresh), named_poses(&mut authored));
    assert!(
        (named_poses(&mut fresh)[2].1[1] - 1.0).abs() < 1e-3,
        "top stands"
    );
    assert!(mass_of_top(&mut fresh).contains("3.0"));
    // The fallen instance keeps its pose as the scene's own.
    saved_and_reloaded(&dir, &mut engine);
}

#[test]
fn an_apply_that_names_a_fallen_part_writes_its_pose() {
    let (dir, mut engine, hip) = fallen("apply-fallen-named");
    let lain = named_poses(&mut engine);
    let applied = engine
        .apply_prefab(hip, Some(&["top".to_owned()]))
        .expect("applies");
    assert_eq!(applied.parts, vec!["top".to_owned()]);

    let mut fresh = engine_with(&dir, FALLING_SCENE);
    let spawned = named_poses(&mut fresh);
    for axis in 0..3 {
        assert!((spawned[2].1[axis] - lain[2].1[axis]).abs() < 1e-3);
    }
    saved_and_reloaded(&dir, &mut engine);
}

#[test]
fn applying_a_fallen_instance_nobody_edited_leaves_the_prefab_file_alone() {
    let (dir, mut engine, hip) = lying("apply-fallen-unedited");
    let before = falling_text(&dir);
    let applied = engine.apply_prefab(hip, None).expect("applies");
    assert_eq!(falling_text(&dir), before);
    assert!(applied.parts.is_empty() && applied.removed.is_empty());
}

// --- Untouched local bits that a load would not reproduce ----------------------------------------

fn save_doll(name: &str, prefab: &str, text: &str, placed: &str) -> (ScratchDir, Engine) {
    let dir = fixture(name);
    std::fs::write(dir.join("doll.prefab.yaml"), text).unwrap();
    let shelf = SHELF.replace(
        "        - 0.0\n        - 3.0\n        - 0.0\n",
        "        - 0.0\n        - 3.0\n        - 0.0\n      scale:\n        - 2.0\n        - 1.0\n        - 0.5\n",
    );
    std::fs::write(dir.join("shelf.prefab.yaml"), shelf).unwrap();
    let scene = format!(
        "format: 1\nseed: 3\nentities:\n  - name: d\n    prefab: {prefab}.prefab.yaml\n{placed}"
    );
    let engine = engine_with(&dir, &scene);
    (dir, engine)
}

/// `name`'s `Parent` replaced by `parent`, its local `Transform` kept.
fn hang(engine: &mut Engine, name: &str, parent: &str) {
    let (part, parent) = (named(engine, name), named(engine, parent));
    engine.world_mut().insert(part, Parent(parent)).unwrap();
}

/// A case's name, its prefab, the doll's text, the entry's placement and the edit.
type Case = (
    &'static str,
    &'static str,
    String,
    &'static str,
    fn(&mut Engine),
);

#[test]
fn a_held_part_that_a_load_would_pose_elsewhere_keeps_its_pose() {
    let linked = DOLL.replace(
        "  - name: held\n",
        "  - name: link\n    components:\n      Transform:\n        translation:\n          - 0.4\n          - 0.0\n          - 0.0\n      Parent:\n        index: 0\n        generation: 0\n  - name: held\n",
    );
    let linked = linked.replace(
        "        bone: child\n      Parent:\n        index: 0\n",
        "        bone: child\n      Parent:\n        index: 2\n",
    );
    let away = "    transform:\n      translation:\n        - 3.0\n        - 4.0\n        - 0.0\n";
    // Without `loose`, the root bone is free for `held` to take.
    let lone = DOLL.replace(
        "  - name: loose\n    components:\n      SkinBone:\n        skin:\n          index: 0\n          generation: 0\n        bone: root\n",
        "",
    );
    assert_ne!(lone, DOLL);
    let cases: [Case; 5] = [
        ("uneven", "shelf", DOLL.to_owned(), "", |engine| {
            shift(engine, "d/inner/body", [0.0; 3], 30.0);
        }),
        ("bone", "doll", lone, "", |engine| {
            let held = named(engine, "d/held");
            let mut bone = engine
                .world()
                .get::<SkinBone>(held)
                .unwrap()
                .unwrap()
                .clone();
            bone.bone = "root".to_owned();
            engine.world_mut().insert(held, bone).unwrap();
        }),
        ("mesh", "doll", DOLL.to_owned(), "", |engine| {
            let body = named(engine, "d/body");
            let mesh: Mesh = serde_json::from_value(serde_json::json!({
                "shape": { "asset": "meshes/other.mesh.yaml" }
            }))
            .unwrap();
            engine.world_mut().insert(body, mesh).unwrap();
        }),
        ("reparented", "doll", DOLL.to_owned(), away, |engine| {
            hang(engine, "d/loose", "d/body");
        }),
        ("unlinked", "doll", linked, "", |engine| {
            hang(engine, "d/held", "d/body");
        }),
    ];
    let mut failed = Vec::new();
    for (case, prefab, text, placed, edit) in cases {
        let (dir, mut engine) = save_doll(&format!("save-{case}"), prefab, &text, placed);
        if case == "mesh" {
            // The same bones, the child one higher.
            let rig = std::fs::read_to_string(dir.join("meshes/rig.mesh.yaml")).unwrap();
            let mut other = ludion_scene::parse_mesh(&rig).expect("parses");
            other.skin.as_mut().unwrap().joints[1].rest.translation = [0.0, 2.2, 0.0];
            let other = ludion_scene::emit_mesh(&other);
            std::fs::write(dir.join("meshes/other.mesh.yaml"), other).unwrap();
        }
        edit(&mut engine);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            saved_and_reloaded(&dir, &mut engine)
        }));
        if outcome.is_err() {
            failed.push(case);
        }
    }
    assert!(failed.is_empty(), "moved by a reload: {failed:?}");
}

#[test]
fn a_held_part_moved_by_a_millionth_is_written() {
    let (dir, mut engine) = doll_world("save-millionth", "doll");
    shift(&mut engine, "d/held", [1e-6, 0.0, 0.0], 0.0);
    let text = saved_and_reloaded(&dir, &mut engine);
    assert!(text.contains("held:"), "{text}");
}
