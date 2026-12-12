//! [`move_thrust`]: one tick of a [`ThrustMotor`](super::ThrustMotor).

use ludion_core::ids::EntityId;
use ludion_core::math::sqrt;
use ludion_ecs::{Parent, World};
use ludion_spatial::{Body, Collider, Shape, Velocity};

use super::component::{
    ThrustCollision, ThrustIntent, ThrustLinear, ThrustMotor, ThrustMotorState, ThrustTurn, check,
};
use super::contact::{
    Mover, Resolved, SurfaceSpeed, Touch, add, cross, dot, farthest, length, scale, sub,
};
use super::integrate::{Step, integrate};
use super::report::{ThrustContact, ThrustError, ThrustReport};
use crate::motor::{CharacterMotor, MIN_OPPOSING};
use crate::pose::PhysicsPose;
use crate::world::{PhysicsWorld, tick_serial};

/// Why `collider` cannot carry a thrust motor, phrased to follow the entity: `None` when it can. A
/// thrust motor needs a non-sensor kinematic sphere, box, capsule, cylinder, convex or compound
/// collider.
pub fn thrust_collider_fault(collider: Option<&Collider>) -> Option<&'static str> {
    let Some(collider) = collider else {
        return Some("has no Collider");
    };
    if !matches!(
        collider.shape,
        Shape::Sphere { .. }
            | Shape::Box { .. }
            | Shape::Capsule { .. }
            | Shape::Cylinder { .. }
            | Shape::Convex { .. }
            | Shape::Compound { .. }
    ) {
        return Some("has a Collider shape a thrust motor cannot use");
    }
    if !matches!(collider.body, Body::Kinematic(_)) {
        return Some("has a Collider that is not kinematic");
    }
    if collider.sensor {
        return Some("has a Collider that is a sensor");
    }
    None
}

/// The first field of `motor` out of range, as its JSON pointer and a reason: `None` when it is
/// sound. The run-time twin of the `L1790` check a scene file gets.
pub fn thrust_motor_fault(motor: &ThrustMotor) -> Option<(&'static str, String)> {
    check(motor).err()
}

