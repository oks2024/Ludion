//! The kept motion table against the full walk it stands for, and what it costs.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;

use ludion_core::ids::EntityId;
use ludion_core::math::glam::{Mat4, Vec3};
use ludion_core::rng::DeterministicRng;
use ludion_core::time::{GameClock, SimTime, TickRate};
use ludion_ecs::{PRESENTATION_BASE, Parent, SystemCtx, World, is_presentation};
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_renderer::{CameraMotion, MeshInstance, MeshMotion, MotionData, RenderScene};

use crate::Engine;
use crate::components::{
    Camera, CameraOffset, Mesh, MeshGrid, Name, ParentJoint, PostProcess, RenderView, Static,
    Transform, Visibility,
};
use crate::entity_list::EntityList;
use crate::extract::{RenderPose, render_pose_with, resolve_camera, single_camera, socket_key};
use crate::hierarchy::{FrameVisibility, MAX_HIERARCHY_DEPTH, WorldAffines};
use crate::interpolation::NoInterpolate;
use crate::parent_joint::tests::{rig_dir, skin_and_child};
use crate::tick_motion::{
    MotionWatch, TickCamera, TickMotion, after_tick, before_tick, motion as motion_of, owner_runs,
};

type Poses = BTreeMap<EntityId, (EntityId, RenderPose)>;

fn from_json<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> T {
    serde_json::from_value(value).expect("a component")
}

/// The reference: every mesh carrier of the world, posed from scratch.
fn walk(world: &World, origin: Vec3) -> Poses {
    let ids = EntityList::of(world);
    let visibility = FrameVisibility::of(world, &ids);
    let sockets = world.component_count::<ParentJoint>() != 0;
    let types = [
        std::any::TypeId::of::<Mesh>(),
        std::any::TypeId::of::<MeshGrid>(),
    ];
    let transforms = world.read_column::<Transform>();
    let mut affines = WorldAffines::at(origin);
    let mut out = Poses::new();
    for (_, id) in ids.with_any(world, &types) {
        if world.has::<Static>(id) || visibility.hidden(id) {
            continue;
        }
        let key = if sockets { socket_key(world, id) } else { id };
        let pose = render_pose_with(&transforms, world, &mut affines, key);
        out.insert(id, (key, pose));
    }
    out
}

fn camera_of_all(world: &World, origin: Vec3) -> Option<TickCamera> {
    let ids = EntityList::of(world);
    let entity = single_camera(world, &ids).ok()?;
    let camera = resolve_camera(world, &ids, (1, 1), None, origin).ok()?;
    Some((entity, camera))
}

fn same(a: (EntityId, RenderPose), b: (EntityId, RenderPose)) -> bool {
    let bits = |pose: RenderPose| pose.model().to_cols_array().map(f32::to_bits);
    a.0 == b.0 && a.1 == b.1 && bits(a.1) == bits(b.1)
}

/// What a test hands [`motion_of`] in place of an extract.
struct Synthetic {
    scene: RenderScene,
    owners: Vec<EntityId>,
    static_count: usize,
}

/// One to three meshes per entry of the full walk, ascending by owner, behind a static prefix.
fn synthetic(world: &World, template: MeshInstance, rng: &mut DeterministicRng) -> Synthetic {
    let kept = world.resource::<TickMotion>().expect("armed");
    let origin = kept.kept.origin();
    let mut scene = RenderScene::empty((1, 1));
    let origins = [
        Vec3::ZERO,
        Vec3::new(1024.0, 0.0, -1024.0),
        Vec3::new(-3.5, 2.25, 7.0),
    ];
    scene.origin = origins[rng.gen_range_usize(0..origins.len())];
    let static_count = rng.gen_range_usize(0..3);
    let mut meshes = vec![template; static_count];
    let mut owners = Vec::new();
    let shift = Mat4::from_translation(origin - scene.origin);
    for (id, (_, pose)) in walk(world, origin) {
        for part in 0..rng.gen_range_u32(1..4) {
            let mut mesh = template;
            mesh.model = shift * pose.model() * Mat4::from_translation(Vec3::X * part as f32);
            mesh.viewmodel = rng.gen_range_u32(0..10) == 0;
            meshes.push(mesh);
            owners.push(id);
        }
    }
    scene.meshes = meshes.into();
    Synthetic {
        scene,
        owners,
        static_count,
    }
}

