//! A [`CoverWorld`] over a `PhysicsWorld`, and the scenes the tests build.

use std::collections::{BTreeMap, BTreeSet};

use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::{euler_xyz_degrees_to_quat, sin_cos, sqrt};
use ludion_core::rng::DeterministicRng;
use ludion_core::time::{FrameIndex, TickRate};
pub mod fixtures;

use ludion_cover::{CELL, CoverSolid, CoverWorld, Ground, Run, SideSegment, SolidSource};
use ludion_ecs::{Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    ColliderMeshes, NoParent, PhysicsPose, PhysicsSpace, PhysicsWorld, QueryFilter, SolidPick,
    SolidView, TriangleMesh, install,
};
use ludion_spatial::{Body, Collider, CompoundPart, Shape};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub type V = [f32; 3];

#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq)]
pub struct TestPose {
    translation: [f32; 3],
    rotation: [f32; 4],
}

impl Default for TestPose {
    fn default() -> Self {
        TestPose {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
        }
    }
}

impl PhysicsPose for TestPose {
    fn translation(&self) -> [f32; 3] {
        self.translation
    }
    fn set_translation(&mut self, translation: [f32; 3]) {
        self.translation = translation;
    }
    fn rotation_quat(&self) -> [f32; 4] {
        self.rotation
    }
    fn set_rotation_quat(&mut self, rotation: [f32; 4]) {
        self.rotation = rotation;
    }
}

/// One static body of a scene.
#[derive(Clone, Debug)]
pub struct Thing {
    pub at: V,
    pub degrees: V,
    pub shape: Shape,
    pub offers: bool,
}

impl Thing {
    pub fn new(at: V, shape: Shape) -> Self {
        Thing {
            at,
            degrees: [0.0; 3],
            shape,
            offers: true,
        }
    }
    /// A box from its centre and half extents.
    pub fn cuboid(at: V, half: V) -> Self {
        Thing::new(at, Shape::Box { half_extents: half })
    }
    /// A box from its corners.
    pub fn span(min: V, max: V) -> Self {
        Thing::cuboid(
            std::array::from_fn(|i| (min[i] + max[i]) * 0.5),
            std::array::from_fn(|i| (max[i] - min[i]) * 0.5),
        )
    }
    pub fn mesh(at: V, name: &str) -> Self {
        Thing::new(at, Shape::Mesh { path: name.into() })
    }
    pub fn turned(mut self, degrees: V) -> Self {
        self.degrees = degrees;
        self
    }
    /// One that blocks and protects and offers no side.
    pub fn scenery(mut self) -> Self {
        self.offers = false;
        self
    }
}

/// The floor most scenes stand on: its top at `y = 0`, `half` to each side.
pub fn ground(half: f32) -> Thing {
    Thing::cuboid([0.0, -0.5, 0.0], [half, 0.5, half]).scenery()
}

/// The closed triangle soup of axis boxes `(min, max)`, wound outward.
pub fn box_mesh(boxes: &[(V, V)]) -> TriangleMesh {
    let mut mesh = TriangleMesh {
        hash: 1,
        ..TriangleMesh::default()
    };
    for &(min, max) in boxes {
        let base = mesh.vertices.len() as u32;
        for i in 0..8 {
            mesh.vertices.push(std::array::from_fn(|k| {
                if i >> k & 1 == 1 { max[k] } else { min[k] }
            }));
        }
        for q in [
            [0u32, 4, 6, 2],
            [1, 3, 7, 5],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 2, 3, 1],
            [4, 5, 7, 6],
        ] {
            mesh.triangles.push([q[0], q[1], q[2]].map(|i| i + base));
            mesh.triangles.push([q[0], q[2], q[3]].map(|i| i + base));
        }
    }
    mesh
}

thread_local! {
    static SHIFT: std::cell::Cell<V> = const { std::cell::Cell::new([0.0; 3]) };
}

/// Runs `build` with everything each scene it makes holds moved by `shift`.
pub fn shifted<T>(shift: V, build: impl FnOnce() -> T) -> T {
    SHIFT.set(shift);
    let built = build();
    SHIFT.set([0.0; 3]);
    built
}

pub struct Scene {
    world: World,
    schedule: Schedule,
    ticks: u64,
    shift: V,
    solids: Vec<CoverSolid>,
    /// Each body as it is now, unshifted.
    pub things: BTreeMap<EntityId, Thing>,
    /// The entities edited since the last [`Scene::settle`].
    edited: BTreeSet<EntityId>,
    /// In the order the things were added, the removed ones included.
    pub entities: Vec<EntityId>,
}

impl Scene {
    pub fn new(things: &[Thing]) -> Scene {
        Scene::with_meshes(things, Vec::new())
    }

