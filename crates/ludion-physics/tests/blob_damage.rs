//! A damaged physics blob is refused or runs: it never crashes, hangs or exhausts memory. A
//! separate test binary for its own global allocator, the memory cap. The damaged cases run only
//! in a child process (this binary, `child`), which dies alone; the parent names the culprit and
//! restarts after it. `LUDION_BLOB_SWEEP=all` changes every byte instead of a sample.

#[allow(dead_code)] // shared helpers; each test binary uses a subset
mod common;
#[path = "common/ragdoll.rs"]
mod ragdoll;

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{BufRead, BufReader, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use bincode::Options;
use common::{TestPose, tick};
use ludion_core::ids::EntityId;
use ludion_core::time::TickRate;
use ludion_ecs::{Schedule, World};
use ludion_physics::{
    ColliderMeshes, PhysicsSettings, PhysicsSpace, PhysicsWorld, QueryFilter, TriangleMesh,
};
use ludion_spatial::{Body, Collider, CompoundPart, Joint, JointKind, RigidBody, Shape, Velocity};
use ragdoll::{collider, floor, physics, schedule_with, spawn};
use rapier3d::math::{Pose, Vector};
use rapier3d::parry::shape::SharedShape;

const MEMORY_CAP: usize = 512 << 20;
const CASE_LIMIT: Duration = Duration::from_secs(5);
/// Cases of the default sample, three per byte.
const SAMPLE: usize = 4800;
/// Cases of the default sample over whole words, two per word.
const WORD_SAMPLE: usize = 2000;
/// Panics of assertions and overflow checks a release build does not run, so that nothing is
/// excused there. Each holds more than a live world keeps between two steps, or than a changed
/// value can promise, so a load does not check it. File and a part of the message.
const DEBUG_ASSERTIONS: [(&str, &str); 8] = [
    // `PersistentIslands::assert_consistent`: stale links and manually woken bodies are legal.
    ("island_manager/persistent.rs", "member(link.body1)"),
    ("island_manager/persistent.rs", "inside sleeping island"),
    ("island_manager/persistent.rs", "left == right"),
    // `debug_validate_force_event_pairs`: the list against the colliders' event flags.
    (
        "narrow_phase/solver_graph.rs",
        "force-event pair list diverged",
    ),
    // Not validators: an island counter changed to near `u32::MAX` overflows. A release build
    // wraps it, which only mistimes a split, so no bound is set on load.
    (
        "island_manager/global_split.rs",
        "attempt to add with overflow",
    ),
    (
        "island_manager/local_split.rs",
        "attempt to add with overflow",
    ),
    (
        "island_manager/persistent.rs",
        "attempt to add with overflow",
    ),
    // Not a validator: a huge coordinate loses the precision the assertion expects.
    ("query/sat/sat_cuboid_cuboid.rs", "separation >= 0.0"),
];
const CASES_ENV: &str = "LUDION_BLOB_CASES";
const WORLD_ENV: &str = "LUDION_BLOB_WORLD";
/// Levels of the nested compound, far past any thread's stack.
const NESTING: usize = 100_000;
const SWEEP_ENV: &str = "LUDION_BLOB_SWEEP";
const CHAIN_ENV: &str = "LUDION_BLOB_CHAIN";
/// The deepest tree a load accepts (`MAX_SNAPSHOT_DEPTH` in parry3d).
const DEEPEST: usize = 1024;

static LIVE: AtomicUsize = AtomicUsize::new(0);

struct Capped;

/// Counts `size` more live bytes, unless that passes the cap. No allocation or lock here.
fn charge(size: usize) -> bool {
    let within = LIVE.fetch_add(size, Ordering::Relaxed).saturating_add(size) <= MEMORY_CAP;
    if !within {
        LIVE.fetch_sub(size, Ordering::Relaxed);
    }
    within
}

// SAFETY: forwards to `System` unchanged, and returns null (which Rust reports, then aborts on)
// past the cap.
unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !charge(layout.size()) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if !charge(new_size) {
            return std::ptr::null_mut();
        }
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Capped = Capped;

/// The world every case damages: its ECS side and its blob.
struct Source {
    world: World,
    blob: Vec<u8>,
}

/// The worlds the sweep damages: bodies and joints, then every shape and contact cache.
const WORLDS: [fn() -> Source; 2] = [source, shapes];

// Values that stand out in the shapes world's blob, so that NaN can be written over them.
const VERTEX_Y: f32 = 0.046_875;
const HEIGHT: f32 = 0.054_687_5;
const FIELD_SCALE: f32 = 4.093_75;
const HULL: f32 = 0.718_75;
const RADIUS: f32 = 0.312_5;
const PART_AT: f32 = 0.531_25;

fn ground_mesh() -> TriangleMesh {
    let mut vertices = Vec::new();
    for z in [-2.0, 0.0, 2.0] {
        for x in [-2.0, 0.0, 2.0] {
            let y = if x == 0.0 && z == 0.0 { VERTEX_Y } else { 0.0 };
            vertices.push([x, y, z]);
        }
    }
    let mut triangles = Vec::new();
    for row in 0..2u32 {
        for col in 0..2u32 {
            let a = row * 3 + col;
            let (b, c, d) = (a + 1, a + 3, a + 4);
            triangles.push([a, c, b]);
            triangles.push([b, c, d]);
        }
    }
    TriangleMesh {
        vertices,
        triangles,
        hash: 1,
        ..Default::default()
    }
}

fn meshes(world: &mut World) {
    world.insert_resource(ColliderMeshes::new(Box::new(|_| Ok(ground_mesh()))));
}

fn block(half: f32) -> Shape {
    Shape::Box {
        half_extents: [half; 3],
    }
}

fn hull() -> Shape {
    let points = (0..8)
        .map(|i| std::array::from_fn(|k| if i >> k & 1 == 0 { -HULL } else { HULL }))
        .collect();
    Shape::Convex { points }
}

/// A hull with a box beside it.
fn lump() -> Shape {
    let part = |shape, x| CompoundPart {
        shape,
        translation: [x, 0.0, 0.0],
        rotation: [0.0; 3],
    };
    let small = Shape::Convex {
        points: (0..8)
            .map(|i| std::array::from_fn(|k| if i >> k & 1 == 0 { -0.25 } else { 0.25 }))
            .collect(),
    };
    Shape::Compound {
        parts: vec![part(small, 0.0), part(block(0.2), PART_AT)],
    }
}

/// A mesh, a heightfield, a hull and a compound that stand, each with a body on it, and a compound
/// on the mesh and on the heightfield.
fn shapes() -> Source {
    let mut world = World::new();
    meshes(&mut world);
    let restless = Body::Rigid(RigidBody {
        mass: 1.0,
        sleep_threshold: Some(-1.0),
        ..RigidBody::default()
    });
    let put = |world: &mut World, shape, body, at| spawn(world, shape, body, at, [0.0; 3]);
    let ground = Shape::Mesh {
        path: "ground.mesh.yaml".into(),
    };
    put(&mut world, ground, Body::new_static(), [0.0; 3]);
    put(&mut world, block(0.25), restless, [-1.0, 0.3, -1.0]);
    put(&mut world, lump(), restless, [0.6, 0.35, 0.8]);
    let field = Shape::Heightfield {
        rows: 3,
        cols: 3,
        heights: vec![0.0, 0.0, 0.0, 0.0, HEIGHT, 0.0, 0.0, 0.0, 0.0],
        scale: [FIELD_SCALE, 1.0, 4.0],
    };
    put(&mut world, field, Body::new_static(), [8.0, 0.0, 0.0]);
    let ball = Shape::Sphere { radius: RADIUS };
    put(&mut world, ball.clone(), restless, [7.0, 0.35, -1.0]);
    put(&mut world, lump(), restless, [8.6, 0.35, 0.8]);
    put(&mut world, hull(), Body::new_static(), [14.0, 0.0, 0.0]);
    put(&mut world, block(0.25), restless, [14.0, 1.0, 0.0]);
    put(&mut world, lump(), Body::new_static(), [20.0, 0.0, 0.0]);
    put(&mut world, ball, restless, [20.0, 0.6, 0.0]);

    let mut schedule = schedule_with(PhysicsSettings::new(PhysicsSpace::Free));
    for frame in 0..90 {
        tick(&mut world, &mut schedule, frame);
    }
    let blob = physics(&mut world).to_bytes().unwrap();
    let mut kinds: Vec<&str> = solver(&blob)
        .narrow_phase
        .contact_pairs()
        .filter(|pair| pair.has_any_active_contact())
        .filter_map(|pair| pair.workspace_kind())
        .collect();
    kinds.sort_unstable();
    kinds.dedup();
    assert_eq!(
        kinds,
        [
            "composite-composite",
            "composite-shape",
            "heightfield-composite",
            "heightfield-shape",
            "mesh-shape"
        ],
        "every contact cache is in the blob"
    );
    Source { world, blob }
}

const ANCHOR: f32 = 0.406_25;
const MASS: f32 = 3.171_875;
const DAMPING: f32 = 0.367_187_5;

fn sleepy(mass: f32) -> Body {
    Body::Rigid(RigidBody {
        mass,
        sleep_after_ticks: Some(10),
        ..RigidBody::default()
    })
}

fn source() -> Source {
    let mut world = World::new();
    floor(&mut world);
    let cube = Shape::Box {
        half_extents: [0.5; 3],
    };
    let ball = Shape::Sphere { radius: 0.5 };
    let restless = |mass| {
        Body::Rigid(RigidBody {
            mass,
            linear_damping: DAMPING,
            sleep_threshold: Some(-1.0),
            ..RigidBody::default()
        })
    };
    // A touching cluster that stays awake: a stack, two balls beside it.
    let base = spawn(
        &mut world,
        cube.clone(),
        restless(MASS),
        [0.0, 0.5, 0.0],
        [0.0; 3],
    );
    let top = spawn(
        &mut world,
        cube.clone(),
        restless(2.0),
        [0.0, 1.5, 0.0],
        [0.0; 3],
    );
    spawn(
        &mut world,
        ball.clone(),
        restless(1.0),
        [1.0, 0.5, 0.0],
        [0.0; 3],
    );
    spawn(&mut world, ball, restless(1.0), [2.0, 0.5, 0.0], [0.0; 3]);
    // Boxes apart that fall asleep, and one that is removed, so the free lists are not empty.
    let gone = spawn(
        &mut world,
        cube.clone(),
        sleepy(1.0),
        [-4.0, 0.5, 0.0],
        [0.0; 3],
    );
    spawn(
        &mut world,
        cube.clone(),
        sleepy(1.0),
        [-8.0, 0.5, 0.0],
        [0.0; 3],
    );
    spawn(
        &mut world,
        cube.clone(),
        sleepy(1.0),
        [6.0, 0.5, 0.0],
        [0.0; 3],
    );
    let sensor = world.spawn();
    world.insert(sensor, TestPose::at([0.0, 1.0, 0.0])).unwrap();
    let mut zone = collider(cube, Body::new_static());
    zone.sensor = true;
    world.insert(sensor, zone).unwrap();
    let link = |world: &mut World, a: EntityId, b: EntityId, kind: JointKind| {
        world
            .insert(
                b,
                Joint {
                    a,
                    b,
                    kind,
                    anchor: [ANCHOR, 0.5, 0.0],
                    break_impulse: None,
                    collide: true,
                    zero: None,
                },
            )
            .unwrap();
    };
    link(
        &mut world,
        base,
        top,
        JointKind::Hinge {
            axis: [0.0, 1.0, 0.0],
            limits: Some([-40.0, 40.0]),
        },
    );
    let hanger = spawn(
        &mut world,
        Shape::Sphere { radius: 0.25 },
        restless(1.0),
        [0.0, 2.3, 0.0],
        [0.0; 3],
    );
    link(&mut world, top, hanger, ragdoll::ball(30.0));

    let mut schedule = schedule_with(PhysicsSettings::new(PhysicsSpace::Free));
    for frame in 0..90 {
        if frame == 40 {
            world.despawn(gone).unwrap();
        }
        tick(&mut world, &mut schedule, frame);
    }
    let asleep = |world: &mut World| {
        let ids: Vec<EntityId> = physics(world).entities().collect();
        let count = ids
            .iter()
            .filter(|&&e| physics(world).is_sleeping(e) == Some(true))
            .count();
        (count, ids.len())
    };
    let (sleeping, bodies) = asleep(&mut world);
    assert!(sleeping >= 2 && sleeping < bodies, "{sleeping} of {bodies}");
    let blob = physics(&mut world).to_bytes().unwrap();
    Source { world, blob }
}

fn copy<T: ludion_ecs::Component + Clone>(from: &World, to: &mut World, entity: EntityId) {
    if let Ok(Some(value)) = from.get::<T>(entity) {
        to.insert(entity, value.clone()).unwrap();
    }
}

/// What a session does with a restored world: it ticks, queries and takes the next snapshot. The
/// bodies are thrown about first: a contact that stays put is recycled and its cache not read.
fn use_world(world: &mut World, schedule: &mut Schedule) {
    let ids: Vec<EntityId> = world.entities().collect();
    for (i, id) in ids.into_iter().enumerate() {
        if let Ok(Some(velocity)) = world.get_mut::<Velocity>(id) {
            let way = if i % 2 == 0 { 1.0 } else { -1.0 };
            velocity.linear = [way * 1.5, 1.0, -way];
            velocity.angular = [2.0 * way, 1.0, 3.0];
        }
    }
    for frame in 90..120 {
        tick(world, schedule, frame);
    }
    let solver = physics(world);
    let filter = QueryFilter::new();
    let ball = Shape::Sphere { radius: 1.0 };
    for x in [0.0, 8.0, 14.0, 20.0] {
        let _ = solver.ray_cast([x + 0.1, 5.0, 0.2], [0.0, -1.0, 0.0], 20.0, &filter);
        let _ = solver.ray_cast([x - 5.0, 0.1, 0.1], [1.0, 0.0, 0.0], 10.0, &filter);
        let _ = solver.overlap(&ball, [x, 0.5, 0.0], [0.0, 0.0, 0.0, 1.0], &filter);
    }
    let _ = solver.to_bytes();
}

/// The source's ECS state in a fresh world, without its solver.
fn ecs_of(source: &World) -> World {
    let mut world = World::new();
    let live: Vec<EntityId> = source.entities().collect();
    match source.allocator_state() {
        Some(state) => world.restore_allocator(&state).unwrap(),
        None => world.restore_entities(&live).unwrap(),
    }
    for entity in live {
        copy::<TestPose>(source, &mut world, entity);
        copy::<Collider>(source, &mut world, entity);
        copy::<Velocity>(source, &mut world, entity);
        copy::<Joint>(source, &mut world, entity);
    }
    if let Some(order) = source.spawn_order() {
        world.restore_spawn_order(&order).unwrap();
    }
    world
}

/// One damaged blob: `bytes` in place of the `replaces` bytes at `offset`.
struct Case {
    what: &'static str,
    offset: usize,
    replaces: usize,
    bytes: Vec<u8>,
}

impl Case {
    fn write(what: &'static str, offset: usize, bytes: Vec<u8>) -> Case {
        Case {
            what,
            offset,
            replaces: bytes.len(),
            bytes,
        }
    }
}

/// The first byte after the tag: magic, version, pin length, pin.
fn body_start(blob: &[u8]) -> usize {
    10 + usize::from(u16::from_le_bytes([blob[8], blob[9]]))
}

fn exhaustive() -> bool {
    std::env::var(SWEEP_ENV).is_ok_and(|v| v == "all")
}

/// Three changes of a byte, and two of each aligned word: all ones, and all but the top byte, which
/// make the large and the not-a-number values a single byte cannot.
fn flips(blob: &[u8]) -> Vec<Case> {
    let start = body_start(blob);
    let body = blob.len() - start;
    let (stride, word_stride) = if exhaustive() {
        (1, 1)
    } else {
        (
            (body * 3 / SAMPLE).max(1),
            (body / 4 * 2 / WORD_SAMPLE).max(1),
        )
    };
    let mut cases = Vec::new();
    for offset in (start..blob.len()).step_by(stride) {
        let old = blob[offset];
        for (what, new) in [("^01", old ^ 0x01), ("^80", old ^ 0x80), ("=FF", 0xFF)] {
            cases.push(Case::write(what, offset, vec![new]));
        }
    }
    for offset in (start..blob.len().saturating_sub(3)).step_by(4 * word_stride) {
        for (what, len) in [("word=FFFFFFFF", 4), ("word=xxFFFFFF", 3)] {
            cases.push(Case::write(what, offset, vec![0xFF; len]));
        }
    }
    cases
}

fn codec() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes()
}