/// The camera and mesh motion of an extract that walks every owner, re-checks every moved pose and
/// resolves the camera over every entity.
fn reference(
    world: &World,
    synthetic: &Synthetic,
    tick: u64,
    view_override: bool,
) -> (Option<CameraMotion>, Vec<MeshMotion>) {
    let Synthetic {
        scene,
        owners,
        static_count,
    } = synthetic;
    let mut meshes = Vec::new();
    let state = world.resource::<TickMotion>().expect("armed");
    let Some(resolved) = state.resolved.as_ref().filter(|r| r.tick == tick) else {
        return (None, meshes);
    };
    let origin = state.kept.origin();
    let camera = if view_override {
        CameraMotion::between(&scene.camera, &scene.camera)
    } else if camera_of_all(world, origin) == resolved.drawn {
        resolved.camera
    } else {
        None
    };
    if camera.is_none() {
        return (camera, meshes);
    }
    let into_scene = origin - scene.origin;
    let shifted = |mut pose: Mat4| {
        pose.w_axis += into_scene.extend(0.0);
        pose
    };
    let transforms = world.read_column::<Transform>();
    let mut poses = WorldAffines::at(origin);
    let tail = scene.meshes.slice(*static_count..);
    for (offset, (&owner, mesh)) in owners.iter().zip(tail.iter()).enumerate() {
        if mesh.viewmodel {
            continue;
        }
        let Ok(at) = resolved.moved.binary_search_by_key(&owner, |m| m.id) else {
            continue;
        };
        let m = &resolved.moved[at];
        if render_pose_with(&transforms, world, &mut poses, m.key) != m.now {
            continue;
        }
        let index = (static_count + offset) as u32;
        meshes.extend(MeshMotion::between(
            index,
            mesh.model,
            shifted(m.prev.model()),
            shifted(m.now.model()),
        ));
    }
    meshes.sort_unstable_by_key(|m| m.mesh);
    (camera, meshes)
}

/// Asserts that [`motion_of`] is the [`reference`] bit for bit, and returns how much it moves: the
/// meshes, and the camera counted once.
fn same_motion(world: &World, synthetic: &Synthetic, tick: u64, view_override: bool) -> usize {
    let now = SimTime::from_ticks(tick, TickRate::hz_of(60));
    let data = motion_of(
        world,
        &synthetic.scene,
        &synthetic.owners,
        synthetic.static_count,
        &[],
        now,
        view_override,
        &EntityList::of(world),
    )
    .expect("authored");
    let want = reference(world, synthetic, tick, view_override);
    // `Debug` prints every float so that it reads back to the same bits.
    assert_eq!(
        format!("{:?}", (data.camera, &data.meshes)),
        format!("{want:?}"),
        "tick {tick}, view override {view_override}"
    );
    data.meshes.len() + usize::from(data.camera.is_some())
}

/// A mesh to copy, as an extract makes one.
fn template() -> MeshInstance {
    extract(&mut engine_of(&[])).meshes.to_vec()[0]
}

/// What the paused edits of the random run have covered.
#[derive(Default)]
struct Covered {
    moving: u32,
    removed: u32,
    awaited: u32,
    /// A calm run: compares with nothing written that move a mesh.
    quiet: u32,
    /// A calm run: compares where an edit ended the quiet and removed motion.
    ended: u32,
    /// A calm run: ticks begun with the camera the last one drew.
    reused: u32,
}

struct Fuzz {
    rng: DeterministicRng,
    world: World,
    /// Every id ever handed out, dead ones included.
    all: Vec<EntityId>,
    camera: EntityId,
    /// A second camera, so the scene has none it can resolve.
    second: Option<EntityId>,
    look: EntityId,
    skin: EntityId,
    /// A run with no `ParentJoint` and no `Parent` naming a dead entity, so that only a write
    /// stops the kept poses and camera from standing.
    calm: bool,
    /// In a calm run, a presentation entity that carries a `CameraOffset` and nothing else.
    offset: Option<EntityId>,
    /// Holds the skinned mesh the `ParentJoint` rests are read from.
    rig: PathBuf,
    /// Whether the rests are read from there, else from a project without that mesh.
    rigged: bool,
    /// The last lone write, to put back.
    undo: Option<(EntityId, Transform)>,
    /// Spawns that issued an id some `Parent` already named.
    awaited: u32,
}

impl Fuzz {
    fn new(seed: u64, calm: bool) -> Self {
        let dir = rig_dir("tick-motion-oracle");
        let mut world = World::new();
        world.insert_resource(GameClock::default());
        crate::parent_joint::install(&mut world, &dir);
        let look = world.spawn();
        let blur: PostProcess = from_json(serde_json::json!({ "motion_blur": { "shutter": 0.5 } }));
        world.insert(look, blur).unwrap();
        let (skin, child) = skin_and_child(&mut world, "child");
        let offset = calm.then(|| world.spawn_presentation());
        if calm {
            world.remove::<ParentJoint>(child).unwrap();
        }
        let mut fuzz = Self {
            rng: DeterministicRng::new(seed),
            world,
            all: vec![look, skin, child],
            camera: look,
            second: None,
            look,
            skin,
            calm,
            offset,
            rig: dir,
            rigged: true,
            undo: None,
            awaited: 0,
        };
        fuzz.new_camera();
        fuzz.all.extend(offset);
        for _ in 0..30 {
            fuzz.spawn();
        }
        fuzz
    }

    fn new_camera(&mut self) {
        let id = self.world.spawn();
        // A camera with no `Transform` is read from its `Camera` alone.
        if !(self.calm && self.chance(50)) {
            self.world.insert(id, Transform::default()).unwrap();
        }
        self.world.insert(id, Camera::default()).unwrap();
        self.camera = id;
        self.all.push(id);
    }

    fn chance(&mut self, percent: u32) -> bool {
        self.rng.gen_range_u32(0..100) < percent
    }