    pub fn with_meshes(things: &[Thing], meshes: Vec<(&'static str, TriangleMesh)>) -> Scene {
        let mut world = World::new();
        world.insert_resource(ColliderMeshes::new(Box::new(move |path| {
            meshes
                .iter()
                .find(|(name, _)| *name == path)
                .map(|(_, mesh)| mesh.clone())
                .ok_or_else(|| {
                    Diagnostic::new(ludion_core::codes::code::COLLIDER_MESH_UNAVAILABLE, path)
                })
        })));
        let mut schedule = Schedule::new();
        install::<TestPose, NoParent>(&mut schedule, PhysicsSpace::Free);
        let mut scene = Scene {
            world,
            schedule,
            ticks: 0,
            shift: SHIFT.get(),
            solids: Vec::new(),
            things: BTreeMap::new(),
            edited: BTreeSet::new(),
            entities: Vec::new(),
        };
        for thing in things {
            scene.add(thing.clone());
        }
        scene.settle();
        scene
    }

    /// The pose and collider of `entity` as its thing has them; noted as edited.
    fn put(&mut self, entity: EntityId) {
        let thing = &self.things[&entity];
        let pose = TestPose {
            translation: std::array::from_fn(|i| thing.at[i] + self.shift[i]),
            rotation: euler_xyz_degrees_to_quat(thing.degrees),
        };
        let collider = Collider {
            shape: thing.shape.clone(),
            body: Body::new_static(),
            layer: None,
            sensor: false,
        };
        self.world.insert(entity, pose).unwrap();
        self.world.insert(entity, collider).unwrap();
        self.edited.insert(entity);
    }

    pub fn add(&mut self, thing: Thing) -> EntityId {
        let entity = self.world.spawn();
        self.things.insert(entity, thing);
        self.entities.push(entity);
        self.put(entity);
        entity
    }

    pub fn remove(&mut self, entity: EntityId) {
        self.things.remove(&entity).expect("a live thing");
        self.world.despawn(entity).unwrap();
        self.edited.insert(entity);
    }

    /// Changes the thing of `entity`: its pose, shape or whether it offers.
    pub fn edit(&mut self, entity: EntityId, change: impl FnOnce(&mut Thing)) {
        change(self.things.get_mut(&entity).expect("a live thing"));
        self.put(entity);
    }

    /// Lets physics take the edits in, and returns the entities edited, ascending.
    pub fn settle(&mut self) -> Vec<EntityId> {
        self.schedule.run(
            &mut self.world,
            &SystemCtx::new(FrameIndex::new(self.ticks), TickRate::DEFAULT),
        );
        self.ticks += 1;
        if let Some(panic) = self.world.resource::<SystemPanic>() {
            panic!("{} panicked: {}", panic.system, panic.message);
        }
        let physics = self.world.resource_mut::<PhysicsWorld>().expect("bodies");
        assert_eq!(physics.body_count(), self.things.len());
        let rejected = physics.take_rejections();
        assert!(rejected.is_empty(), "{rejected:?}");
        let physics = self.world.resource::<PhysicsWorld>().unwrap();
        let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
        self.solids = physics
            .solids(&filter)
            .into_iter()
            .map(|solid| CoverSolid {
                entity: solid.entity,
                min: solid.min,
                max: solid.max,
                offers: self.things[&solid.entity].offers,
                hollow: solid.hollow,
            })
            .collect();
        std::mem::take(&mut self.edited).into_iter().collect()
    }

    pub fn physics(&self) -> &PhysicsWorld {
        self.world.resource::<PhysicsWorld>().unwrap()
    }

    /// Which thing an entity is.
    pub fn thing(&self, entity: EntityId) -> usize {
        self.entities.iter().position(|&e| e == entity).unwrap()
    }
}

pub struct Local<'a> {
    view: SolidView<'a>,
    offers: Vec<bool>,
}

impl CoverWorld for Scene {
    type Local<'a> = Local<'a>;

    fn solids(&self) -> &[CoverSolid] {
        &self.solids
    }

    fn local(&self, origin: V, picks: &[usize]) -> Local<'_> {
        let chosen: Vec<SolidPick> = picks
            .iter()
            .map(|&i| SolidPick {
                entity: self.solids[i].entity,
                pose: None,
            })
            .collect();
        Local {
            view: self.physics().solid_view(origin, &chosen).unwrap(),
            offers: picks.iter().map(|&i| self.solids[i].offers).collect(),
        }
    }

    fn side_cells(&self, solid: usize, max_tilt_deg: f32) -> Option<Vec<[i32; 2]>> {
        let solid = self.solids[solid];
        let at: [i32; 3] =
            std::array::from_fn(|i| ((solid.min[i] + solid.max[i]) * 0.5 / CELL).round() as i32);
        let pick = SolidPick {
            entity: solid.entity,
            pose: None,
        };
        let origin = at.map(|c| c as f32 * CELL);
        let view = self.physics().solid_view(origin, &[pick]).unwrap();
        let cells = view.side_cells(0, CELL, max_tilt_deg)?;
        Some(
            cells
                .into_iter()
                .map(|[x, z]| [x + at[0], z + at[2]])
                .collect(),
        )
    }
}