/// The blob's solver world: the body's first field, so it decodes on its own.
fn solver(blob: &[u8]) -> rapier3d::pipeline::PhysicsWorld {
    codec().deserialize(&blob[body_start(blob)..]).unwrap()
}

fn places<'a>(blob: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    (body_start(blob)..=blob.len() - needle.len())
        .filter(move |&at| &blob[at..at + needle.len()] == needle)
}

/// Where the blob holds the size of a shape: a serialized shape is its kind, then its size.
fn shape_sizes(blob: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut sizes = Vec::new();
    for (_, collider) in solver(blob).colliders.iter() {
        let bytes = bincode::serialize(collider.shared_shape()).unwrap();
        sizes.extend(places(blob, &bytes).map(|at| at + 4..at + bytes.len()));
    }
    assert!(!sizes.is_empty());
    sizes
}

/// NaN written over the joint anchor, a mass, a damping and a warm-start impulse: rapier contains
/// it by disabling the body, so the load accepts it.
fn nans(blob: &[u8]) -> Vec<Case> {
    let impulse = solver(blob)
        .narrow_phase
        .contact_pairs()
        .flat_map(|pair| pair.manifolds.iter())
        .flat_map(|manifold| manifold.points.iter())
        .map(|point| point.data.impulse)
        .find(|&impulse| impulse > 1e-3)
        .expect("a resting contact carries an impulse");
    let mut cases = Vec::new();
    for (what, values) in [
        ("NaN anchor", vec![ANCHOR]),
        ("NaN mass", vec![MASS, 1.0 / MASS]),
        ("NaN damping", vec![DAMPING]),
        ("NaN impulse", vec![impulse]),
    ] {
        let at: Vec<usize> = values
            .iter()
            .flat_map(|v| places(blob, &v.to_le_bytes()).collect::<Vec<_>>())
            .collect();
        assert!(!at.is_empty(), "{what}: the value is not in the blob");
        cases.extend(
            at.into_iter()
                .take(8)
                .map(|offset| Case::write(what, offset, f32::NAN.to_le_bytes().to_vec())),
        );
    }
    cases
}