    /// A live entity other than the one that authors the blur and the bare offset one.
    fn pick(&mut self) -> Option<EntityId> {
        let live: Vec<EntityId> = self
            .all
            .iter()
            .copied()
            .filter(|&id| id != self.look && Some(id) != self.offset && self.world.is_alive(id))
            .collect();
        (!live.is_empty()).then(|| live[self.rng.gen_range_usize(0..live.len())])
    }

    fn any_id(&mut self) -> EntityId {
        let at = self.rng.gen_range_usize(0..self.all.len());
        self.all[at]
    }

    /// An id no spawn has issued yet and a later one can: a used slot at its next generation, or
    /// the next slot of either range.
    fn unissued_id(&mut self) -> EntityId {
        if self.chance(70) {
            let old = self.any_id();
            let next = EntityId::new(old.index, old.generation + 1);
            if !self.all.contains(&next) {
                return next;
            }
        }
        let presentation = self.chance(20);
        let top = self
            .all
            .iter()
            .filter(|id| is_presentation(**id) == presentation)
            .map(|id| id.index + 1)
            .max();
        EntityId::new(top.unwrap_or(PRESENTATION_BASE), 0)
    }

    /// Who a new `Parent` may name: any id ever issued, a live one in a calm run.
    fn any_parent(&mut self) -> Option<EntityId> {
        let id = if self.calm {
            self.pick()?
        } else {
            self.any_id()
        };
        (id != self.look).then_some(id)
    }

    /// Removes every `Parent` that names a dead entity: a despawn leaves a sim child of a
    /// presentation parent behind.
    fn drop_dead_parents(&mut self) {
        for &id in &self.all {
            if let Some(&Parent(parent)) = self.world.component::<Parent>(id)
                && !self.world.is_alive(parent)
            {
                self.world.remove::<Parent>(id).unwrap();
            }
        }
    }

    /// Writes the `Camera` alone.
    fn change_lens(&mut self) {
        if !self.world.is_alive(self.camera) {
            return;
        }
        let fov = 40.0 + 20.0 * self.rng.next_f32();
        let lens: Camera = from_json(serde_json::json!({
            "projection": { "type": "perspective", "fov_y_deg": fov }
        }));
        self.world.insert(self.camera, lens).unwrap();
    }

    /// Writes, adds or removes the `CameraOffset` of the bare entity.
    fn change_offset(&mut self) {
        let Some(id) = self.offset else {
            return;
        };
        let offset = CameraOffset {
            translation: [0.0, self.rng.next_f32(), 0.0],
            ..CameraOffset::default()
        };
        self.toggle(id, offset);
    }

    fn pose(&mut self) -> Transform {
        let mut axis = |span: f32| (self.rng.next_f32() - 0.5) * span;
        Transform {
            translation: [axis(8.0), axis(8.0), axis(8.0)],
            rotation: [axis(90.0), axis(90.0), axis(90.0)],
            scale: [1.0 + axis(1.0), 1.0, 1.0],
        }
    }

    fn mesh(&mut self) -> Mesh {
        let shape = if self.chance(30) {
            serde_json::json!({ "asset": "meshes/rig.mesh.yaml" })
        } else {
            serde_json::json!("cube")
        };
        from_json(serde_json::json!({ "shape": shape }))
    }

    fn spawn(&mut self) {
        let id = if self.chance(20) {
            self.world.spawn_presentation()
        } else {
            self.world.spawn()
        };
        let named = self.all.iter().any(|&child| {
            self.world.is_alive(child) && self.world.component::<Parent>(child) == Some(&Parent(id))
        });
        self.awaited += u32::from(named);
        self.all.push(id);
        if self.chance(85) {
            let pose = self.pose();
            self.world.insert(id, pose).unwrap();
        }
        if self.chance(60) {
            let mesh = self.mesh();
            self.world.insert(id, mesh).unwrap();
        }
        if self.chance(40)
            && let Some(parent) = self.any_parent()
        {
            self.world.insert(id, Parent(parent)).unwrap();
        }
    }

    /// Removes `T` from `id` when it has it and the coin says so, else inserts `value`.
    fn toggle<T: ludion_ecs::Component>(&mut self, id: EntityId, value: T) {
        if self.world.has::<T>(id) && self.chance(60) {
            self.world.remove::<T>(id).unwrap();
        } else {
            self.world.insert(id, value).unwrap();
        }
    }