/// Moves `entity`'s thrust motor one tick under `intent`: integrates its `Velocity` and orientation
/// within the motor's limits and writes the pose `P` and the `Velocity`.
///
/// Axes: forward is local `-Z`, right `+X`, up `+Y`. A tick turns first, then applies thrust, drag
/// and grip along the new local axes, then the speed cap, then moves by `velocity * dt`. Each local
/// axis integrates in closed form, `v' = v * exp(-k*dt) + a * (1 - exp(-k*dt)) / k` with
/// `k = drag` forward and `k = drag + grip` sideways and up, so the terminal speed under constant
/// thrust is `min(max_speed, a / k)`. A speed above `max_speed` (a lowered cap, a knockback) bleeds
/// off by at least the largest acceleration per second, never snapping. `Velocity` is world-space
/// m/s and rad/s; absent, the motor starts from rest and inserts it.
///
/// The body then moves against the physics world, up to six hits a tick, each hit changing the
/// velocity the rest of the tick runs at. It first pushes out of anything closer than half its
/// `skin_width`, then moves by `velocity * dt`, stopping a skin short of an obstacle. The
/// [`ThrustCollision`] of the motor answers a hit with surface speed `u` along the obstacle's normal:
/// `slide` sets the velocity's part along the normal to `u` (two planes at a corner are solved
/// together, a third stops the body), `stop` keeps only `n * u` and drops the rest of the tick, and
/// `bounce { restitution }` returns `u + e * (u - v.n)`, sliding instead when the closing speed is
/// under twice the largest acceleration times `dt`, so a body pressed on a wall does not chatter. A
/// static or rigid obstacle has surface speed `0`; a kinematic one its velocity at the contact from
/// the last step, except that another thrust motor, a `CharacterMotor` or any collider below one
/// stops the body without shoving it (only its retreat counts). A rigid prop free to move does not
/// block: it is reported and pushed by the physics step; a pinned one blocks like a wall. A body
/// hard-locked to a plane resolves contacts in the plane, and an obstacle above or below it does
/// not block. A shape with several parts (`compound`) gives each part its own contact.
///
/// **A sprung plane.** With a [`ThrustSpring`](super::ThrustSpring) the body may leave the plane's
/// `at` along its normal and is brought back, while its orientation stays in the plane. `up` thrust
/// lifts it off; the normal part of a desired velocity is ignored, but a written `Velocity`'s is
/// kept and damped. `drag`, `grip` and `max_speed` act in the plane only. Contacts are resolved in
/// full 3D: a floor blocks and can push the body up. The spring's `max_offset` is a wall at rest
/// that the sweep meets like any other, with no contact reported: outward speed is lost, whatever
/// the collision mode, so a ramp taller than it blocks the body. A body already beyond it (`at`
/// ran away or jumped) is first swept back, with no speed gained; only an obstacle may hold or push
/// it beyond. The damping is against the world, so a moving `at` is trailed by about
/// `2 * speed / response`. With `collision: stop` a floor the spring presses on holds the body in
/// place.
///
/// **One speed rule.** After every response the speed is at most the larger of `incoming` (the
/// tick's speed after thrust, drag and the spring, before any contact), the motor's `max_speed` and
/// `fastest` (the largest whole surface velocity of an obstacle answered this tick that moves into
/// the body; a self-driven obstacle counts `0`). The part that answers the contacts is kept first
/// and the free part takes what is left, so a body is never left moving into a plane. A bounce adds
/// no speed past it, and a motor with `max_speed` near `0` can be overrun by a closing wedge:
/// the body is held at the wall's speed and reads `stuck`. Two planes that nearly oppose (normals
/// within about 8° of opposite) squeeze: across the gap, along the line between the two walls,
/// the body takes the value nearest zero between what the two ask, so a pair that moves as one
/// carries it. The crease and the bisector are what is kept, so a body coasting between a wall
/// and one closing on it keeps its speed along.
/// A bounce needs room: it slides when a near-opposite plane was answered and the body has not
/// moved more than a skin since. A body beside a retreating wall follows it a tick behind, at its
/// full speed along it: the tick's move drops the part into the wall, while the velocity keeps it.
/// Surface speeds are metres per gameplay second, whatever the physics step's scale.
///
/// **Its own subtree.** The motor looks through every collider below it in the hierarchy, at any
/// depth: such a collider never blocks, pushes or appears in the report. The test is live, so a child
/// reparented away is an obstacle at once, and one that still overlaps the body pushes it;
/// `IgnoreCollisions` or a layer avoids that. Other bodies still meet the child. A child of another
/// motor that overlaps a resting body still pushes it out, so it can carry it along, at velocity 0.
///
/// [`ThrustReport::contacts`] lists every obstacle pushed from or met. `stuck` means the body
/// overlaps an obstacle by more than the skin and no clear pose lies within reach: the pose is
/// kept, and thrusting out works while thrusting in does not. `turn_blocked` means the tick's turn
/// was undone because its end pose overlapped, so the rotation is kept and the angular velocity is
/// zero. A turn is tested at its end pose only: a long, fast-turning body can pass a thin obstacle.
///
/// **Order and moving obstacles.** A body sees every other where it was at the last physics step,
/// and a pose written this tick reaches the solver only in the write pass, so the result does not
/// depend on the order of the calls; equal gaps fall to spawn rank. Because each body sees the other
/// where it was, a kinematic obstacle's approach along the body's direction is counted too: the body
/// takes its share `travel / (travel + approach)` of the gap. Only a straight approach counts: a
/// crossing path or a body at rest falls to the next tick's depenetration, and an obstacle that moves
/// more than half the body's extent along its motion in one tick can pass a body at rest.
///
/// **Seams.** Abutting boxes, cylinders and convex shapes meet a body as one surface: a part lying
/// wholly outside a flat face of an obstacle is not stopped by what is below that face's plane
/// (meshes, heightfields and terrain have no such faces here). A step blocks when its top is above
/// the body's underside, which rides 2 mm to one skin over a floor, so a lip lower than that gap
/// is not in the way and a step of a skin or more always is in that of a body resting one skin up.
///
/// **Far from the origin.** The move a position's precision drops (3.9 mm at 50 km) is kept in
/// [`ThrustMotorState`] and added back next tick, so a slow body keeps its speed there instead of
/// stalling or running fast. A position rounds by up to 3.4 mm, so keep `skin_width` at `0.01` or
/// more when the world reaches 50 km.
///
/// The `dt` is [`PhysicsWorld::gameplay_dt`]: `0` on a held clock, which writes nothing and reports
/// the current velocity, and scaled under a `GameClock` scale. Call it once per body per tick from a
/// system registered **before** [`install`](crate::install)'s; a second call is
/// [`ThrustError::AlreadyMoved`].
///
/// The checks come in this order: [`ThrustError::NoMotor`], `NoPose`, `Parented`, `NoCollider`
/// (see [`thrust_collider_fault`]; a `CharacterMotor` beside the motor counts), `InvalidMotor`,
/// `NonFinite`, `NoPhysicsWorld` (the world's first tick), `AlreadyMoved`. An error writes nothing.
///
/// ```no_run
/// # use ludion_ecs::{SystemCtx, World};
/// # use ludion_physics::{move_thrust, PhysicsPose, ThrustIntent, ThrustLinear};
/// # use ludion_core::ids::EntityId;
/// fn drive<P: PhysicsPose>(world: &mut World, _ctx: &SystemCtx, body: EntityId) {
///     let intent = ThrustIntent {
///         linear: ThrustLinear::Axes { forward: 1.0, right: 0.0, up: 0.0 },
///         ..ThrustIntent::default()
///     };
///     if let Ok(report) = move_thrust::<P>(world, body, intent) {
///         let _ = report.speed;
///     }
/// }
/// ```
pub fn move_thrust<P: PhysicsPose>(
    world: &mut World,
    entity: EntityId,
    intent: ThrustIntent,
) -> Result<ThrustReport, ThrustError> {
    let motor = world
        .get::<ThrustMotor>(entity)
        .ok()
        .flatten()
        .cloned()
        .ok_or(ThrustError::NoMotor(entity))?;
    let (position, rotation) = world
        .get::<P>(entity)
        .ok()
        .flatten()
        .map(|pose| (pose.translation(), pose.rotation_quat()))
        .ok_or(ThrustError::NoPose(entity))?;
    if world.has::<Parent>(entity) {
        return Err(ThrustError::Parented(entity));
    }
    if let Some(reason) = thrust_collider_fault(world.get::<Collider>(entity).ok().flatten()) {
        return Err(ThrustError::NoCollider { entity, reason });
    }
    if world.has::<CharacterMotor>(entity) {
        return Err(ThrustError::NoCollider {
            entity,
            reason: "also has a CharacterMotor",
        });
    }
    if let Err((pointer, reason)) = check(&motor) {
        return Err(ThrustError::InvalidMotor {
            entity,
            reason: format!("{pointer}: {reason}"),
        });
    }
    let velocity = world
        .get::<Velocity>(entity)
        .ok()
        .flatten()
        .copied()
        .unwrap_or_default();
    let non_finite = |what| ThrustError::NonFinite { entity, what };
    if !intent_is_finite(&intent) {
        return Err(non_finite("intent"));
    }
    if !velocity
        .linear
        .iter()
        .chain(&velocity.angular)
        .all(|c| c.is_finite())
    {
        return Err(non_finite("Velocity"));
    }
    if !position.iter().chain(&rotation).all(|c| c.is_finite()) {
        return Err(non_finite("pose"));
    }
    let physics = world
        .resource::<PhysicsWorld>()
        .ok_or(ThrustError::NoPhysicsWorld)?;
    if physics.has_carried(world, entity) {
        return Err(ThrustError::AlreadyMoved(entity));
    }
    let collider = world
        .get::<Collider>(entity)
        .ok()
        .flatten()
        .ok_or(ThrustError::NoCollider {
            entity,
            reason: "has no Collider",
        })?;
    let mover = Mover::new(world, physics, entity, collider, &motor)
        .map_err(|reason| ThrustError::NoCollider { entity, reason })?;
    let dt = physics.gameplay_dt(world);
    if dt == 0.0 {
        let report = ThrustReport {
            velocity: velocity.linear,
            angular_velocity: velocity.angular,
            speed: length(velocity.linear),
            moved: [0.0; 3],
            ..ThrustReport::default()
        };
        if let Some(physics) = world.resource_mut::<PhysicsWorld>() {
            physics.record_thrust_report(entity, &report);
        }
        return Ok(report);
    }

    let stored = world
        .get::<ThrustMotorState>(entity)
        .ok()
        .flatten()
        .cloned()
        .unwrap_or_default();
    let owed = stored.remainder;
    let obstacle_time = physics.obstacle_time();
    let mover = mover.with_obstacle_time(obstacle_time);
    let owed = if owed.iter().all(|c| c.is_finite()) {
        owed
    } else {
        [0.0; 3]
    };
    let step = integrate(
        &motor,
        position,
        rotation,
        velocity.linear,
        velocity.angular,
        &intent,
        dt,
        owed,
    );
    let mover = mover.gather_around(position, length(step.displacement));
    let mut placed = displace(&mover, &motor, position, owed, rotation, &step, dt);
    if placed.blocked {
        // A tick that meets an obstacle drops the owed move into it: carried through, it would
        // push the body a step into the surface the cast just measured.
        let tangent = off_normals(owed, &placed.contacts);
        if tangent.map(f32::to_bits) != owed.map(f32::to_bits) {
            placed = displace(&mover, &motor, position, tangent, rotation, &step, dt);
        }
        placed.remainder = off_normals(placed.remainder, &placed.contacts);
    }
    if let Ok(Some(pose)) = world.get_mut::<P>(entity) {
        pose.set_translation(placed.translation);
        if placed.rotation.map(f32::to_bits) != rotation.map(f32::to_bits) {
            pose.set_rotation_quat(placed.rotation);
        }
    }
    let resolved = Velocity {
        linear: placed.velocity,
        angular: placed.angular,
    };
    if let Ok(Some(slot)) = world.get_mut::<Velocity>(entity) {
        *slot = resolved;
    } else {
        let _ = world.insert(entity, resolved);
    }
    let state = ThrustMotorState {
        remainder: placed.remainder,
    };
    if let Ok(Some(slot)) = world.get_mut::<ThrustMotorState>(entity) {
        if *slot != state {
            *slot = state;
        }
    } else {
        let _ = world.insert(entity, state);
    }
    let report = ThrustReport {
        velocity: placed.velocity,
        angular_velocity: placed.angular,
        speed: length(placed.velocity),
        moved: sub(placed.translation, position),
        contacts: placed.contacts,
        stuck: placed.stuck,
        turn_blocked: placed.turn_blocked,
    };
    let serial = tick_serial(world);
    if let Some(physics) = world.resource_mut::<PhysicsWorld>() {
        physics.carried.insert(entity, serial);
        physics.record_thrust_report(entity, &report);
    }
    Ok(report)
}

