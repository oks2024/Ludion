//! A character looks through its own children through the real `Transform` hierarchy and a scene
//! file, `move_character` called from a game system. Each case is compared with the same scene
//! without the child.

use ludion_core::ids::EntityId;
use ludion_core::math::sin_cos;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    Engine, Name, Transform, move_character, move_character_with, root_motion_delta,
};
use ludion_physics::{CharacterMotor, CharacterMotorState, MoveConstraint};
use ludion_scene::{JointRest, MeshDocument, MeshJoint, MeshSkin};
use std::path::{Path, PathBuf};

const TICKS: usize = 150;

fn scene(child: &str) -> String {
    format!(
        "format: 1
seed: 5
physics:
  space: free
  layers:
    - name: ghost
    - name: walker
      ignores:
        - ghost
entities:
  - name: floor
    components:
      Transform:
        translation:
          - 0.0
          - -0.5
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 30.0
              - 0.5
              - 30.0
        body: static
  - name: hero
    components:
      Transform:
        translation:
          - 0.0
          - 0.01
          - 0.0
      CharacterMotor:
        radius: 0.28
        height: 0.9
        layer: walker
{child}"
    )
}

/// An entity under entity `parent`, at `local`, with the `Collider` block `collider` when not empty.
fn entity(name: &str, parent: usize, local: [f32; 3], collider: &str) -> String {
    format!(
        "  - name: {name}
    components:
      Parent:
        index: {parent}
        generation: 0
      Transform:
        translation:
          - {:?}
          - {:?}
          - {:?}
{collider}",
        local[0], local[1], local[2]
    )
}

fn sphere(radius: f32, extra: &str) -> String {
    format!(
        "      Collider:
        shape:
          sphere:
            radius: {radius:?}
        body: kinematic
{extra}"
    )
}

fn cuboid(half: [f32; 3]) -> String {
    format!(
        "      Collider:
        shape:
          box:
            half_extents:
              - {:?}
              - {:?}
              - {:?}
        body: kinematic
",
        half[0], half[1], half[2]
    )
}

fn hero_of(world: &World) -> EntityId {
    world
        .entities()
        .find(|&id| {
            world
                .get::<Name>(id)
                .ok()
                .flatten()
                .is_some_and(|name| name.0 == "hero")
        })
        .expect("the scene has a hero")
}

/// Walks a circle, turning the hero's `Transform` to face its step.
fn circle(world: &mut World, ctx: &SystemCtx) {
    let hero = hero_of(world);
    if world.get::<CharacterMotor>(hero).ok().flatten().is_none() {
        return;
    }
    let yaw = ctx.frame.as_u64() as f32 * 2.0 / 60.0;
    world.get_mut::<Transform>(hero).unwrap().unwrap().rotation = [0.0, yaw.to_degrees(), 0.0];
    let (s, c) = sin_cos(yaw);
    let _ = move_character(world, hero, [-s * 0.05, -0.05, -c * 0.05]);
}

fn straight(world: &mut World, _ctx: &SystemCtx) {
    let hero = hero_of(world);
    let _ = move_character(world, hero, [0.0, -0.05, -0.05]);
}