    fn edit(&mut self) {
        if !self.world.is_alive(self.camera) && self.chance(50) {
            self.new_camera();
        }
        let op = self.rng.gen_range_u32(0..23);
        if op < 3 {
            return self.spawn();
        }
        if op == 3 {
            // Every `Transform` handed out, sometimes all moved.
            let step = if self.chance(60) { 0.25 } else { 0.0 };
            for (transform,) in self.world.query::<(&mut Transform,)>() {
                transform.translation[1] += step;
            }
            return;
        }
        let Some(id) = self.pick() else {
            return;
        };
        match op {
            4 => {
                self.world.despawn(id).unwrap();
                if self.calm {
                    self.drop_dead_parents();
                }
            }
            5 => {
                let _ = self.world.get_mut::<Transform>(id).unwrap();
            }
            6 => {
                let pose = self.pose();
                self.world.insert(id, pose).unwrap();
            }
            7 => {
                if let Some(transform) = self.world.get_mut::<Transform>(id).unwrap() {
                    transform.translation[0] += 0.5;
                }
            }
            8 => {
                let parent = if self.chance(10) {
                    Some(id)
                } else {
                    self.any_parent()
                };
                if let Some(parent) = parent {
                    self.toggle(id, Parent(parent));
                }
            }
            9 => {
                let visible = self.chance(50);
                let value = Visibility {
                    visible,
                    ..Visibility::default()
                };
                self.toggle(id, value);
            }
            10 => {
                let mesh = self.mesh();
                self.toggle(id, mesh);
            }
            11 => self.toggle(id, MeshGrid::default()),
            12 => {
                if self.chance(50) {
                    self.toggle(id, Static::default());
                } else {
                    self.toggle(id, NoInterpolate {});
                }
            }
            13 if self.calm => self.change_offset(),
            13 => {
                let joint = ["child", "root", "gone"][self.rng.gen_range_usize(0..3)];
                self.toggle(
                    id,
                    ParentJoint {
                        joint: joint.to_string(),
                    },
                );
            }
            14 => {
                self.world.remove::<Transform>(id).unwrap();
            }
            15 => {
                if let Some(transform) = self.world.get_mut::<Transform>(id).unwrap() {
                    transform.rotation[1] += 5.0;
                }
            }
            16 => {
                if let Some(second) = self.second.take() {
                    if self.world.is_alive(second) {
                        self.world.remove::<Camera>(second).unwrap();
                    }
                } else if self.chance(20) && id != self.camera {
                    self.world.insert(id, Camera::default()).unwrap();
                    self.second = Some(id);
                } else if self.chance(50) {
                    let view: RenderView = from_json(serde_json::json!({ "name": "side" }));
                    self.toggle(id, view);
                } else {
                    let offset = CameraOffset {
                        translation: [0.0, self.rng.next_f32(), 0.0],
                        ..CameraOffset::default()
                    };
                    self.toggle(id, offset);
                }
            }
            17 | 18 => {
                // Across origins and back.
                let x = [0.0, 3.0, 2000.0, -5000.0][self.rng.gen_range_usize(0..4)];
                let camera = self.camera;
                if self.world.is_alive(camera) {
                    let at = Transform {
                        translation: [x, 1.0, 9.0],
                        ..Transform::default()
                    };
                    self.world.insert(camera, at).unwrap();
                }
            }
            19 | 20 if self.calm => self.change_lens(),
            19 | 20 => {
                let parent = self.unissued_id();
                self.world.insert(id, Parent(parent)).unwrap();
            }
            _ => {
                let camera = self.camera;
                if self.world.is_alive(camera) && camera != id {
                    self.toggle(camera, Parent(id));
                }
            }
        }
    }

    fn edits(&mut self, up_to: u32) {
        for _ in 0..self.rng.gen_range_u32(0..up_to + 1) {
            self.edit();
        }
    }

    /// An entity the last tick moved.
    fn pick_moved(&mut self) -> Option<EntityId> {
        let state = self.world.resource::<TickMotion>()?;
        let moved = &state.resolved.as_ref()?.moved;
        if moved.is_empty() {
            return None;
        }
        let id = moved[self.rng.gen_range_usize(0..moved.len())].id;
        self.world.is_alive(id).then_some(id)
    }

    /// Moves `id`, remembering where it was.
    fn shift(&mut self, id: EntityId) {
        let Some(&was) = self.world.component::<Transform>(id) else {
            return;
        };
        let mut to = was;
        to.translation[2] += 0.75;
        self.world.insert(id, to).unwrap();
        self.undo = Some((id, was));
    }

    /// One of the edits a paused editor makes under the motion of the last tick.
    fn paused_edit(&mut self) {
        match self.rng.gen_range_u32(0..9) {
            0 => {
                if let Some(id) = self.pick_moved() {
                    self.shift(id);
                }
            }
            1 => {
                let parent = self.pick_moved().and_then(|id| {
                    let &Parent(parent) = self.world.component::<Parent>(id)?;
                    self.world.is_alive(parent).then_some(parent)
                });
                if let Some(parent) = parent {
                    self.shift(parent);
                }
            }
            2 => {
                if let Some((id, was)) = self.undo.take()
                    && self.world.is_alive(id)
                {
                    self.world.insert(id, was).unwrap();
                }
            }
            3 if self.calm => self.change_lens(),
            3 => {
                let target = self.pick_moved().or_else(|| self.pick());
                if let Some(id) = target {
                    let joint = "child".to_string();
                    self.toggle(id, ParentJoint { joint });
                }
            }
            4 => {
                if self.world.is_alive(self.skin) {
                    let mesh = self.mesh();
                    self.world.insert(self.skin, mesh).unwrap();
                }
            }
            5 => {
                // Nothing but the id: no component is written.
                let id = self.world.spawn();
                let named = self.all.iter().any(|&child| {
                    self.world.is_alive(child)
                        && self.world.component::<Parent>(child) == Some(&Parent(id))
                });
                self.awaited += u32::from(named);
                self.all.push(id);
            }
            6 => {
                if self.world.is_alive(self.camera) {
                    self.shift(self.camera);
                }
            }
            7 => {
                if self.world.is_alive(self.camera) {
                    let offset = CameraOffset {
                        translation: [0.0, 0.5, 0.0],
                        ..CameraOffset::default()
                    };
                    self.toggle(self.camera, offset);
                }
            }
            _ if self.calm => self.change_offset(),
            _ => {
                // The rests change and the journal never hears of it.
                self.rigged = !self.rigged;
                let root = if self.rigged {
                    self.rig.clone()
                } else {
                    self.rig.join("none")
                };
                crate::parent_joint::install(&mut self.world, &root);
            }
        }
    }