/// Where the hull of the standing hull collider keeps the normal of its first face: the kind, then
/// the points, the vertices and the faces, each list behind its length.
fn face_normals(blob: &[u8]) -> Vec<usize> {
    let mut found = Vec::new();
    for (_, collider) in solver(blob).colliders.iter() {
        let Some(hull) = collider.shape().as_convex_polyhedron() else {
            continue;
        };
        let bytes = bincode::serialize(collider.shared_shape()).unwrap();
        let points = hull.points().len();
        let normal = 4 + 8 + points * 12 + 8 + points * 8 + 8 + 8;
        let first = bincode::serialize(&hull.faces()[0].normal).unwrap();
        assert_eq!(bytes[normal..normal + 12], first[..], "the hull's layout");
        found.extend(places(blob, &bytes).map(|at| at + normal));
    }
    assert!(!found.is_empty());
    found
}

/// NaN and infinity written over the insides of each kind of shape.
fn wild_shapes(blob: &[u8]) -> Vec<Case> {
    let mut cases = Vec::new();
    let targets = [
        ("mesh vertex", VERTEX_Y),
        ("height", HEIGHT),
        ("heightfield scale", FIELD_SCALE),
        ("hull point", HULL),
        ("part pose", PART_AT),
        ("ball radius", RADIUS),
    ];
    let normals = face_normals(blob);
    for (value, wild) in [("NaN", f32::NAN), ("infinite", f32::INFINITY)] {
        let bytes = wild.to_le_bytes();
        for (what, target) in targets {
            let at: Vec<usize> = places(blob, &target.to_le_bytes()).collect();
            assert!(!at.is_empty(), "{what}: the value is not in the blob");
            let what = format!("{value} {what}").leak();
            cases.extend(
                at.into_iter()
                    .take(12)
                    .map(|offset| Case::write(what, offset, bytes.to_vec())),
            );
        }
        let what = format!("{value} hull normal").leak();
        cases.extend(
            normals
                .iter()
                .map(|&offset| Case::write(what, offset, bytes.to_vec())),
        );
    }
    cases
}

