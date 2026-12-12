//! The thrust motor's queries against the physics world: casts, contacts and the surface speed of
//! what the body meets. Every part of the body's shape is queried on its own, so each gives its
//! own contact.

use ludion_core::ids::EntityId;
use ludion_core::math::sqrt;
use ludion_ecs::{Parent, World};
use ludion_spatial::Collider;
use rapier3d::prelude::{BoundingVolume, Pose, SharedShape, Vector};

use super::component::ThrustMotor;
use crate::motor::sweep::{BLOCKING, clean_normal};
use crate::motor::{CharacterMotor, Gather, motor_filter, motor_partners};
use crate::queries::QueryHit;
use crate::surface_tag::SurfaceId;
use crate::sweep::{Partners, SweepFilter};
use crate::world::{
    BodyKind, PhysicsWorld, cmp_triple, entity_from_bits, from_vector, shape_builder, to_vector,
};

/// Depenetration passes before the body gives up on a clear pose.
const PASSES: usize = 4;
/// The shortest flat part of a normal that still resolves a push in a plane.
const MIN_FLAT: f32 = 0.2;
/// Slack on the gather box beyond the move's own reach; a query outside it falls back to the BVH.
const GATHER_SLACK: f32 = 0.05;
/// The longest travel a gather box is sized for; a longer move falls back to the BVH.
const MAX_GATHER: f32 = 1e6;
/// The most `Parent` links followed from a candidate; a longer chain is a cycle. Matches
/// `MAX_HIERARCHY_DEPTH` in `ludion-engine`, which this crate cannot see.
const MAX_ANCESTORS: usize = 64;
/// How far outside a face plane a part must be to count as clear of it: above the rounding of a
/// pose near the origin, and small enough that a part level with a face is not clear of it.
const CLEAR: f32 = 1e-5;
/// The dot above which two unit normals are of one face.
const SAME_FACE: f32 = 0.999;

/// One obstacle meeting: from a cast (`gap` is the distance travelled to it) or from a contact
/// query (`gap` is the signed clearance, negative inside).
#[derive(Clone, Copy, Debug)]
pub(super) struct Touch {
    pub entity: EntityId,
    pub gap: f32,
    pub point: [f32; 3],
    /// World normal pointing out of the obstacle.
    pub normal: [f32; 3],
    /// The index of the body part that made it.
    pub part: usize,
    /// From a cast: the obstacle's flat face the part meets, as its distance along the cast and
    /// its normal; `None` when it has none, and from a contact query.
    pub face: Option<(f32, [f32; 3])>,
}

/// A normal usable for a push: unit length, and for a body in a plane lying in it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Resolved {
    pub normal: [f32; 3],
    /// The length of the normal's in-plane part before it was renormalized; `1` outside a plane.
    pub flat: f32,
}

/// What a depenetration found.
pub(super) struct Depenetrated {
    pub position: [f32; 3],
    /// No pose within reach overlaps by less than the skin.
    pub stuck: bool,
    /// The deepest resolvable contact the least-overlapping pose still has: what blocks a clear pose.
    pub blocker: Option<Touch>,
    /// The contacts pushed from, in order, with their in-plane normals.
    pub pushed: Vec<(Touch, Resolved)>,
}

/// The speed of an obstacle's surface at a contact point along the normal.
#[derive(Clone, Copy, Debug)]
pub(super) struct SurfaceSpeed {
    /// The obstacle's own speed, for the impact speed.
    pub raw: f32,
    /// What the response treats it as: another motor's approach does not count.
    pub effective: f32,
    /// The length of the whole surface velocity at the point, `0` when `effective` is not above
    /// `0`: how fast the obstacle may carry a body that touches it.
    pub full: f32,
}