    fn set_shutter(&mut self, shutter: f32) {
        let post = self.world.get_mut::<PostProcess>(self.look).unwrap();
        post.expect("the look").motion_blur.shutter = shutter;
    }

    fn assert_calm(&self) {
        assert_eq!(self.world.component_count::<ParentJoint>(), 0);
        for &id in &self.all {
            if let Some(&Parent(parent)) = self.world.component::<Parent>(id) {
                assert!(self.world.is_alive(parent), "{id} waits for {parent}");
            }
        }
    }

    fn assert_table(&self, want: &Poses, round: u64) {
        let state = self.world.resource::<TickMotion>().expect("armed");
        for &id in &self.all {
            let kept = state.kept.poses.get(id);
            let want = want.get(&id).copied();
            let equal = match (kept, want) {
                (Some(a), Some(b)) => same(a, b),
                (a, b) => a.is_none() && b.is_none(),
            };
            assert!(
                equal,
                "round {round}, {id}: kept {}, walked {}",
                kept.is_some(),
                want.is_some()
            );
        }
    }
}

/// Ticks and edits one world 2,000 times, holding the kept table and [`motion_of`] to their
/// references all along.
fn random_run(seed: u64, calm: bool, template: MeshInstance) {
    let mut covered = Covered::default();
    let mut fuzz = Fuzz::new(seed, calm);
    let (mut moves, mut held_ticks, mut far, mut off) = (0, 0, 0, 0);
    for round in 0..2_000u64 {
        if fuzz.chance(3) {
            let shutter = if off % 2 == 0 { 0.0 } else { 0.5 };
            fuzz.set_shutter(shutter);
            off += 1;
        }
        let reuses = fuzz.world.resource::<TickMotion>().is_some_and(|state| {
            state.kept.origin() == Vec3::ZERO
                && state.resolved.as_ref().is_some_and(|r| r.drawn.is_some())
                && !fuzz.world.has_written::<MotionWatch>()
        });
        before_tick(&mut fuzz.world);
        let Some(state) = fuzz.world.resource::<TickMotion>() else {
            assert!(!fuzz.world.is_watched::<MotionWatch>(), "round {round}");
            fuzz.edits(4);
            continue;
        };
        covered.reused += u32::from(reuses);
        let origin = state.kept.origin();
        far += u32::from(origin != Vec3::ZERO);
        let zero = camera_of_all(&fuzz.world, Vec3::ZERO);
        let want_origin = zero.map_or(Vec3::ZERO, |(_, camera)| {
            crate::render_origin::next_origin(None, camera.position)
        });
        assert_eq!(origin, want_origin, "round {round}");
        assert!(
            state.camera_before == camera_of_all(&fuzz.world, origin),
            "round {round}: the camera before the tick"
        );
        let before = walk(&fuzz.world, origin);
        fuzz.assert_table(&before, round);

        fuzz.edits(4);
        let held = fuzz.chance(5);
        if held {
            let clock = fuzz.world.resource_mut::<GameClock>().expect("a clock");
            clock.hold();
            clock.advance();
        }
        after_tick(&mut fuzz.world, round);
        let resolved = fuzz.world.resource::<TickMotion>().expect("armed");
        let resolved = resolved.resolved.as_ref().expect("resolved");
        if held {
            held_ticks += 1;
            assert!(resolved.moved.is_empty() && resolved.drawn.is_none());
            fuzz.assert_table(&before, round);
        } else {
            let now = walk(&fuzz.world, origin);
            let changed: Vec<EntityId> = now
                .iter()
                .filter(|&(id, &(key, pose))| {
                    before
                        .get(id)
                        .is_some_and(|&(was, prev)| was == key && pose != prev)
                })
                .map(|(&id, _)| id)
                .collect();
            let snaps = crate::interpolation::snap_set(&fuzz.world, changed.iter().copied());
            let want: Vec<EntityId> = changed
                .into_iter()
                .filter(|id| snaps.binary_search(id).is_err())
                .collect();
            let got: Vec<EntityId> = resolved.moved.iter().map(|m| m.id).collect();
            assert_eq!(got, want, "round {round}: what moved");
            for m in &resolved.moved {
                assert!(
                    same((m.key, m.prev), before[&m.id]),
                    "round {round}: {}",
                    m.id
                );
                assert!(same((m.key, m.now), now[&m.id]), "round {round}: {}", m.id);
            }
            assert!(
                resolved.drawn == camera_of_all(&fuzz.world, origin),
                "round {round}: the camera after the tick"
            );
            moves += got.len();
            fuzz.assert_table(&now, round);
        }

        // Paused: the motion of the tick stays, under edits.
        let awaited = fuzz.awaited;
        let synthetic_at = |fuzz: &mut Fuzz| synthetic(&fuzz.world, template, &mut fuzz.rng);
        let scene = synthetic_at(&mut fuzz);
        let quiet = !fuzz.world.has_written::<MotionWatch>();
        if calm {
            fuzz.assert_calm();
            // A held tick leaves its writes for the next one.
            assert!(
                quiet || held,
                "round {round}: nothing was written since the tick"
            );
        }
        let untouched = same_motion(&fuzz.world, &scene, round, false);
        covered.moving += u32::from(untouched > 0);
        // Past the camera, something that moved.
        covered.quiet += u32::from(calm && untouched > 1);
        // A calm run also leaves some ticks as they ended, up to the next one.
        let edits = if calm && fuzz.chance(40) { 0 } else { 4 };
        for step in 0..edits {
            if step == 0 || fuzz.chance(50) {
                fuzz.paused_edit();
            } else {
                fuzz.edit();
            }
            let scene = synthetic_at(&mut fuzz);
            let left = same_motion(&fuzz.world, &scene, round, false);
            covered.removed += u32::from(left < untouched);
            let written = fuzz.world.has_written::<MotionWatch>();
            covered.ended += u32::from(calm && written && left < untouched);
            if fuzz.chance(15) {
                same_motion(&fuzz.world, &scene, round, true);
            }
        }
        covered.awaited += fuzz.awaited - awaited;
    }
    let Covered {
        moving,
        removed,
        awaited,
        quiet,
        ended,
        reused,
    } = covered;
    let parents = fuzz.awaited;
    eprintln!(
        "seed {seed}, calm {calm}: {moves} moves, {held_ticks} held, {far} far, {off} off, \
             {moving} moving, {removed} removed, {awaited} awaited of {parents}, \
             {quiet} quiet, {ended} ended, {reused} reused"
    );
    assert!(
        moves > 500 && held_ticks > 20 && far > 100 && off > 10,
        "seed {seed} covers too little"
    );
    assert!(
        moving > 250 && removed > 200,
        "seed {seed} covers too little paused"
    );
    if calm {
        assert!(
            quiet > 75 && ended > 500 && reused > 100,
            "seed {seed} covers too little of the quiet path"
        );
    } else {
        assert!(
            awaited > 50 && parents > 50,
            "seed {seed} covers too little waiting"
        );
    }
}