impl SolidSource for Local<'_> {
    fn solid_count(&self) -> usize {
        self.view.solids().len()
    }
    fn solid(&self, index: usize) -> CoverSolid {
        let solid = self.view.solids()[index];
        CoverSolid {
            entity: solid.entity,
            min: solid.min,
            max: solid.max,
            offers: self.offers[index],
            hollow: solid.hollow,
        }
    }
    fn slice(
        &self,
        index: usize,
        height: f32,
        min: [f32; 2],
        max: [f32; 2],
        out: &mut Vec<SideSegment>,
    ) {
        let mut segments = Vec::new();
        self.view.slice(index, height, min, max, &mut segments);
        out.clear();
        out.extend(segments.into_iter().map(|s| SideSegment {
            a: s.a,
            b: s.b,
            outward: s.outward,
            tilt_deg: s.tilt_deg,
            round: s.round,
        }));
    }
    fn floor_heights(&self, min: V, max: V, max_slope_deg: f32, out: &mut Vec<[f32; 2]>) {
        self.view.floor_heights(min, max, max_slope_deg, out);
    }
    fn floor_below(&self, point: V, max_drop: f32) -> Option<Ground> {
        self.view.floor_below(point, max_drop).map(|f| Ground {
            y: f.y,
            normal: f.normal,
        })
    }
    fn body_fits(&self, feet: V, radius: f32, height: f32) -> bool {
        self.view.body_fits(feet, radius, height)
    }
    fn blocked_heights(
        &self,
        from: [f32; 2],
        to: [f32; 2],
        low: f32,
        high: f32,
        out: &mut Vec<[f32; 2]>,
    ) {
        self.view.blocked_heights(from, to, low, high, out);
    }
}

// --- reading runs -------------------------------------------------------------------------------

/// `p` of a run's frame in the world, `[x, z]`.
pub fn world_xz(run: &Run, p: [f32; 2]) -> [f32; 2] {
    [run.origin[0] + p[0], run.origin[2] + p[1]]
}

pub fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1]];
    sqrt(d[0] * d[0] + d[1] * d[1])
}

pub fn length(run: &Run) -> f32 {
    distance(run.a, run.b)
}

/// The runs of thing `thing` whose side faces `outward`.
pub fn facing<'a>(scene: &Scene, runs: &'a [Run], thing: usize, outward: [f32; 2]) -> Vec<&'a Run> {
    runs.iter()
        .filter(|r| scene.thing(r.entity) == thing && distance(r.outward, outward) < 0.05)
        .collect()
}

pub fn of(scene: &Scene, runs: &[Run], thing: usize) -> Vec<Run> {
    runs.iter()
        .filter(|r| scene.thing(r.entity) == thing)
        .cloned()
        .collect()
}

// --- shared scenes ------------------------------------------------------------------------------

pub fn range(rng: &mut DeterministicRng, low: f32, high: f32) -> f32 {
    low + (high - low) * rng.next_f32()
}

fn part(translation: V, half_extents: V) -> CompoundPart {
    CompoundPart {
        translation,
        rotation: [0.0; 3],
        shape: Shape::Box { half_extents },
    }
}

/// One solid of a random kind with its lowest point near the floor at `(x, z)`.
pub fn random_thing(rng: &mut DeterministicRng, kind: usize, x: f32, z: f32) -> Thing {
    let yaw = range(rng, -180.0, 180.0);
    let tip = range(rng, -20.0, 20.0);
    let lift = range(rng, -0.1, 0.15);
    match kind {
        0 => {
            let h = [
                range(rng, 0.3, 1.5),
                range(rng, 0.4, 1.3),
                range(rng, 0.3, 1.0),
            ];
            Thing::cuboid([x, h[1] + lift, z], h).turned([tip * 0.5, yaw, tip])
        }
        1 => {
            let (half_height, radius) = (range(rng, 0.5, 1.2), range(rng, 0.3, 2.0));
            let shape = Shape::Cylinder {
                half_height,
                radius,
            };
            Thing::new([x, half_height + lift, z], shape).turned([tip * 0.2, yaw, tip * 0.2])
        }
        2 => {
            let (half_height, radius) = (range(rng, 0.4, 0.9), range(rng, 0.4, 0.9));
            let shape = Shape::Capsule {
                half_height,
                radius,
            };
            Thing::new([x, half_height + radius * 0.6 + lift, z], shape).turned([0.0, yaw, tip])
        }
        3 => {
            let h = range(rng, 0.5, 1.2);
            let parts = vec![
                part([0.0, 0.0, 0.0], [1.2, h, 0.3]),
                part([0.9, 0.0, 0.9], [0.3, h, 0.6]),
            ];
            Thing::new([x, h + lift, z], Shape::Compound { parts }).turned([0.0, yaw, 0.0])
        }
        _ => Thing::mesh([x, lift, z], "blocks").turned([0.0, yaw, 0.0]),
    }
}