fn fresh_dir(tag: &str) -> PathBuf {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("ludion-own-children-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(tag: &str, child: &str, walk: fn(&mut World, &SystemCtx)) -> Vec<([f32; 3], bool)> {
    play(fresh_dir(tag), &scene(child), walk)
}

/// The hero's feet and grounded flag after each tick.
fn play(dir: PathBuf, scene: &str, walk: fn(&mut World, &SystemCtx)) -> Vec<([f32; 3], bool)> {
    let mut engine = Engine::builder()
        .project_root(dir)
        .system("walk", walk)
        .build()
        .expect("boots");
    engine.load_inline_scene(scene).expect("loads");
    (0..TICKS)
        .map(|_| {
            engine.advance_live();
            let world = engine.world_mut();
            let hero = hero_of(world);
            let at = world.get::<Transform>(hero).unwrap().unwrap().translation;
            let grounded = world
                .get::<CharacterMotorState>(hero)
                .ok()
                .flatten()
                .is_some_and(|state| state.grounded);
            (at, grounded)
        })
        .collect()
}

fn cases() -> Vec<(&'static str, String)> {
    vec![
        (
            "hurtbox sphere",
            entity("hurt", 1, [0.0, 0.45, 0.0], &sphere(0.3, "")),
        ),
        (
            "shield 0.01 ahead",
            entity("shield", 1, [0.0, 0.5, -0.34], &cuboid([0.3, 0.3, 0.05])),
        ),
        (
            "shield 0.03 ahead",
            entity("shield", 1, [0.0, 0.5, -0.36], &cuboid([0.3, 0.3, 0.05])),
        ),
        (
            "shield 0.1 ahead",
            entity("shield", 1, [0.0, 0.5, -0.43], &cuboid([0.3, 0.3, 0.05])),
        ),
        (
            "prop at hand",
            entity("prop", 1, [0.35, 0.5, -0.25], &sphere(0.1, "")),
        ),
        ("foot sphere", entity("foot", 1, [0.0; 3], &sphere(0.1, ""))),
        (
            "grandchild hurtbox",
            format!(
                "{}{}",
                entity("mid", 1, [0.0, 0.45, 0.0], ""),
                entity("hurt", 2, [0.0; 3], &sphere(0.3, ""))
            ),
        ),
        (
            "CONTROL sensor hurtbox",
            entity(
                "hurt",
                1,
                [0.0, 0.45, 0.0],
                &sphere(0.3, "        sensor: true\n"),
            ),
        ),
        (
            "CONTROL ignored-layer hurtbox",
            entity(
                "hurt",
                1,
                [0.0, 0.45, 0.0],
                &sphere(0.3, "        layer: ghost\n"),
            ),
        ),
    ]
}

#[test]
fn own_children_never_change_the_motion_through_the_transform_hierarchy() {
    let mut failures = Vec::new();
    for (walk_name, walk) in [
        ("straight", straight as fn(&mut World, &SystemCtx)),
        ("circle", circle),
    ] {
        let bare = run(&format!("bare-{walk_name}"), "", walk);
        for (index, (name, child)) in cases().into_iter().enumerate() {
            let with = run(&format!("{index}-{walk_name}"), &child, walk);
            if bare != with {
                if name.starts_with("CONTROL") {
                    panic!("a control changed the motion: {walk_name} {name}");
                }
                failures.push(format!("{walk_name} {name}"));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The hero's extra components after its `CharacterMotor`, then `child`.
fn hero_with(components: &str, child: &str) -> String {
    scene(&format!("{components}{child}"))
}

/// Plays `components` on the hero with and without `child`, which must change nothing, and returns
/// how far the hero got.
fn unchanged(
    tag: &str,
    files: fn(&Path),
    components: &str,
    child: &str,
    walk: fn(&mut World, &SystemCtx),
) -> f32 {
    let traced = |label: &str, child: &str| {
        let dir = fresh_dir(&format!("{tag}-{label}"));
        files(&dir);
        play(dir, &hero_with(components, child), walk)
    };
    let bare = traced("bare", "");
    assert_eq!(traced("child", child), bare, "{tag}");
    let at = bare.last().expect("ticked").0;
    at[0].abs().max(at[2].abs())
}

fn shield() -> String {
    entity("shield", 1, [0.0, 0.5, -0.36], &cuboid([0.3, 0.3, 0.05]))
}

fn lane_path(dir: &Path) {
    std::fs::write(
        dir.join("lane.path.yaml"),
        "format: 1
kind: path
name: lane
interpolation: linear
closed: false
points:
  - - 0.4
    - 0.0
    - 2.0
  - - 0.4
    - 0.0
    - -20.0
",
    )
    .unwrap();
}

#[test]
fn a_lane_rider_looks_through_its_child() {
    let lane = "      LaneConstraint:
        path: lane.path.yaml
        engaged: true
";
    let got = unchanged("lane", lane_path, lane, &shield(), straight);
    assert!(got > 1.0, "the rider must travel: {got}");
}

/// Holds the motor to `x = 0` with a pull back from where the move left it.
struct Plane;

impl MoveConstraint for Plane {
    fn project(&mut self, _feet: [f32; 3], step: [f32; 3]) -> [f32; 3] {
        [0.0, step[1], step[2]]
    }

    fn correction(&mut self, feet: [f32; 3]) -> [f32; 3] {
        [-feet[0], 0.0, 0.0]
    }
}

fn constrained(world: &mut World, _ctx: &SystemCtx) {
    let hero = hero_of(world);
    let _ = move_character_with(world, hero, [0.02, -0.05, -0.05], Some(&mut Plane));
}

#[test]
fn a_move_constraint_looks_through_the_child() {
    let got = unchanged("constraint", |_| {}, "", &shield(), constrained);
    assert!(got > 1.0, "the motor must travel: {got}");
}

fn walk_assembly(dir: &Path) {
    let files = [
        (
            "models/body.assembly.yaml",
            "format: 1
kind: assembly
name: body
size:
  - 1
  - 1
  - 1
palette:
  A:
    color:
      - 1.0
      - 0.0
      - 0.0
      - 1.0
parts:
  - name: body
    file: parts/cell.part.yaml
    place:
      - 0
      - 0
      - 0
clips:
  walk: anims/walk.anim.yaml
",
        ),
        (
            "models/parts/cell.part.yaml",
            "format: 1
kind: part
size:
  - 1
  - 1
  - 1
slices:
  -
    - \"A\"
",
        ),
        (
            "models/anims/walk.anim.yaml",
            "format: 1
kind: animation
duration: 1.0
loop: true
tracks:
  body:
    rotation:
      - t: 0.0
        v:
          - 0.0
          - 0.0
          - 0.0
      - t: 1.0
        v:
          - 0.0
          - 30.0
          - 0.0
  \"$root\":
    translation:
      - t: 0.0
        v:
          - 0.0
          - 0.0
          - 0.0
      - t: 1.0
        v:
          - 0.0
          - 0.0
          - -2.0
",
        ),
    ];
    for (rel, text) in files {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

fn root_walk(world: &mut World, ctx: &SystemCtx) {
    let hero = hero_of(world);
    let step = root_motion_delta(world, hero, ctx).map_or([0.0; 3], |motion| motion.translation);
    let _ = move_character(world, hero, [step[0], -0.05, step[2]]);
}

#[test]
fn root_motion_looks_through_the_child() {
    let body = "      Mesh:
        shape:
          assembly: models/body.assembly.yaml
      Animation:
        clip: walk
";
    let got = unchanged("root-motion", walk_assembly, body, &shield(), root_walk);
    assert!(got > 1.0, "the root track must carry the motor: {got}");
}

/// A two-joint skin, `child` one metre over `root` and rolled 45 degrees.
fn rig(dir: &Path) {
    let (s, c) = sin_cos(std::f32::consts::FRAC_PI_8);
    let joint = |name: &str, parent, y, rotation| {
        let mut inverse_bind = [0.0; 16];
        for i in 0..4 {
            inverse_bind[i * 5] = 1.0;
        }
        MeshJoint {
            name: name.to_string(),
            parent,
            rest: JointRest {
                translation: [0.0, y, 0.0],
                rotation,
                scale: [1.0; 3],
            },
            inverse_bind,
        }
    };
    let doc = MeshDocument {
        positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        skin: Some(MeshSkin {
            joints: vec![
                joint("root", None, 0.0, [0.0, 0.0, 0.0, 1.0]),
                joint(
                    "child",
                    Some(0),
                    1.0,
                    [0.0, 0.0, f64::from(s), f64::from(c)],
                ),
            ],
            weights: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0],
            bone_indices: vec![0; 12],
        }),
        indices: vec![0, 1, 2],
        ..MeshDocument::default()
    };
    std::fs::write(dir.join("rig.mesh.yaml"), ludion_scene::emit_mesh(&doc)).unwrap();
}

#[test]
fn a_child_on_a_joint_socket_is_looked_through() {
    let mesh = "      Mesh:
        shape:
          asset: \"rig.mesh.yaml\"
";
    // In the socket's frame: chest height, just ahead of the capsule.
    let socketed = format!(
        "{}      ParentJoint:
        joint: child
",
        entity("socketed", 1, [-0.3889, -0.3889, -0.45], &sphere(0.15, ""))
    );
    let got = unchanged("socket", rig, mesh, &socketed, straight);
    assert!(got > 1.0, "the motor must travel: {got}");
}