#[test]
fn the_kept_table_is_the_full_walk_after_random_edits() {
    let template = template();
    for seed in [1, 2] {
        random_run(seed, false, template);
    }
}

#[test]
fn the_kept_table_is_the_full_walk_when_only_writes_change_it() {
    let template = template();
    for seed in [3, 4] {
        random_run(seed, true, template);
    }
}

/// An origin change refreshes the mesh carriers only, so a hidden mesh-less parent is not in that
/// batch.
#[test]
fn a_parent_hidden_as_the_origin_moves_hides_its_child() {
    let mut world = World::new();
    let look = world.spawn();
    let blur: PostProcess = from_json(serde_json::json!({ "motion_blur": { "shutter": 0.5 } }));
    world.insert(look, blur).unwrap();
    let camera = world.spawn();
    world.insert(camera, Transform::default()).unwrap();
    world.insert(camera, Camera::default()).unwrap();
    let parent = world.spawn();
    let child = world.spawn();
    world.insert(child, Parent(parent)).unwrap();
    world.insert(child, Mesh::default()).unwrap();
    let shown = |world: &mut World, visible: bool| {
        let value = Visibility {
            visible,
            ..Visibility::default()
        };
        world.insert(parent, value).unwrap();
    };
    // Returns the origin and whether the child, the only mesh, is in the table.
    let check = |world: &World| {
        let kept = &world.resource::<TickMotion>().expect("armed").kept;
        let got = kept.poses.get(child);
        let want = walk(world, kept.origin()).get(&child).copied();
        assert_eq!(got.is_some(), want.is_some());
        assert!(got.zip(want).is_none_or(|(a, b)| same(a, b)));
        (kept.origin(), got.is_some())
    };

    shown(&mut world, true);
    before_tick(&mut world);
    assert_eq!(check(&world), (Vec3::ZERO, true));

    shown(&mut world, false);
    world
        .get_mut::<Transform>(camera)
        .unwrap()
        .unwrap()
        .translation[0] = 2000.0;
    before_tick(&mut world);
    let (origin, listed) = check(&world);
    assert!(origin != Vec3::ZERO && !listed);

    shown(&mut world, true);
    before_tick(&mut world);
    assert_eq!(check(&world), (origin, true));
}