/// Where a tick leaves the body.
struct Placed {
    translation: [f32; 3],
    /// The move the pose's precision dropped, to be added back next tick.
    remainder: [f32; 3],
    rotation: [f32; 4],
    angular: [f32; 3],
    velocity: [f32; 3],
    contacts: Vec<ThrustContact>,
    stuck: bool,
    turn_blocked: bool,
    /// The sweep stopped at an obstacle.
    blocked: bool,
}

/// Motion iterations of one tick: each hit changes the velocity and the rest of the tick runs at
/// the new one.
const MAX_HITS: usize = 6;
/// Below this a velocity's square leaves `f32`'s range, so its direction cannot be taken; any
/// longer move is cast, however slow, because a move parked for later would skip its cast.
const MIN_MOVE: f32 = 1e-12;
/// A speed below this, in m/s, after contacts were answered is rounding left over from them.
const RESIDUE: f32 = 1e-5;
/// How far, in m/s, a velocity may sit inside an earlier plane before the plane needs correcting.
/// Flat: a correction is cheap, and one skipped lets the body press into what the plane belongs to.
const PLANE_TOLERANCE: f32 = 1e-3;
/// Two normals with a larger dot product are one plane.
const SAME_PLANE: f32 = 0.9999;
/// Two planes whose normals have a smaller dot product (within about 8 degrees of opposite) squeeze:
/// nothing across their crease can satisfy both.
const SQUEEZE: f32 = -0.99;
/// Two contacts of one entity with a larger dot product are one contact in the report.
const SAME_CONTACT: f32 = 0.999;