pub(super) struct Mover<'a> {
    physics: &'a PhysicsWorld,
    world: &'a World,
    /// The motor's body; its queries look through every collider below it.
    entity: EntityId,
    parts: Vec<(Pose, SharedShape)>,
    filter: SweepFilter,
    gather: Option<Gather>,
    pub skin: f32,
    plane: Option<[f32; 3]>,
    /// The radius of the sphere around the origin that holds the whole shape.
    bound: f32,
    /// The fastest point of any kinematic obstacle in the gather, in m/s: its linear speed plus its
    /// angular speed times the half diagonal of its box.
    fastest: f32,
    /// What turns a kinematic obstacle's solver velocity into one per gameplay second: the solver
    /// step's length over the gameplay time its pose change took.
    obstacle_time: f32,
}

impl<'a> Mover<'a> {
    pub(super) fn new(
        world: &'a World,
        physics: &'a PhysicsWorld,
        entity: EntityId,
        collider: &Collider,
        motor: &ThrustMotor,
    ) -> Result<Self, &'static str> {
        let shape = match physics.entry(entity) {
            Some(entry) if entry.source.shape == collider.shape => physics
                .rapier
                .colliders
                .get(entry.collider)
                .map(|built| built.shared_shape().clone()),
            _ => None,
        };
        let shape = match shape {
            Some(shape) => shape,
            None => {
                shape_builder(&collider.shape, physics.plane, None)
                    .map_err(|_| "has a Collider shape that does not build")?
                    .shape
            }
        };
        let parts: Vec<(Pose, SharedShape)> = match shape.as_compound() {
            Some(compound) => compound.shapes().to_vec(),
            None => vec![(Pose::IDENTITY, shape.clone())],
        };
        let mut local: Option<rapier3d::prelude::Aabb> = None;
        for (pose, part) in &parts {
            let aabb = part.compute_aabb(pose);
            local = Some(local.map_or(aabb, |sum| sum.merged(&aabb)));
        }
        let local = local.ok_or("has a Collider shape that does not build")?;
        let reach = local.maxs.abs().max(local.mins.abs());
        let filter = physics
            .sweep_filter(&motor_filter(
                physics,
                entity,
                collider.layer.as_deref(),
                Partners::NONE,
            ))
            .map_err(|_| "has a layer the physics layers do not declare")?
            .with_partners(motor_partners(world, entity));
        Ok(Mover {
            physics,
            world,
            entity,
            parts,
            filter,
            gather: None,
            skin: motor.skin_width,
            // A sprung body leaves its plane, so its contacts are resolved in full 3D.
            plane: motor
                .plane
                .filter(|plane| plane.spring.is_none())
                .map(|plane| plane.axes.normal()),
            bound: sqrt(reach.x * reach.x + reach.y * reach.y + reach.z * reach.z),
            fastest: 0.0,
            obstacle_time: 1.0,
        })
    }

    /// Reads kinematic obstacles at `factor` times the solver's velocity: the solver step's
    /// length over the gameplay seconds the pose change took, `0` when no step ran.
    pub(super) fn with_obstacle_time(mut self, factor: f32) -> Self {
        self.obstacle_time = factor;
        self
    }

    /// Half the width of the shape along unit `direction` (world frame) with the body turned by
    /// `rotation`: how far a push along it may reach.
    pub(super) fn half_extent(&self, rotation: [f32; 4], direction: [f32; 3]) -> f32 {
        let body = crate::world::to_pose([0.0; 3], rotation);
        let axis = to_vector(direction);
        let (mut high, mut low) = (f32::NEG_INFINITY, f32::INFINITY);
        for (pose, shape) in &self.parts {
            let Some(support) = shape.as_support_map() else {
                return self.bound;
            };
            let placed = body * *pose;
            let local = placed.rotation.inverse() * axis;
            for (sign, extreme) in [(1.0, &mut high), (-1.0, &mut low)] {
                let point = placed.translation
                    + placed.rotation * support.local_support_point(local * sign);
                let along = point.dot(axis);
                *extreme = if sign > 0.0 {
                    extreme.max(along)
                } else {
                    extreme.min(along)
                };
            }
        }
        ((high - low) / 2.0).min(self.bound)
    }

    /// Walks the BVH once over what a tick starting at `at` can reach within `travel` metres, plus
    /// what a kinematic obstacle can bring toward it (at most [`Mover::approach_cap`]).
    pub(super) fn gather_around(mut self, at: [f32; 3], travel: f32) -> Self {
        let travel = travel.min(MAX_GATHER);
        let reach = self.bound
            + travel
            + 4.0 * self.skin
            + GATHER_SLACK
            + self.approach_cap(travel, self.bound);
        let centre = to_vector(at);
        let bounds = rapier3d::prelude::Aabb::new(centre - reach, centre + reach);
        let gather = self.physics.gather(bounds, &self.filter);
        self.fastest = self.fastest_in(&gather);
        self.gather = Some(gather);
        self
    }

    /// The most a kinematic obstacle's approach may add to a cast of `travel` metres by a body of
    /// half width `extent` along it: one very fast obstacle must not turn every cast into a long one.
    fn approach_cap(&self, travel: f32, extent: f32) -> f32 {
        4.0 * (travel + self.skin + extent)
    }

    /// How far, at most, a kinematic obstacle of the gather comes toward the body in `time` seconds
    /// along unit `direction`, capped by the body's half width there; `0` when the gather holds none.
    pub(super) fn approach_reach(
        &self,
        travel: f32,
        time: f32,
        rotation: [f32; 4],
        direction: [f32; 3],
    ) -> f32 {
        if self.fastest == 0.0 {
            return 0.0;
        }
        let cap = self.approach_cap(travel, self.half_extent(rotation, direction));
        (self.fastest * time).min(cap)
    }

    fn fastest_in(&self, gather: &Gather) -> f32 {
        let mut fastest = 0.0_f32;
        for collider in self.physics.gathered(gather, |_| true) {
            if self.looks_through(entity_from_bits(collider.user_data)) {
                continue;
            }
            let Some(body) = collider
                .parent()
                .and_then(|handle| self.physics.rapier.bodies.get(handle))
            else {
                continue;
            };
            if !body.is_kinematic() {
                continue;
            }
            let aabb = collider.compute_aabb();
            let arm = length(from_vector(aabb.center() - body.center_of_mass()))
                + length(from_vector(aabb.half_extents()));
            let speed =
                length(from_vector(body.linvel())) + length(from_vector(body.angvel())) * arm;
            fastest = fastest.max(speed * self.obstacle_time);
        }
        fastest
    }

    /// How fast the obstacle of `touch` closes on a body moving along unit `direction`, in m/s:
    /// its velocity at the contact point against `direction`, `0` when it is not kinematic or moves
    /// away.
    pub(super) fn closing_speed(&self, touch: &Touch, direction: [f32; 3]) -> f32 {
        let Some(entry) = self.physics.entry(touch.entity) else {
            return 0.0;
        };
        if entry.kind != BodyKind::Kinematic {
            return 0.0;
        }
        let Some(body) = self.physics.rapier.bodies.get(entry.body) else {
            return 0.0;
        };
        let along = dot(self.obstacle_velocity(body, touch.point), direction);
        (-along).max(0.0)
    }

    /// The motion cast of every part along unit `direction`, keeping what opposes it.
    pub(super) fn hits(
        &self,
        at: [f32; 3],
        rotation: [f32; 4],
        direction: [f32; 3],
        length: f32,
    ) -> Vec<Touch> {
        let mut found = Vec::new();
        for (part, (pose, shape)) in self.parts.iter().enumerate() {
            let (translation, turned) = place(at, rotation, pose);
            let hits = self.physics.shape_hits(
                &**shape,
                translation,
                turned,
                direction,
                length,
                &self.filter,
                self.gather.as_ref(),
                true,
            );
            for hit in hits {
                if self.looks_through(hit.entity) {
                    continue;
                }
                let (never, face) = self.entry(&hit, part, at, rotation, direction, length);
                // A cast returns one hit per collider, so on a compound the dropped one can
                // hide a part other than the one the face has the body clear of.
                if never && !self.is_compound(hit.entity) {
                    continue;
                }
                if dot(hit.normal, direction) < BLOCKING {
                    found.push(Touch {
                        entity: hit.entity,
                        gap: hit.distance,
                        point: hit.point,
                        normal: hit.normal,
                        part,
                        face,
                    });
                }
            }
        }
        self.sorted(found)
    }

    /// Every contact of every part within `prediction`.
    fn contacts(&self, at: [f32; 3], rotation: [f32; 4], prediction: f32) -> Vec<Touch> {
        let mut found = Vec::new();
        for (part, (pose, shape)) in self.parts.iter().enumerate() {
            let (translation, turned) = place(at, rotation, pose);
            let contacts = self.physics.capsule_contacts(
                &**shape,
                translation,
                turned,
                prediction,
                &self.filter,
                self.gather.as_ref(),
            );
            for contact in contacts {
                if self.looks_through(contact.entity) {
                    continue;
                }
                found.push(Touch {
                    entity: contact.entity,
                    gap: contact.dist,
                    point: contact.point,
                    normal: contact.normal,
                    part,
                    face: None,
                });
            }
        }
        self.sorted(found)
    }

    /// Sorts `(gap, spawn rank, entity, normal, point)`: equal gaps fall to spawn rank, which
    /// unrelated entity churn leaves alone.
    fn sorted(&self, mut touches: Vec<Touch>) -> Vec<Touch> {
        let rank = |entity: EntityId| self.world.spawn_rank(entity).unwrap_or(u64::MAX);
        touches.sort_unstable_by(|a, b| {
            a.gap
                .total_cmp(&b.gap)
                .then_with(|| rank(a.entity).cmp(&rank(b.entity)))
                .then(a.entity.cmp(&b.entity))
                .then_with(|| cmp_triple(&a.normal, &b.normal))
                .then_with(|| cmp_triple(&a.point, &b.point))
        });
        touches
    }

    /// `touch`'s surface tag at its point.
    pub(super) fn surface(&self, touch: &Touch) -> Option<SurfaceId> {
        self.physics.surface_at(touch.entity, touch.point)
    }

    /// `normal` as a push direction: in a plane its in-plane part, renormalized; `None` when that
    /// part is too short to resolve (the obstacle is above or below the plane).
    pub(super) fn resolve(&self, normal: [f32; 3]) -> Option<Resolved> {
        let Some(n) = self.plane else {
            return Some(Resolved { normal, flat: 1.0 });
        };
        let flat = sub(normal, scale(n, dot(normal, n)));
        let length = length(flat);
        (length >= MIN_FLAT).then(|| Resolved {
            normal: scale(flat, 1.0 / length),
            flat: length,
        })
    }

    /// The normal to answer `touch` with at the pose `at` its cast stopped at, `advance` along
    /// it. A part that lies wholly outside a flat face of the obstacle cannot be stopped by what
    /// is below that face's plane, so an edge or end face met there is a seam, answered by the
    /// face: one shared with `before`, the faces other hits of the cast meet first, in the order
    /// they meet them, and of several the face met first; else the face this hit's part crosses
    /// last, while it has not reached it. Otherwise the normal of a contact query.
    pub(super) fn refine(
        &self,
        at: [f32; 3],
        rotation: [f32; 4],
        touch: &Touch,
        direction: [f32; 3],
        before: &[[f32; 3]],
        advance: f32,
    ) -> [f32; 3] {
        // The place in `before`, and the normal, of the shared face met first.
        let mut shared: Option<(usize, [f32; 3])> = None;
        self.clear_faces(
            touch.entity,
            touch.point,
            touch.part,
            at,
            rotation,
            |n, _| {
                if let Some(order) = before.iter().position(|b| dot(*b, n) > SAME_FACE)
                    && shared.is_none_or(|(first, _)| order < first)
                {
                    shared = Some((order, n));
                }
            },
        );
        let shared = shared.map(|(_, n)| n);
        match (shared, touch.face) {
            (Some(face), _) => face,
            (None, Some((reach, face))) if reach > advance => face,
            _ => self.contact_normal(at, rotation, touch, direction),
        }
    }

    /// `touch`'s normal from a contact query a few skins wide at `at`; `touch`'s own (the cast's)
    /// when the query does not find the surface or its normal does not oppose `direction`.
    fn contact_normal(
        &self,
        at: [f32; 3],
        rotation: [f32; 4],
        touch: &Touch,
        direction: [f32; 3],
    ) -> [f32; 3] {
        self.contacts(at, rotation, 3.0 * self.skin)
            .into_iter()
            .filter(|contact| contact.entity == touch.entity)
            .min_by(|a, b| {
                length(sub(a.point, touch.point)).total_cmp(&length(sub(b.point, touch.point)))
            })
            .and_then(|contact| {
                let resolved = self.resolve(contact.normal)?;
                (dot(resolved.normal, direction) < BLOCKING).then_some(contact.normal)
            })
            .unwrap_or(touch.normal)
    }

    /// The built collider of `entity`.
    fn collider(&self, entity: EntityId) -> Option<&rapier3d::prelude::Collider> {
        let entry = self.physics.entry(entity)?;
        self.physics.rapier.colliders.get(entry.collider)
    }

    fn is_compound(&self, entity: EntityId) -> bool {
        self.collider(entity)
            .is_some_and(|collider| collider.shape().as_compound().is_some())
    }

    /// Calls `each` with every flat face of the obstacle of `entity` whose plane has part `part`
    /// of the body, posed at `at`, wholly on its outer side: its world normal and the clearance to
    /// it. For a compound obstacle the faces are those of the part nearest `point`. A mesh, a
    /// heightfield and a round shape have no faces here.
    fn clear_faces(
        &self,
        entity: EntityId,
        point: [f32; 3],
        part: usize,
        at: [f32; 3],
        rotation: [f32; 4],
        mut each: impl FnMut([f32; 3], f32),
    ) {
        let Some(collider) = self.collider(entity) else {
            return;
        };
        let (local, shape) = &self.parts[part];
        let Some(support) = shape.as_support_map() else {
            return;
        };
        let mut solid = collider.shape();
        let mut pose = *collider.position();
        if let Some(compound) = solid.as_compound() {
            let near = pose.inverse_transform_point(to_vector(point));
            let distance =
                |(local, part): &&(Pose, SharedShape)| part.distance_to_point(local, near, true);
            let Some((local, inner)) = compound
                .shapes()
                .iter()
                .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            else {
                return;
            };
            pose *= *local;
            solid = &**inner;
        }
        let relative = pose.inv_mul(&(crate::world::to_pose(at, rotation) * *local));
        let back = relative.rotation.inverse();
        let mut face = |normal: Vector, offset: f32| {
            let lowest = relative * support.local_support_point(back * -normal);
            let clear = lowest.dot(normal) - offset;
            if clear > CLEAR {
                each(clean_normal(from_vector(pose.rotation * normal)), clear);
            }
        };
        if let Some(cuboid) = solid.as_cuboid() {
            for axis in 0..3 {
                for side in [1.0, -1.0] {
                    let mut normal = Vector::ZERO;
                    normal[axis] = side;
                    face(normal, cuboid.half_extents[axis]);
                }
            }
        } else if let Some(hull) = solid.as_convex_polyhedron() {
            for side in hull.faces() {
                let vertex = hull.vertices_adj_to_face()[side.first_vertex_or_edge as usize];
                face(side.normal, side.normal.dot(hull.points()[vertex as usize]));
            }
        } else if let Some(cylinder) = solid.as_cylinder() {
            for side in [1.0, -1.0] {
                face(Vector::new(0.0, side, 0.0), cylinder.half_height);
            }
        }
    }

    /// What a cast of `length` along unit `direction` does with the face planes of `hit`'s
    /// obstacle that part `part` starts outside of: whether one still separates them at its end,
    /// so the part cannot meet the obstacle; and the face the part crosses last, the one it really
    /// meets.
    fn entry(
        &self,
        hit: &QueryHit,
        part: usize,
        at: [f32; 3],
        rotation: [f32; 4],
        direction: [f32; 3],
        length: f32,
    ) -> (bool, Option<(f32, [f32; 3])>) {
        let mut never = false;
        let mut last: Option<(f32, [f32; 3])> = None;
        self.clear_faces(
            hit.entity,
            hit.point,
            part,
            at,
            rotation,
            |normal, clear| {
                let closing = -dot(normal, direction);
                never |= clear - closing * length > CLEAR;
                if closing > -BLOCKING && self.resolve(normal).is_some() {
                    let reach = clear / closing;
                    if last.is_none_or(|(far, _)| reach > far) {
                        last = Some((reach, normal));
                    }
                }
            },
        );
        (never, last)
    }

    /// Whether `touch` is a rigid prop free to be pushed `need` metres along `direction` (unit).
    pub(super) fn is_free_prop(&self, touch: &Touch, direction: [f32; 3], need: f32) -> bool {
        if !self.physics.is_rigid(touch.entity) {
            return false;
        }
        let limit = need.max(0.0) + self.skin;
        let free = self.physics.prop_free_distance(
            touch.entity,
            direction,
            limit,
            &self.filter,
            self.gather.as_ref(),
            |entity| self.looks_through(entity),
        );
        free >= limit
    }

    /// The contacts a depenetration weighs: a prop free to be pushed away is dropped.
    fn solid_contacts(&self, at: [f32; 3], rotation: [f32; 4]) -> Vec<Touch> {
        let mut contacts = self.contacts(at, rotation, self.skin);
        contacts.retain(|contact| {
            let away = scale(contact.normal, -1.0);
            !self.is_free_prop(contact, away, self.half_extent(rotation, away) / 2.0)
        });
        contacts
    }

    /// Pushes the body out of what it is closer to than half the skin, back to a full skin of
    /// clearance. A push may not carry the body farther along its normal than the shape's half
    /// extent there ([`Mover::half_extent`]); when no clear pose lies within it the result is
    /// `stuck` and keeps `from`.
    pub(super) fn depenetrate(&self, from: [f32; 3], rotation: [f32; 4]) -> Depenetrated {
        let mut current = from;
        let mut best = (f32::INFINITY, from, 0, None);
        let mut pushed: Vec<(Touch, Resolved)> = Vec::new();
        for pass in 0..=PASSES {
            let contacts = self.solid_contacts(current, rotation);
            let resolvable = contacts
                .iter()
                .find_map(|contact| Some((*contact, self.resolve(contact.normal)?)));
            let depth = resolvable.map_or(0.0, |(c, _)| (-c.gap).max(0.0));
            if depth <= best.0 {
                best = (depth, current, pushed.len(), resolvable.map(|(c, _)| c));
            }
            let deepest = resolvable.filter(|(contact, _)| contact.gap < self.skin / 2.0);
            let Some((touch, resolved)) = deepest else {
                break;
            };
            if pass == PASSES {
                break;
            }
            let push = (self.skin - touch.gap) / resolved.flat;
            let next = add(current, scale(resolved.normal, push));
            if dot(sub(next, from), resolved.normal) > self.half_extent(rotation, resolved.normal) {
                break;
            }
            current = next;
            pushed.push((touch, resolved));
        }
        let stuck = best.0 > self.skin;
        if stuck {
            return Depenetrated {
                position: from,
                stuck,
                blocker: best.3,
                pushed: Vec::new(),
            };
        }
        pushed.truncate(best.2);
        Depenetrated {
            position: best.1,
            stuck,
            blocker: best.3,
            pushed,
        }
    }

    /// The deepest contact the body cannot push away at this pose, when it overlaps it by more
    /// than the skin; obstacles outside a body's plane count.
    pub(super) fn overlap(&self, at: [f32; 3], rotation: [f32; 4]) -> Option<Touch> {
        let deepest = *self.solid_contacts(at, rotation).first()?;
        (-deepest.gap > self.skin).then_some(deepest)
    }

    /// `entity` and every live ancestor of it, nearest first; stops at a root, a dead parent or
    /// [`MAX_ANCESTORS`] links.
    fn lineage(&self, entity: EntityId) -> impl Iterator<Item = EntityId> + '_ {
        let mut next = Some(entity);
        let mut links = 0;
        std::iter::from_fn(move || {
            let current = next?;
            next = if links < MAX_ANCESTORS {
                links += 1;
                self.world
                    .get_unrecorded::<Parent>(current)
                    .ok()
                    .flatten()
                    .map(|parent| parent.0)
                    .filter(|parent| self.world.is_alive(*parent))
            } else {
                None
            };
            Some(current)
        })
    }

    /// Whether the motor's queries skip `candidate`: it is dead, or this motor's body is among its
    /// ancestors. Read live, so a child reparented away blocks from the next call.
    fn looks_through(&self, candidate: EntityId) -> bool {
        !self.world.is_alive(candidate)
            || self
                .lineage(candidate)
                .skip(1)
                .any(|ancestor| ancestor == self.entity)
    }

    /// Whether `candidate` or an ancestor of it is a motor: an obstacle that drives itself.
    fn self_driven(&self, candidate: EntityId) -> bool {
        self.lineage(candidate).any(|entity| {
            self.world.has::<ThrustMotor>(entity) || self.world.has::<CharacterMotor>(entity)
        })
    }

    /// The velocity of a kinematic obstacle's surface at `point`, in metres per gameplay second.
    fn obstacle_velocity(&self, body: &rapier3d::prelude::RigidBody, point: [f32; 3]) -> [f32; 3] {
        scale(
            from_vector(body.velocity_at_point(to_vector(point))),
            self.obstacle_time,
        )
    }

    /// How far from the origin, on its worst axis, the obstacle of `touch` is when it is
    /// kinematic, whose speed is read from its own rounded position; `0` otherwise.
    pub(super) fn kinematic_distance(&self, touch: &Touch) -> f32 {
        self.physics
            .entry(touch.entity)
            .filter(|entry| entry.kind == BodyKind::Kinematic)
            .and_then(|entry| self.physics.rapier.bodies.get(entry.body))
            .map_or(0.0, |body| farthest(from_vector(body.translation())))
    }

    /// The speed along `normal` of the surface of `touch`'s obstacle at its point.
    pub(super) fn surface_speed(&self, touch: &Touch, normal: [f32; 3]) -> SurfaceSpeed {
        let still = SurfaceSpeed {
            raw: 0.0,
            effective: 0.0,
            full: 0.0,
        };
        let Some(entry) = self.physics.entry(touch.entity) else {
            return still;
        };
        if entry.kind != BodyKind::Kinematic {
            return still;
        }
        let Some(body) = self.physics.rapier.bodies.get(entry.body) else {
            return still;
        };
        let velocity = self.obstacle_velocity(body, touch.point);
        let raw = dot(velocity, normal);
        let drives_itself = self.self_driven(touch.entity);
        let effective = if drives_itself { raw.min(0.0) } else { raw };
        SurfaceSpeed {
            raw,
            effective,
            full: if effective > 0.0 {
                length(velocity)
            } else {
                0.0
            },
        }
    }
}

/// The world pose of a part placed at `part` on a body at `at` turned by `rotation`.
fn place(at: [f32; 3], rotation: [f32; 4], part: &Pose) -> ([f32; 3], [f32; 4]) {
    let body = crate::world::to_pose(at, rotation);
    let world = body * *part;
    (
        from_vector(world.translation),
        [
            world.rotation.x,
            world.rotation.y,
            world.rotation.z,
            world.rotation.w,
        ],
    )
}

pub(super) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(super) fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The largest absolute component of `p`.
pub(super) fn farthest(p: [f32; 3]) -> f32 {
    p.iter().fold(0.0, |most, c| c.abs().max(most))
}

pub(super) fn length(v: [f32; 3]) -> f32 {
    sqrt(dot(v, v))
}

pub(super) fn scale(v: [f32; 3], s: f32) -> [f32; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

pub(super) fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(super) fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