/// Spawning the parent that an entity 64 levels up names makes the chain too deep, so the entity
/// below it becomes a root. The journal hears nothing of it.
#[test]
fn a_bare_parent_spawned_while_paused_cuts_a_full_chain() {
    let mut world = World::new();
    let look = world.spawn();
    let blur: PostProcess = from_json(serde_json::json!({ "motion_blur": { "shutter": 0.5 } }));
    world.insert(look, blur).unwrap();
    let camera = world.spawn();
    world.insert(camera, Transform::default()).unwrap();
    world.insert(camera, Camera::default()).unwrap();
    let up = Transform {
        translation: [0.0, 1.0, 0.0],
        ..Transform::default()
    };
    let chain: Vec<EntityId> = (0..=MAX_HIERARCHY_DEPTH).map(|_| world.spawn()).collect();
    for &id in &chain {
        world.insert(id, up).unwrap();
    }
    for pair in chain.windows(2) {
        world.insert(pair[1], Parent(pair[0])).unwrap();
    }
    let (top, leaf) = (chain[0], chain[MAX_HIERARCHY_DEPTH]);
    let unissued = EntityId::new(leaf.index + 1, 0);
    world.insert(top, Parent(unissued)).unwrap();
    world.insert(leaf, Mesh::default()).unwrap();

    before_tick(&mut world);
    world
        .get_mut::<Transform>(leaf)
        .unwrap()
        .unwrap()
        .translation[0] += 1.0;
    after_tick(&mut world, 1);
    let template = template();
    let mut rng = DeterministicRng::new(5);
    let scene = synthetic(&world, template, &mut rng);
    assert!(
        same_motion(&world, &scene, 1, false) > 1,
        "the camera and the leaf"
    );
    let resolved = world.resource::<TickMotion>().unwrap().resolved.as_ref();
    assert_eq!(resolved.unwrap().moved.len(), 1);

    assert_eq!(world.spawn(), unissued);
    let scene = synthetic(&world, template, &mut rng);
    assert_eq!(same_motion(&world, &scene, 1, false), 1, "the camera only");
}

/// A socket child's pose folds its rest joint, a resource: the journal hears nothing when it
/// changes.
#[test]
fn rest_joints_read_while_paused_stop_the_motion_of_a_socket_child() {
    let dir = rig_dir("tick-motion-rests");
    let mut world = World::new();
    // No rests yet: the child moves by its own pose.
    crate::parent_joint::install(&mut world, &dir.join("none"));
    let look = world.spawn();
    let blur: PostProcess = from_json(serde_json::json!({ "motion_blur": { "shutter": 0.5 } }));
    world.insert(look, blur).unwrap();
    let camera = world.spawn();
    world.insert(camera, Transform::default()).unwrap();
    world.insert(camera, Camera::default()).unwrap();
    let (_, child) = skin_and_child(&mut world, "child");
    world.insert(child, Mesh::default()).unwrap();

    before_tick(&mut world);
    world
        .get_mut::<Transform>(child)
        .unwrap()
        .unwrap()
        .translation[0] += 1.0;
    after_tick(&mut world, 1);
    let template = template();
    let mut rng = DeterministicRng::new(5);
    let scene = synthetic(&world, template, &mut rng);
    assert!(
        same_motion(&world, &scene, 1, false) > 1,
        "the camera and the child"
    );

    crate::parent_joint::install(&mut world, &dir);
    let scene = synthetic(&world, template, &mut rng);
    assert_eq!(same_motion(&world, &scene, 1, false), 1, "the camera only");
}

#[test]
fn owner_runs_are_the_linear_scan() {
    let mut rng = DeterministicRng::new(11);
    for _ in 0..500 {
        let (mut owners, mut moved) = (Vec::new(), Vec::new());
        for index in 0..rng.gen_range_u32(0..200) {
            let id = EntityId::new(index, 0);
            let count = [0, 1, 1, 1, 2, 9][rng.gen_range_usize(0..6)];
            owners.extend(std::iter::repeat_n(id, count));
            let dense = rng.gen_range_u32(0..2) == 0;
            if rng.gen_range_u32(0..if dense { 2 } else { 40 }) == 0 {
                moved.push(id);
            }
        }
        let runs: Vec<Range<usize>> = owner_runs(&owners, moved.iter().copied()).collect();
        assert_eq!(runs.len(), moved.len());
        for (id, run) in moved.iter().zip(runs) {
            let want: Vec<usize> = (0..owners.len()).filter(|&at| owners[at] == *id).collect();
            assert_eq!(run.collect::<Vec<_>>(), want, "{id}");
        }
    }
}

type System = fn(&mut World, &SystemCtx);

/// The camera (entity 0), the look, `mover` and `wall`.
const SCENE: &str = "format: 1
seed: 3
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 2.0
          - 10.0
      Camera: {}
  - name: look
    components:
      PostProcess:
        motion_blur:
          shutter: 0.5
  - name: mover
    components:
      Transform: {}
      Mesh:
        shape: cube
  - name: wall
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - -5.0
      Static: {}
      Mesh:
        shape: cube
";

fn named(world: &World, wanted: &str) -> EntityId {
    world
        .entities()
        .find(|&id| world.component::<Name>(id).is_some_and(|n| n.0 == wanted))
        .unwrap_or_else(|| panic!("no `{wanted}`"))
}

fn nudge(world: &mut World, wanted: &str, dx: f32) {
    let id = named(world, wanted);
    world.get_mut::<Transform>(id).unwrap().unwrap().translation[0] += dx;
}

fn slide(world: &mut World, _ctx: &SystemCtx) {
    nudge(world, "mover", 1.0);
}