/// A compound nested [`NESTING`] levels in place of the standing one, built by repeating the bytes
/// of one level.
fn nested(blob: &[u8]) -> Case {
    let ball = SharedShape::ball(0.5);
    let one = SharedShape::compound(vec![(Pose::from_translation(Vector::ZERO), ball.clone())]);
    let (one, ball) = (
        bincode::serialize(&one).unwrap(),
        bincode::serialize(&ball).unwrap(),
    );
    let at = one
        .windows(ball.len())
        .position(|window| window == ball)
        .unwrap();
    let mut bytes = one[..at].repeat(NESTING);
    bytes.extend(&ball);
    bytes.extend(one[at + ball.len()..].repeat(NESTING));

    let solver = solver(blob);
    let compound = solver
        .colliders
        .iter()
        .find(|(_, co)| co.parent().is_some() && co.shape().as_compound().is_some())
        .map(|(_, co)| bincode::serialize(co.shared_shape()).unwrap())
        .expect("a compound");
    let offset = places(blob, &compound)
        .next()
        .expect("the compound is in the blob");
    Case {
        what: "nested compound",
        offset,
        replaces: compound.len(),
        bytes,
    }
}

fn cases(world: usize, blob: &[u8]) -> Vec<Case> {
    let mut cases = if world == 0 {
        nans(blob)
    } else {
        let mut cases = vec![nested(blob)];
        cases.extend(wild_shapes(blob));
        cases
    };
    cases.extend(flips(blob));
    cases
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "\n{line}");
    let _ = out.flush();
}