pub fn blocks() -> Vec<(V, V)> {
    vec![
        ([-1.5, 0.0, -0.3], [1.5, 1.4, 0.3]),
        ([-1.5, 1.8, -0.3], [1.5, 2.3, 0.3]),
        ([0.5, 0.0, 1.0], [1.5, 0.9, 2.0]),
    ]
}

/// The solids of one random scene: a floor, six of every kind in turn and some that crowd them.
pub fn crowd(rng: &mut DeterministicRng, case: usize) -> Vec<Thing> {
    let mut things = vec![ground(30.0)];
    for i in 0..6 {
        let kind = (case + i) % 5;
        let x = -8.0 + 8.0 * (i % 3) as f32 + range(rng, -1.0, 1.0);
        let z = -4.0 + 8.0 * (i / 3) as f32 + range(rng, -1.0, 1.0);
        things.push(random_thing(rng, kind, x, z));
        // A neighbour that crowds it.
        if i % 2 == 0 {
            let h = [0.3, range(rng, 0.2, 1.0), 0.3];
            let at = [x + range(rng, 1.5, 3.0), h[1], z + range(rng, -1.5, 1.5)];
            things.push(Thing::cuboid(at, h).turned([0.0, range(rng, 0.0, 90.0), 0.0]));
        }
    }
    things
}

/// On the 1/256 m grid, which a world 50 km out holds exactly.
pub fn mixed_things(shift: V) -> Vec<Thing> {
    let mut things = vec![
        ground(32.0),
        Thing::span([-20.0, 0.0, -0.25], [20.0, 2.0, 0.0]),
        Thing::cuboid([3.0, 0.75, 4.0], [1.0, 0.75, 0.5]).turned([6.0, 33.0, -4.0]),
        Thing::new(
            [-6.0, 0.75, 5.0],
            Shape::Cylinder {
                half_height: 0.75,
                radius: 0.875,
            },
        ),
        Thing::mesh([10.0, 0.0, -5.0], "blocks").turned([0.0, 20.0, 0.0]),
        Thing::span([-10.0, 0.0, -6.0], [-7.0, 1.25, -5.5]),
        Thing::span([-10.0, 0.0, -5.5], [-9.5, 1.25, -3.0]),
    ];
    for thing in &mut things {
        thing.at = std::array::from_fn(|i| thing.at[i] + shift[i]);
    }
    things
}

pub fn mixed_scene(things: &[Thing]) -> Scene {
    let blocks = box_mesh(&[
        ([-1.5, 0.0, -0.25], [1.5, 1.5, 0.25]),
        ([0.5, 0.0, 1.0], [1.5, 1.0, 2.0]),
    ]);
    Scene::with_meshes(things, vec![("blocks", blocks)])
}

/// A wall from `x = -2` to `2`, its front at `z = 0` and its top at `top`, along a ramp that
/// climbs 20 degrees toward `+x` through `(0, 1.5)`.
pub fn ramp_along_wall(top: f32) -> Vec<Thing> {
    let (sin, cos) = sin_cos(20f32.to_radians());
    let ramp = Thing::cuboid([0.25 * sin, 1.5 - 0.25 * cos, 1.5], [3.0, 0.25, 1.5])
        .turned([0.0, 0.0, 20.0])
        .scenery();
    let wall = Thing::span([-2.0, -1.0, -0.3], [2.0, top, 0.0]);
    vec![ground(20.0), wall, ramp]
}

/// The same wall along six steps of 0.2 m, one every 0.6 m from `x = -1.8`; the last runs past
/// the wall's end.
pub fn stairs_along_wall(top: f32) -> Vec<Thing> {
    let wall = Thing::span([-2.0, -1.0, -0.3], [2.0, top, 0.0]);
    let mut things = vec![ground(20.0), wall];
    for i in 0..6 {
        let x = -1.8 + 0.6 * i as f32;
        let far = if i == 5 { 3.0 } else { x + 0.6 };
        things.push(Thing::span([x, 0.0, 0.0], [far, 0.2 * (i + 1) as f32, 3.0]).scenery());
    }
    things
}