fn engine_of(systems: &[System]) -> Engine {
    let mut builder = Engine::builder();
    for (at, &system) in systems.iter().enumerate() {
        builder = builder.system(["a", "b", "c"][at], system);
    }
    let mut engine = builder.build().expect("the game builds");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn extract(engine: &mut Engine) -> RenderScene {
    engine
        .extract_present_scene()
        .expect("the scene extracts")
        .0
}

fn motion(scene: &RenderScene) -> &MotionData {
    scene.motion.as_ref().expect("the scene authors blur")
}

/// The ids posed again over one more tick.
fn visited_in_a_tick(engine: &mut Engine) -> usize {
    let kept = |engine: &mut Engine| {
        let state = engine.world_mut().resource_mut::<TickMotion>();
        std::mem::take(&mut state.expect("armed").kept.visited)
    };
    kept(engine);
    engine.advance_live();
    kept(engine)
}

#[test]
fn a_tick_visits_only_what_it_writes() {
    for fixed in [false, true] {
        for (systems, children, want) in [
            (&[] as &[System], 0, 0),
            (&[slide as System], 0, 1),
            (&[slide as System], 2, 3),
        ] {
            let mut engine = engine_of(systems);
            let world = engine.world_mut();
            let mover = named(world, "mover");
            let cube: Mesh = from_json(serde_json::json!({ "shape": "cube" }));
            for i in 0..1_000 + children {
                let id = world.spawn();
                world.insert(id, Transform::default()).unwrap();
                world.insert(id, cube.clone()).unwrap();
                if i >= 1_000 {
                    world.insert(id, Parent(mover)).unwrap();
                } else if fixed {
                    world.insert(id, Static::default()).unwrap();
                }
            }
            engine.advance_live();
            engine.advance_live();
            assert_eq!(
                visited_in_a_tick(&mut engine),
                want,
                "static {fixed}, {children} children"
            );
        }
    }
}

#[test]
fn blur_off_watches_nothing_and_switching_it_on_again_changes_nothing() {
    let shutter = |engine: &mut Engine, value: f32| {
        let world = engine.world_mut();
        let look = named(world, "look");
        let post = world.get_mut::<PostProcess>(look).unwrap();
        post.expect("the look").motion_blur.shutter = value;
    };
    let run = |switches: u32| {
        let mut engine = engine_of(&[slide]);
        shutter(&mut engine, 0.0);
        for _ in 0..2 {
            engine.advance_live();
            assert!(!engine.world().is_watched::<MotionWatch>());
        }
        for at in 0..switches {
            shutter(&mut engine, 0.5);
            engine.advance_live();
            assert!(engine.world().is_watched::<MotionWatch>());
            if at + 1 < switches {
                shutter(&mut engine, 0.0);
                engine.advance_live();
                assert!(!engine.world().is_watched::<MotionWatch>());
            }
        }
        for _ in switches..3 {
            engine.advance_live();
            engine.advance_live();
        }
        extract(&mut engine)
    };
    let once = run(1);
    assert_eq!(motion(&once).meshes.len(), 1);
    assert_eq!(once.motion, run(3).motion);
}

#[test]
fn a_game_that_drains_transforms_and_edits_statics_in_play_disturbs_nothing() {
    fn drain(world: &mut World, _ctx: &SystemCtx) {
        world.watch_with::<Transform>();
        let _ = world.drain_watched::<Transform>();
    }
    fn shove(world: &mut World, _ctx: &SystemCtx) {
        nudge(world, "wall", 0.25);
    }
    let mut engine = engine_of(&[slide, shove, drain]);
    for tick in 1..4 {
        engine.advance_live();
        let scene = extract(&mut engine);
        let drawn: Vec<Vec3> = scene
            .meshes
            .iter()
            .map(|mesh| mesh.model.w_axis.truncate() + scene.origin)
            .collect();
        let wall = Vec3::new(0.25 * tick as f32, 0.0, -5.0);
        assert!(drawn.contains(&wall), "tick {tick}: {drawn:?}");
        let moved = &motion(&scene).meshes;
        assert_eq!(moved.len(), 1, "tick {tick}: the mover, never the wall");
        assert_eq!(drawn[moved[0].mesh as usize], Vec3::X * tick as f32);
        assert_eq!(moved[0].shift, -Vec3::X);
    }
}

#[test]
fn a_paused_edit_undone_keeps_the_motion_and_a_parent_edit_stops_its_child() {
    let mut engine = engine_of(&[slide]);
    let world = engine.world_mut();
    let child = world.spawn();
    let up = Transform {
        translation: [0.0, 2.0, 0.0],
        ..Transform::default()
    };
    world.insert(child, up).unwrap();
    world.insert(child, Parent(named(world, "mover"))).unwrap();
    let cube: Mesh = from_json(serde_json::json!({ "shape": "cube" }));
    world.insert(child, cube).unwrap();
    engine.advance_live();
    engine
        .execute(Command::SimStep(SimStepParams {
            ticks: 1,
            hash: false,
        }))
        .expect("the sim steps");
    let paused = extract(&mut engine);
    assert_eq!(motion(&paused).meshes.len(), 2);

    nudge(engine.world_mut(), "mover", 5.0);
    let edited = extract(&mut engine);
    assert!(
        motion(&edited).meshes.is_empty(),
        "the parent and its child"
    );
    nudge(engine.world_mut(), "mover", -5.0);
    assert_eq!(extract(&mut engine).motion, paused.motion);
}