#[test]
#[ignore = "run by a_changed_byte_never_crashes_or_hangs, in its own process"]
// Not sim code: the watchdog needs a thread and the wall clock.
#[allow(clippy::disallowed_methods)]
fn child() {
    let Ok(range) = std::env::var(CASES_ENV) else {
        return;
    };
    let (start, end) = range.split_once("..").unwrap();
    let (start, end): (usize, usize) = (start.parse().unwrap(), end.parse().unwrap());
    static SINCE: AtomicU64 = AtomicU64::new(0);
    let epoch = Instant::now();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let since = SINCE.load(Ordering::Relaxed);
            if since != 0 && epoch.elapsed() > Duration::from_millis(since) + CASE_LIMIT {
                eprintln!("\n@died timeout");
                std::process::abort();
            }
        }
    });
    let world_number: usize = std::env::var(WORLD_ENV).unwrap().parse().unwrap();
    let source = WORLDS[world_number]();
    let cases = cases(world_number, &source.blob);
    std::panic::set_hook(Box::new(|info| {
        say(&format!("@panic {}", info.to_string().replace('\n', " ")));
    }));
    for (number, case) in cases.iter().enumerate().take(end).skip(start) {
        say(&format!("@case {number}"));
        let mut blob = source.blob.clone();
        blob.splice(
            case.offset..case.offset + case.replaces,
            case.bytes.iter().copied(),
        );
        let mut world = ecs_of(&source.world);
        meshes(&mut world);
        SINCE.store(1 + epoch.elapsed().as_millis() as u64, Ordering::Relaxed);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let Ok(restored) = PhysicsWorld::from_bytes(&blob, TickRate::DEFAULT) else {
                return "refused";
            };
            world.insert_resource(restored);
            let mut schedule = schedule_with(PhysicsSettings::new(PhysicsSpace::Free));
            use_world(&mut world, &mut schedule);
            "loaded"
        }));
        // A damaged world may panic on drop too.
        let dropped = catch_unwind(AssertUnwindSafe(|| drop(world)));
        SINCE.store(0, Ordering::Relaxed);
        match (outcome, dropped) {
            (Ok(what), Ok(())) => say(&format!("@{what}")),
            _ => say("@panicked"),
        }
    }
    say("@end");
}