/// The velocity and the record of one tick's contacts.
struct Tick<'a, 'w> {
    mover: &'a Mover<'w>,
    collision: ThrustCollision,
    /// A bounce closing slower than this slides instead: a body pressed on a wall would chatter.
    chatter: f32,
    /// The speed a spring gave this tick: a bounce closing under twice its part along the normal
    /// slides too.
    pull: [f32; 3],
    /// How far from the origin, on its worst axis, the body or a kinematic obstacle touched this
    /// tick is: the positions whose rounding the wall speeds carry. It only grows.
    distance: f32,
    dt: f32,
    /// The speed the tick began with, after thrust, drag and the spring, before any contact.
    entry: f32,
    max_speed: f32,
    /// The largest surface velocity at a contact answered this tick whose obstacle moves into the
    /// body: the speed such an obstacle may carry it to.
    fastest: f32,
    velocity: [f32; 3],
    time_left: f32,
    /// The planes the tick's answers have met, as `(normal, surface speed)`.
    planes: Vec<([f32; 3], f32)>,
    /// Every distinct plane the tick has answered, with its obstacle; a bounce does not clear it.
    met: Vec<([f32; 3], EntityId)>,
    /// The normals the body's velocity points into after an answer: the tick's motion drops its
    /// part into each, because the body sees an obstacle where the last step left it.
    held: Vec<[f32; 3]>,
    contacts: Vec<ThrustContact>,
}

impl Tick<'_, '_> {
    /// Records `touch` at `normal` and returns its surface speed.
    fn note(&mut self, touch: &Touch, normal: [f32; 3]) -> SurfaceSpeed {
        let speed = self.mover.surface_speed(touch, normal);
        self.distance = self.distance.max(self.mover.kinematic_distance(touch));
        let impact_speed = (speed.raw - dot(self.velocity, normal)).max(0.0);
        let contact = ThrustContact {
            entity: touch.entity,
            point: touch.point,
            normal,
            impact_speed,
            surface: self.mover.surface(touch),
        };
        match self
            .contacts
            .iter_mut()
            .find(|known| known.entity == touch.entity && dot(known.normal, normal) > SAME_CONTACT)
        {
            Some(known) if impact_speed > known.impact_speed => *known = contact,
            Some(_) => {}
            None => self.contacts.push(contact),
        }
        speed
    }

    /// Records `touch` and answers it: the velocity into the obstacle is slid off, lost or
    /// returned.
    fn meet(&mut self, touch: &Touch, normal: [f32; 3]) {
        let speed = self.note(touch, normal);
        let u = speed.effective;
        let along = dot(self.velocity, normal);
        if along >= u {
            self.hold(normal);
            return;
        }
        self.fastest = self.fastest.max(speed.full);
        let repeat = self
            .met
            .iter()
            .any(|(known, entity)| *entity == touch.entity && dot(*known, normal) > SAME_PLANE);
        self.record(normal, touch.entity);
        match self.collision {
            ThrustCollision::Stop => self.stop(normal, u),
            // A moving obstacle that a bounce has already answered slides: two closing walls
            // would otherwise add speed at every one of the six hits. So does a body wedged
            // between near-opposite planes, which has no room to bounce in.
            ThrustCollision::Bounce { restitution }
                if u - along >= self.chatter.max(2.0 * dot(self.pull, normal).abs())
                    && (u <= 0.0 || !repeat)
                    && !self.opposed(normal) =>
            {
                self.bounce(normal, u, restitution);
            }
            _ => self.slide(normal, u),
        }
        self.hold(normal);
    }

    /// Adds `normal` to the planes met, unless the tick has answered it already.
    fn record(&mut self, normal: [f32; 3], entity: EntityId) {
        if !self
            .met
            .iter()
            .any(|(known, _)| dot(*known, normal) > SAME_PLANE)
        {
            self.met.push((normal, entity));
        }
    }