#[derive(Default, Debug)]
struct Tally {
    /// Panics of a debug-only assertion, in a dev build.
    debug_only: usize,
    /// Panics of the narrow phase on a shape of another size, which a live world can also hold.
    odd_size: usize,
    loaded: usize,
    refused: usize,
    panicked: usize,
    memory: usize,
    hung: usize,
    crashed: usize,
}

/// What the whole sweep accumulates, over every child.
#[derive(Default)]
struct Sweep {
    tally: Tally,
    culprits: Vec<String>,
    /// Offsets of shape sizes whose change panicked in the narrow phase.
    odd: Vec<usize>,
}

/// Runs cases from `start` in one child until it finishes or dies; returns the next case to run.
// Not sim code: the child's pipes are drained on threads, under a deadline.
#[allow(clippy::disallowed_methods)]
fn run_child(
    world: usize,
    cases: &[Case],
    blob: &[u8],
    sizes: &[std::ops::Range<usize>],
    start: usize,
    sweep: &mut Sweep,
    limit: Duration,
) -> usize {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--ignored", "--nocapture"])
        .env(CASES_ENV, format!("{start}..{}", cases.len()))
        .env(WORLD_ENV, world.to_string())
        .env("LUDION_THREADS", "2")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let mut stderr = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let (send, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in stdout.split(b'\n') {
            let Ok(line) = line else { break };
            if send
                .send(String::from_utf8_lossy(&line).into_owned())
                .is_err()
            {
                break;
            }
        }
    });
    let deadline = Instant::now() + limit;
    let (mut current, mut panic, mut ended) = (None, String::new(), false);
    loop {
        match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => {
                if let Some(number) = line.strip_prefix("@case ") {
                    current = Some(number.parse::<usize>().unwrap());
                    panic.clear();
                } else if line == "@loaded" {
                    sweep.tally.loaded += 1;
                } else if line == "@refused" {
                    sweep.tally.refused += 1;
                } else if let Some(why) = line.strip_prefix("@panic ") {
                    if panic.is_empty() {
                        panic = why.to_string();
                    }
                } else if line == "@panicked" {
                    let n = current.unwrap();
                    let place = panic.replace('\\', "/");
                    let case = &cases[n];
                    if cfg!(debug_assertions)
                        && DEBUG_ASSERTIONS
                            .iter()
                            .any(|(file, part)| place.contains(file) && place.contains(part))
                    {
                        sweep.tally.debug_only += 1;
                    } else if (place.contains("query/epa") || place.contains("query/gjk"))
                        && sizes.iter().any(|size| {
                            size.start < case.offset + case.bytes.len() && case.offset < size.end
                        })
                    {
                        sweep.tally.odd_size += 1;
                        sweep.odd.push(case.offset);
                    } else {
                        sweep.tally.panicked += 1;
                        sweep
                            .culprits
                            .push(culprit(n, case, blob, &format!("panic: {panic}")));
                    }
                } else if line == "@end" {
                    ended = true;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                child.kill().unwrap();
                panic!("the sweep outran {limit:?} at case {current:?}");
            }
        }
    }
    let status = child.wait().unwrap();
    let errors = errors.join().unwrap();
    if ended {
        return cases.len();
    }
    let Some(number) = current else {
        panic!("the child ran no case ({status}): {errors}");
    };
    let how = if errors.contains("memory allocation of") {
        sweep.tally.memory += 1;
        "over the memory cap".to_string()
    } else if errors.contains("@died timeout") {
        sweep.tally.hung += 1;
        "hung".to_string()
    } else {
        sweep.tally.crashed += 1;
        let last: Vec<&str> = errors.lines().rev().take(3).collect();
        format!("died ({status}) {last:?}")
    };
    sweep.culprits.push(culprit(
        number,
        &cases[number],
        blob,
        &format!("{how} {panic}"),
    ));
    number + 1
}

fn culprit(number: usize, case: &Case, blob: &[u8], how: &str) -> String {
    let old = &blob[case.offset..case.offset + case.replaces.min(8)];
    let new = &case.bytes[..case.bytes.len().min(8)];
    format!(
        "case {number} offset {} {} {old:02x?} -> {new:02x?}: {how}",
        case.offset, case.what
    )
}

#[test]
// Not sim code: the overall deadline and the printed time.
#[allow(clippy::disallowed_methods)]
fn a_changed_byte_never_crashes_or_hangs() {
    let limit = Duration::from_secs(if exhaustive() { 4 * 3600 } else { 600 });
    let mut culprits = Vec::new();
    for (world, source) in WORLDS.into_iter().enumerate() {
        let blob = source().blob;
        let cases = cases(world, &blob);
        let sizes = shape_sizes(&blob);
        let (mut sweep, mut next) = (Sweep::default(), 0);
        let clock = Instant::now();
        while next < cases.len() {
            next = run_child(world, &cases, &blob, &sizes, next, &mut sweep, limit);
        }
        let Sweep {
            tally,
            culprits: found,
            mut odd,
        } = sweep;
        println!(
            "world {world}: blob {} bytes, {} cases in {:?}: {tally:?}",
            blob.len(),
            cases.len(),
            clock.elapsed()
        );
        odd.sort_unstable();
        odd.dedup();
        println!("shape sizes whose change panics in the narrow phase: {odd:?}");
        culprits.extend(found.into_iter().map(|c| format!("world {world} {c}")));
    }
    assert!(
        culprits.is_empty(),
        "{} damaged blobs crashed, hung or panicked:\n{}",
        culprits.len(),
        culprits.join("\n")
    );
}

type Node = ([f32; 3], u32, [f32; 3], u32);
/// `parry3d::partitioning::Bvh`, field by field: the wide nodes, their parents, the leaf map, the
/// optimizer's state and the free nodes.
type Tree = (
    Vec<(Node, Node)>,
    Vec<u64>,
    (u64, Vec<Option<u64>>),
    (u32, u32),
    Vec<u32>,
);

/// The blob with its tree rearranged into one chain over the same leaves, `depth` nodes deep:
/// every node holds one leaf and the rest of the chain.
fn chained(blob: &[u8], depth: usize) -> Vec<u8> {
    // The broad phase starts with its tree: a node count and the first node.
    let phase = bincode::serialize(&solver(blob).broad_phase).unwrap();
    let at = places(blob, &phase[..72])
        .next()
        .expect("the tree is in the blob");
    let old: Tree = codec().deserialize(&blob[at..]).unwrap();
    let old_len = bincode::serialize(&old).unwrap().len();
    let leaves: Vec<Node> = old
        .0
        .iter()
        .flat_map(|&(left, right)| [left, right])
        .filter(|node| node.3 & 0x3fff_ffff == 1)
        .collect();
    let count = leaves.len();
    assert_eq!(count, depth + 1, "one collider a leaf");
    // The box of each tail of the chain, from the deepest up.
    let mut rest = vec![leaves[count - 1]; count];
    for i in (0..count - 1).rev() {
        let (a, b) = (leaves[i], rest[i + 1]);
        let mins = std::array::from_fn(|k| a.0[k].min(b.0[k]));
        let maxs = std::array::from_fn(|k| a.2[k].max(b.2[k]));
        rest[i] = (mins, i as u32, maxs, (count - i) as u32);
    }
    let mut chain: Tree = Default::default();
    chain.2 = (old.2.0, vec![None; old.2.1.len()]);
    for i in 0..depth {
        let last = i + 1 == depth;
        let right = if last { leaves[count - 1] } else { rest[i + 1] };
        chain.0.push((leaves[i], right));
        chain
            .1
            .push(if i == 0 { 0 } else { (i as u64 - 1) << 1 | 1 });
        chain.2.1[leaves[i].1 as usize] = Some((i as u64) << 1);
        if last {
            chain.2.1[right.1 as usize] = Some((i as u64) << 1 | 1);
        }
    }
    let mut out = blob[..at].to_vec();
    out.extend(bincode::serialize(&chain).unwrap());
    out.extend(&blob[at + old_len..]);
    out
}

/// A floor, one falling box and enough static ones for a tree `depth` nodes deep.
fn row(depth: usize) -> Source {
    let mut world = World::new();
    floor(&mut world);
    let cube = Shape::Box {
        half_extents: [0.5; 3],
    };
    let body = Body::Rigid(RigidBody {
        mass: 1.0,
        ..RigidBody::default()
    });
    spawn(&mut world, cube.clone(), body, [0.0, 2.0, 0.0], [0.0; 3]);
    for i in 0..depth - 1 {
        let at = [(i + 1) as f32 * 2.0, 0.5, 0.0];
        spawn(&mut world, cube.clone(), Body::new_static(), at, [0.0; 3]);
    }
    let mut schedule = schedule_with(PhysicsSettings::new(PhysicsSpace::Free));
    tick(&mut world, &mut schedule, 0);
    let blob = physics(&mut world).to_bytes().unwrap();
    Source { world, blob }
}

#[test]
#[ignore = "run by a_tree_at_the_depth_limit_steps_and_one_deeper_is_refused, in its own process"]
fn chain_child() {
    let Ok(depth) = std::env::var(CHAIN_ENV) else {
        return;
    };
    let source = row(depth.parse().unwrap());
    let blob = chained(&source.blob, depth.parse().unwrap());
    let mut world = ecs_of(&source.world);
    match PhysicsWorld::from_bytes(&blob, TickRate::DEFAULT) {
        Ok(restored) => {
            world.insert_resource(restored);
            let mut schedule = schedule_with(PhysicsSettings::new(PhysicsSpace::Free));
            use_world(&mut world, &mut schedule);
            say("@loaded");
        }
        Err(why) => say(&format!("@refused {why}")),
    }
}