    /// Remembers `normal` when the velocity still points into it.
    fn hold(&mut self, normal: [f32; 3]) {
        if dot(self.velocity, normal) < 0.0
            && !self
                .held
                .iter()
                .any(|known| dot(*known, normal) > SAME_PLANE)
        {
            self.held.push(normal);
        }
    }

    /// Holds `normal` whatever the velocity does, and last, so [`Tick::motion`] ends with no part
    /// into it: projecting off a slanted held plane leaves a rounding residue outward, which would
    /// meet the limit again at distance 0 until the hits run out.
    fn hold_last(&mut self, normal: [f32; 3]) {
        self.held.retain(|known| dot(*known, normal) <= SAME_PLANE);
        self.held.push(normal);
    }

    /// The velocity without its part into each normal held, which is the move the rest of the
    /// tick makes: a body beside a retreating wall follows it a tick behind instead of casting
    /// against the wall where the last step left it.
    fn motion(&self) -> [f32; 3] {
        let mut motion = self.velocity;
        for _ in 0..6 {
            let mut changed = false;
            for normal in &self.held {
                let into = dot(motion, *normal);
                if into < 0.0 {
                    motion = sub(motion, scale(*normal, into));
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        motion
    }

    /// The speed no response may leave the body above: the tick's entry speed, the motor's limit
    /// or the fastest obstacle that carries it.
    fn cap(&self) -> f32 {
        self.entry.max(self.max_speed).max(self.fastest)
    }

    /// `hold`, which answers the contacts, kept first; `free` takes what the cap leaves.
    fn fit(&self, hold: [f32; 3], free: [f32; 3]) -> [f32; 3] {
        let cap = self.cap();
        // A speed whose square overflows has no length to cut by; `cap / held` would be NaN.
        if !cap.is_finite() {
            return add(hold, free);
        }
        let held = length(hold);
        if held >= cap {
            return if held > 0.0 {
                scale(hold, cap / held)
            } else {
                [0.0; 3]
            };
        }
        let room = (cap * cap - held * held).sqrt();
        let loose = length(free);
        if loose > room {
            add(hold, scale(free, room / loose))
        } else {
            add(hold, free)
        }
    }

    /// Whether a plane met earlier nearly opposes `normal`.
    fn opposed(&self, normal: [f32; 3]) -> bool {
        self.planes
            .iter()
            .any(|(known, _)| dot(*known, normal) < SQUEEZE)
    }

    /// Keeps only `n * u` and ends the tick, or nothing when a plane that nearly opposes `normal`
    /// is then violated.
    fn stop(&mut self, normal: [f32; 3], u: f32) {
        self.velocity = scale(normal, u);
        self.time_left = 0.0;
        let crushed = self.planes.iter().any(|(known, speed)| {
            dot(*known, normal) < SQUEEZE
                && dot(self.velocity, *known) < speed - self.stop_tolerance()
        });
        if crushed {
            self.velocity = [0.0; 3];
        }
        self.remember(normal, u);
    }

    /// Returns the part along `normal` as `u + restitution * (u - along)`, within the cap.
    fn bounce(&mut self, normal: [f32; 3], u: f32, restitution: f32) {
        let along = dot(self.velocity, normal);
        let tangent = sub(self.velocity, scale(normal, along));
        let cap = self.cap();
        let room = (cap * cap - dot(tangent, tangent)).max(0.0).sqrt();
        let out = (u + restitution * (u - along)).min(room).max(u);
        self.velocity = self.fit(scale(normal, out), tangent);
        self.planes = vec![(normal, u)];
    }

    /// Adds `normal` to the planes met, keeping the latest surface speed for a plane met before.
    /// Returns its index.
    fn remember(&mut self, normal: [f32; 3], u: f32) -> usize {
        match self
            .planes
            .iter()
            .position(|(known, _)| dot(*known, normal) > SAME_PLANE)
        {
            Some(index) => {
                self.planes[index] = (normal, u);
                index
            }
            None => {
                self.planes.push((normal, u));
                self.planes.len() - 1
            }
        }
    }

    /// Sets the velocity's part along `normal` to `u`, then keeps it off every plane met earlier.
    fn slide(&mut self, normal: [f32; 3], u: f32) {
        let along = dot(self.velocity, normal);
        self.velocity = add(self.velocity, scale(normal, u - along));
        let new = self.remember(normal, u);
        let violated: Vec<usize> = (0..self.planes.len())
            .filter(|&index| index != new && self.violates(index, PLANE_TOLERANCE))
            .collect();
        let stop = self.stop_tolerance();
        if violated.iter().filter(|&&i| self.violates(i, stop)).count() >= 2 {
            self.velocity = [0.0; 3];
            return;
        }
        // `min_by` keeps the first of equals, so reversing the order takes the deepest, then the
        // earliest.
        match violated
            .into_iter()
            .min_by(|&a, &b| self.depth(b).total_cmp(&self.depth(a)))
        {
            Some(earlier) => self.corner(earlier, new),
            None => {
                let hold = scale(normal, u);
                self.velocity = self.fit(hold, sub(self.velocity, hold));
            }
        }
    }

    /// How far, in m/s, the velocity sits inside the plane at `index`.
    fn depth(&self, index: usize) -> f32 {
        let (normal, u) = self.planes[index];
        u - dot(self.velocity, normal)
    }

    fn violates(&self, index: usize, tolerance: f32) -> bool {
        let (normal, u) = self.planes[index];
        dot(self.velocity, normal) < u - tolerance
    }

    /// How far, in m/s, a velocity may sit inside a plane before the body is stopped for it: a
    /// bound on what walls that move as one can differ by, so that rounding never stalls a body
    /// with nothing against it. Two walls are compared and each speed is the difference of two
    /// rounded positions, four roundings of one position step; a normal turned off the axes adds
    /// up the error of all three, `sqrt(3)` at most.
    fn stop_tolerance(&self) -> f32 {
        PLANE_TOLERANCE + 4.0 * sqrt(3.0) * f32::EPSILON * self.distance / self.dt
    }

    /// Solves both planes of a corner at once. Planes that nearly oppose squeeze instead; a
    /// crease too shallow to tell them apart stops the body.
    fn corner(&mut self, a: usize, b: usize) {
        let ((n1, u1), (n2, u2)) = (self.planes[a], self.planes[b]);
        let c = dot(n1, n2);
        if c < SQUEEZE {
            self.squeeze(a, b);
            return;
        }
        let det = 1.0 - c * c;
        let Some(axis) = crease(n1, n2).filter(|_| det >= 1e-6) else {
            self.velocity = crease(n1, n2).map_or([0.0; 3], |k| scale(k, dot(self.velocity, k)));
            return;
        };
        let r1 = u1 - dot(self.velocity, n1);
        let r2 = u2 - dot(self.velocity, n2);
        let fix = add(
            scale(n1, (r1 - c * r2) / det),
            scale(n2, (r2 - c * r1) / det),
        );
        self.velocity = add(self.velocity, fix);
        // The solve keeps the part along the crease and may blow up the part across it as the
        // planes approach opposite: the part across answers the contacts, so it stays first.
        let along = scale(axis, dot(self.velocity, axis));
        self.settle(a, b, sub(self.velocity, along), along);
    }

    /// Two planes that nearly oppose: nothing across their crease satisfies both. Across the gap,
    /// along the line `m` between the two walls, the body takes the value nearest zero between
    /// what the walls ask, so a pair that moves as one carries it. The crease and the bisector are
    /// kept; the part along the bisector is lost only when it runs into the narrowing side.
    fn squeeze(&mut self, a: usize, b: usize) {
        let ((n1, u1), (n2, u2)) = (self.planes[a], self.planes[b]);
        let apart = sub(n1, n2);
        let together = add(n1, n2);
        let m = scale(apart, 1.0 / length(apart));
        let co = length(apart) / 2.0;
        let si = length(together) / 2.0;
        let mut rest = sub(self.velocity, scale(m, dot(self.velocity, m)));
        let mut open = 0.0;
        // Below this the bisector is rounding noise: the planes are parallel.
        if 2.0 * si >= 1e-3 {
            let axis = scale(together, 1.0 / (2.0 * si));
            open = dot(rest, axis);
            let least = ((u1 + u2) / (2.0 * si)).min(0.0);
            if open < least {
                rest = add(rest, scale(axis, least - open));
                open = least;
            }
        }
        let low = (u1 - si * open) / co;
        let high = (si * open - u2) / co;
        let along = if low <= high {
            dot(self.velocity, m).clamp(low, high)
        } else {
            0.0_f32.clamp(high, low)
        };
        self.settle(a, b, scale(m, along), rest);
    }

    /// Takes the answer to a pair of planes: a third plane it violates stops the body, otherwise
    /// the cap is applied with `hold` first.
    fn settle(&mut self, a: usize, b: usize, hold: [f32; 3], free: [f32; 3]) {
        self.velocity = add(hold, free);
        let stop = self.stop_tolerance();
        if (0..self.planes.len()).any(|i| i != a && i != b && self.violates(i, stop)) {
            self.velocity = [0.0; 3];
        } else {
            self.velocity = self.fit(hold, free);
        }
    }
}

/// The far side of a sprung plane: the body may be `max_offset` from `at` along `normal` either
/// way. The sweep meets it as a wall at rest, by position, so it needs no memory.
#[derive(Clone, Copy)]
struct Limit {
    normal: [f32; 3],
    at: f32,
    max_offset: f32,
}

impl Limit {
    /// The distance along unit `direction` from `start + moved` to the limit `motion` heads for,
    /// with that limit's inward normal.
    fn ahead(
        &self,
        start: [f32; 3],
        moved: [f32; 3],
        motion: [f32; 3],
        direction: [f32; 3],
    ) -> Option<(f32, [f32; 3])> {
        let toward = dot(motion, self.normal);
        if toward == 0.0 {
            return None;
        }
        let side = if toward > 0.0 { 1.0 } else { -1.0 };
        let offset = (dot(start, self.normal) - self.at) + dot(moved, self.normal);
        let room = (self.max_offset - side * offset).max(0.0);
        let distance = room / dot(direction, self.normal).abs();
        Some((distance, scale(self.normal, -side)))
    }
}

/// Moves the body through one tick of `step` against the world, and returns where it ends: the one
/// place a displacement is applied. It first clears the new pose of overlaps, then holds the body
/// to its plane or within its spring's limit, then sweeps the velocity, answering each hit.
fn displace(
    mover: &Mover<'_>,
    motor: &ThrustMotor,
    start: [f32; 3],
    owed: [f32; 3],
    previous: [f32; 4],
    step: &Step,
    dt: f32,
) -> Placed {
    let skin = mover.skin;
    let mut rotation = step.rotation;
    let mut angular = step.angular;
    let mut turn_blocked = false;
    let mut refused = None;
    // The pose is `start + moved`: `moved` stays small, so a far-off body keeps the sub-step part
    // of its moves instead of rounding each one at its distance from the origin.
    let from = add(start, owed);
    let mut found = mover.depenetrate(from, rotation);
    if found.stuck && rotation.map(f32::to_bits) != previous.map(f32::to_bits) {
        let retry = mover.depenetrate(from, previous);
        if !retry.stuck {
            refused = found.blocker;
            found = retry;
            rotation = previous;
            angular = [0.0; 3];
            turn_blocked = true;
        }
    }
    let mut stuck = found.stuck;
    let mut blocker = if stuck { found.blocker } else { refused };
    if stuck {
        turn_blocked |= rotation.map(f32::to_bits) != previous.map(f32::to_bits);
        rotation = previous;
        angular = [0.0; 3];
    }
    let mut moved = if found.position.map(f32::to_bits) == from.map(f32::to_bits) {
        owed
    } else {
        sub(found.position, start)
    };
    let strongest = motor
        .acceleration
        .max(motor.strafe_acceleration)
        .max(motor.lift_acceleration);
    let mut tick = Tick {
        mover,
        collision: motor.collision,
        chatter: 2.0 * strongest * dt,
        pull: step.pull,
        distance: farthest(start),
        dt,
        entry: length(step.velocity),
        max_speed: motor.max_speed,
        fastest: 0.0,
        velocity: step.velocity,
        time_left: dt,
        planes: Vec::new(),
        met: Vec::new(),
        held: Vec::new(),
        contacts: Vec::new(),
    };
    if let Some(touch) = blocker.take() {
        let normal = mover
            .resolve(touch.normal)
            .map_or(touch.normal, |r| r.normal);
        tick.note(&touch, normal);
    }
    for (touch, resolved) in &found.pushed {
        tick.meet(touch, resolved.normal);
    }

    let mut on_plane = true;
    let mut blocked = false;
    let distance = length(step.snap);
    if distance > 0.0 {
        let direction = scale(step.snap, 1.0 / distance);
        let reach = mover.hits(add(start, moved), rotation, direction, distance + skin);
        let blocker = reach
            .into_iter()
            .find(|touch| !mover.is_free_prop(touch, direction, distance - touch.gap));
        if let Some(touch) = blocker {
            let opposing = -dot(touch.normal, direction);
            let advance = (touch.gap - skin / opposing.max(MIN_OPPOSING)).clamp(0.0, distance);
            moved = add(moved, scale(direction, advance));
            tick.note(&touch, touch.normal);
            on_plane = false;
        } else {
            moved = add(moved, step.snap);
        }
    }

    let limit = motor.plane.and_then(|plane| {
        plane.spring.map(|spring| Limit {
            normal: plane.axes.normal(),
            at: plane.at,
            max_offset: spring.max_offset,
        })
    });
    let height = limit.map(|limit| dot(moved, limit.normal).to_bits());
    for _ in 0..MAX_HITS {
        let motion = tick.motion();
        let speed = length(motion);
        let travel = speed * tick.time_left;
        if !travel.is_finite() || travel < MIN_MOVE {
            break;
        }
        let direction = scale(motion, 1.0 / speed);
        // A kinematic obstacle coming toward the body closes part of the gap itself, so the body
        // takes only its share: `stop * travel / (travel + approach)`. Each body sees the other
        // where it was at the last step, so two bodies closing on each other split the gap instead
        // of both using all of it.
        let longest = mover.approach_reach(travel, tick.time_left, rotation, direction);
        let at = add(start, moved);
        let mut passed = Vec::new();
        // Each solid hit's gap and the face it meets.
        let mut faces = Vec::new();
        let mut blocker: Option<(Touch, Resolved, f32, f32)> = None;
        for touch in mover.hits(
            at,
            rotation,
            direction,
            travel + skin / MIN_OPPOSING + longest,
        ) {
            match mover.resolve(touch.normal) {
                None => passed.push((touch, touch.normal)),
                Some(resolved) if mover.is_free_prop(&touch, direction, travel - touch.gap) => {
                    passed.push((touch, resolved.normal));
                }
                Some(resolved) => {
                    if let Some((_, face)) = touch.face {
                        faces.push((touch.gap, face));
                    }
                    let opposing = -dot(touch.normal, direction);
                    // The body stops at the smallest `gap - backoff`, which is not always the
                    // nearest hit: the back-off is 1 to 5 skins by the angle.
                    let stop = touch.gap - skin / opposing.max(MIN_OPPOSING);
                    let approach = mover.closing_speed(&touch, direction) * tick.time_left;
                    let approach = approach.min(longest);
                    let (blocks, share) = if approach == 0.0 {
                        (stop <= travel, stop)
                    } else {
                        (
                            stop <= travel + approach,
                            stop * travel / (travel + approach),
                        )
                    };
                    if blocks && blocker.is_none_or(|(_, _, _, best)| share < best) {
                        blocker = Some((touch, resolved, stop, share));
                    }
                }
            }
        }
        let mut reached = blocker.map_or(travel, |(_, _, _, share)| share.clamp(0.0, travel));
        let wall = limit
            .and_then(|limit| limit.ahead(start, moved, motion, direction))
            .filter(|&(distance, _)| distance < reached);
        if let Some((distance, _)) = wall {
            reached = distance;
        }
        for (touch, normal) in passed {
            if touch.gap <= reached + skin {
                tick.note(&touch, normal);
            }
        }
        if let Some((_, inward)) = wall {
            moved = add(moved, scale(direction, reached));
            tick.time_left = (tick.time_left - reached / speed).max(0.0);
            if matches!(tick.collision, ThrustCollision::Bounce { .. }) && reached > skin {
                tick.planes.clear();
            }
            tick.slide(inward, 0.0);
            tick.hold_last(inward);
            continue;
        }
        let Some((touch, resolved, _, share)) = blocker else {
            moved = add(moved, scale(motion, tick.time_left));
            break;
        };
        blocked = true;
        let advance = share.clamp(0.0, travel);
        moved = add(moved, scale(direction, advance));
        tick.time_left = (tick.time_left - advance / speed).max(0.0);
        let before: Vec<[f32; 3]> = faces
            .iter()
            .filter(|(gap, _)| *gap < touch.gap)
            .map(|&(_, face)| face)
            .collect();
        let at = add(start, moved);
        let refined = mover.refine(at, rotation, &touch, direction, &before, advance);
        let normal = mover.resolve(refined).map_or(resolved.normal, |r| r.normal);
        if matches!(tick.collision, ThrustCollision::Bounce { .. }) && advance > skin {
            tick.planes.clear();
        }
        tick.meet(&touch, normal);
    }

    if let Some(touch) = mover.overlap(add(start, moved), rotation) {
        stuck = true;
        tick.note(&touch, touch.normal);
    }
    // A residue of the answers to contacts is not a velocity: kept, it would drift the body.
    if !tick.contacts.is_empty() && length(tick.velocity) < RESIDUE {
        tick.velocity = [0.0; 3];
    }
    let mut position = add(start, moved);
    let mut planar = [false; 3];
    // A sprung body is put on `at` only once at rest there and when nothing but the snap moved it
    // along the normal: pinned after meeting a ramp, the climb would be undone.
    let resting = limit.is_none_or(|limit| {
        step.settled
            && found.position.map(f32::to_bits) == from.map(f32::to_bits)
            && height == Some(dot(moved, limit.normal).to_bits())
    });
    if let (Some(plane), true) = (&motor.plane, on_plane && resting) {
        for ((coordinate, axis), held) in position
            .iter_mut()
            .zip(plane.axes.normal())
            .zip(&mut planar)
        {
            if axis != 0.0 {
                *coordinate = plane.at;
                *held = true;
            }
        }
    }
    let mut remainder = sub(moved, sub(position, start));
    for ((owed, coordinate), held) in remainder.iter_mut().zip(position).zip(planar) {
        let step = coordinate.abs() * f32::EPSILON;
        *owed = if held { 0.0 } else { owed.clamp(-step, step) };
    }
    Placed {
        translation: position,
        remainder,
        rotation,
        angular,
        velocity: tick.velocity,
        contacts: tick.contacts,
        stuck,
        turn_blocked,
        blocked,
    }
}

/// The unit direction along which planes with normals `a` and `b` cross; `None` when it is too
/// short to tell.
fn crease(a: [f32; 3], b: [f32; 3]) -> Option<[f32; 3]> {
    let line = cross(a, b);
    let long = length(line);
    (long >= 1e-3).then(|| scale(line, 1.0 / long))
}

/// `owed` without its part along each contact's normal.
fn off_normals(owed: [f32; 3], contacts: &[ThrustContact]) -> [f32; 3] {
    contacts.iter().fold(owed, |left, contact| {
        let along = dot(left, contact.normal);
        if along < 0.0 {
            sub(left, scale(contact.normal, along))
        } else {
            left
        }
    })
}

fn intent_is_finite(intent: &ThrustIntent) -> bool {
    let linear = match intent.linear {
        ThrustLinear::Axes { forward, right, up } => [forward, right, up],
        ThrustLinear::Velocity(v) => v,
    };
    let (turn, up) = match intent.turn {
        ThrustTurn::Rates { pitch, yaw, roll } => ([pitch, yaw, roll], None),
        ThrustTurn::Face { direction, up } => (direction, up),
    };
    linear
        .iter()
        .chain(&turn)
        .chain(up.iter().flatten())
        .all(|c| c.is_finite())
}