#[test]
fn a_tree_at_the_depth_limit_steps_and_one_deeper_is_refused() {
    let run = |depth: usize, threads: &str| {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "chain_child", "--ignored", "--nocapture"])
            .env(CHAIN_ENV, depth.to_string())
            .env("LUDION_THREADS", threads)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "depth {depth}, {threads} threads: {}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        text
    };
    for threads in ["1", "2"] {
        let text = run(DEEPEST, threads);
        assert!(text.contains("@loaded"), "{text}");
    }
    let text = run(DEEPEST + 1, "2");
    assert!(text.contains("the tree is deeper than 1024"), "{text}");
}

#[test]
#[ignore = "a measurement, run in release"]
// A measurement: it reads the wall clock and nothing depends on it.
#[allow(clippy::disallowed_methods)]
fn load_time() {
    let mut world = World::new();
    floor(&mut world);
    for i in 0..2000_u32 {
        let at = [
            (i % 20) as f32 * 1.1 - 11.0,
            0.5 + (i / 400) as f32 * 1.05,
            (i / 20 % 20) as f32 * 1.1 - 11.0,
        ];
        let body = Body::Rigid(RigidBody {
            mass: 1.0,
            ..RigidBody::default()
        });
        spawn(
            &mut world,
            Shape::Box {
                half_extents: [0.5; 3],
            },
            body,
            at,
            [0.0; 3],
        );
    }
    let mut schedule = schedule_with(PhysicsSettings::new(PhysicsSpace::Free));
    for frame in 0..120 {
        tick(&mut world, &mut schedule, frame);
    }
    let blob = physics(&mut world).to_bytes().unwrap();
    let mut times: Vec<Duration> = (0..50)
        .map(|_| {
            let clock = Instant::now();
            let restored = PhysicsWorld::from_bytes(&blob, TickRate::DEFAULT).unwrap();
            let time = clock.elapsed();
            drop(restored);
            time
        })
        .collect();
    times.sort_unstable();
    println!(
        "blob {} bytes, load median {:?}, minimum {:?}",
        blob.len(),
        times[25],
        times[0]
    );
}

/// A mesh of about 50,000 triangles with bodies resting on it.
#[test]
#[ignore = "a measurement, run in release"]
// A measurement: it reads the wall clock and nothing depends on it.
#[allow(clippy::disallowed_methods)]
fn load_time_of_a_large_mesh() {
    const SIDE: u32 = 158;
    let mut world = World::new();
    world.insert_resource(ColliderMeshes::new(Box::new(|_| {
        let mut vertices = Vec::new();
        for z in 0..=SIDE {
            for x in 0..=SIDE {
                let y = ((x * 7 + z * 3) % 5) as f32 * 0.02;
                vertices.push([x as f32 * 0.5 - 40.0, y, z as f32 * 0.5 - 40.0]);
            }
        }
        let mut triangles = Vec::new();
        for row in 0..SIDE {
            for col in 0..SIDE {
                let a = row * (SIDE + 1) + col;
                let (b, c, d) = (a + 1, a + SIDE + 1, a + SIDE + 2);
                triangles.push([a, c, b]);
                triangles.push([b, c, d]);
            }
        }
        Ok(TriangleMesh {
            vertices,
            triangles,
            hash: 2,
            ..Default::default()
        })
    })));
    let ground = Shape::Mesh {
        path: "large.mesh.yaml".into(),
    };
    spawn(&mut world, ground, Body::new_static(), [0.0; 3], [0.0; 3]);
    for i in 0..100_u32 {
        let at = [
            (i % 10) as f32 * 3.0 - 15.0,
            0.4,
            (i / 10) as f32 * 3.0 - 15.0,
        ];
        let body = Body::Rigid(RigidBody {
            mass: 1.0,
            ..RigidBody::default()
        });
        spawn(&mut world, block(0.3), body, at, [0.0; 3]);
    }
    let mut schedule = schedule_with(PhysicsSettings::new(PhysicsSpace::Free));
    for frame in 0..60 {
        tick(&mut world, &mut schedule, frame);
    }
    let blob = physics(&mut world).to_bytes().unwrap();
    let mut times: Vec<Duration> = (0..50)
        .map(|_| {
            let clock = Instant::now();
            let restored = PhysicsWorld::from_bytes(&blob, TickRate::DEFAULT).unwrap();
            let time = clock.elapsed();
            drop(restored);
            time
        })
        .collect();
    times.sort_unstable();
    println!(
        "mesh: blob {} bytes, load median {:?}, minimum {:?}",
        blob.len(),
        times[25],
        times[0]
    );
}
