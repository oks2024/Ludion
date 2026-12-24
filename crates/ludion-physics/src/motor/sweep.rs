//! The motor's capsule queries against a [`PhysicsWorld`]: the first blocking cast hit and the
//! penetration contacts that the public queries do not expose.

use ludion_core::ids::EntityId;
use ludion_spatial::Shape;
use rapier3d::parry::shape::Shape as ParryShape;
use rapier3d::prelude::{BoundingVolume, SharedShape};

use crate::motor::Gather;
use crate::motor::capsule_box::{self, LocalContact, QuerySegment};
use crate::motor::capsule_grid;
use crate::motor::family::QuerySieve;
use crate::motor::query_stats::timed_count;
use crate::queries::{QueryHit, check_cast, check_ray};
use crate::world::{
    PhysicsWorld, cmp_triple, entity_from_bits, from_vector, shape_builder, to_pose,
};

/// How far along the cast direction a hit's normal must oppose it to count as blocking: a surface
/// the capsule only touches while moving away reports distance 0 and is skipped.
pub(crate) const BLOCKING: f32 = -1e-4;

/// The same test for a prop resting on the ground: its cast reports the floor it touches with a
/// normal a few thousandths off vertical, which must not read as a wall in its way.
const PROP_BLOCKING: f32 = -0.1;

/// One capsule-versus-collider contact.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Contact {
    pub entity: EntityId,
    /// Signed gap: negative is penetration depth.
    pub dist: f32,
    /// World-space normal pointing out of the obstacle.
    pub normal: [f32; 3],
    /// World-space point on the obstacle.
    pub point: [f32; 3],
}

/// The capsule a motor sweeps: its centre, the cylinder half-length and the radius.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Capsule {
    pub half_height: f32,
    pub radius: f32,
}

impl Capsule {
    /// The solver shape of this capsule, built once for a solve's many queries.
    pub(crate) fn built(self, physics: &PhysicsWorld) -> SharedShape {
        let shape = Shape::Capsule {
            half_height: self.half_height,
            radius: self.radius,
        };
        shape_builder(&shape, physics.plane, None)
            .expect("a capsule always builds")
            .shape
    }
}

impl PhysicsWorld {
    /// The first hit along `direction` (unit) within `length` whose normal opposes the motion and
    /// that `skip` does not drop, or `None`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn cast_capsule(
        &self,
        capsule: &dyn ParryShape,
        center: [f32; 3],
        rotation: [f32; 4],
        direction: [f32; 3],
        length: f32,
        filter: &impl QuerySieve,
        gather: Option<&Gather>,
        skip: impl Fn(&QueryHit) -> bool,
    ) -> Option<QueryHit> {
        let unit_dir = check_cast(center, rotation, direction, length).ok()?;
        let hits = self.shape_hits(
            capsule, center, rotation, unit_dir, length, filter, gather, true,
        );
        hits.into_iter().find(|hit| {
            let along = hit.normal[0] * direction[0]
                + hit.normal[1] * direction[1]
                + hit.normal[2] * direction[2];
            along < BLOCKING && !skip(hit)
        })
    }

    /// Every contact of the capsule at `center` within `prediction`, sorted `(dist, entity)`; a
    /// caller that needs a churn-invariant order among equal gaps re-sorts by spawn rank (the
    /// motor's `Solver::contacts` does).
    /// Composite shapes (a level mesh, a heightfield) report their single deepest contact. A
    /// capsule or ball is answered in closed form against a cuboid ([`capsule_box`]) and a
    /// heightfield ([`capsule_grid`]), and by parry against the rest.
    pub(crate) fn capsule_contacts(
        &self,
        shape: &dyn ParryShape,
        center: [f32; 3],
        rotation: [f32; 4],
        prediction: f32,
        filter: &impl QuerySieve,
        gather: Option<&Gather>,
    ) -> Vec<Contact> {
        let at = to_pose(center, rotation);
        let aabb = shape.compute_aabb(&at).loosened(prediction);
        let segment = QuerySegment::of(shape);
        let pipeline = self.rapier.query_pipeline();
        let mut contacts = Vec::new();
        self.visit(gather, aabb, filter, |collider| {
            let entity = entity_from_bits(collider.user_data);
            if filter.drops(self, entity, collider) {
                return;
            }
            let pose = *collider.position();
            let pos12 = pose.inv_mul(&at);
            let solid = collider.shape();
            let local = match (solid.as_cuboid(), solid.as_heightfield(), segment) {
                (Some(cuboid), _, Some(segment)) => {
                    let (p0, p1) = segment.posed(&pos12);
                    capsule_box::contact(cuboid.half_extents, p0, p1, segment.radius, prediction)
                }
                (_, Some(field), Some(segment)) => {
                    let (p0, p1) = segment.posed(&pos12);
                    capsule_grid::contact(field, p0, p1, segment.radius, prediction)
                }
                _ => timed_count(
                    || self.parry_kind(collider, false),
                    || {
                        pipeline
                            .dispatcher
                            .contact(&pos12, collider.shape(), shape, prediction)
                            .ok()
                            .flatten()
                            .map(LocalContact::from)
                    },
                ),
            };
            let Some(local) = local else {
                return;
            };
            let normal = clean_normal(from_vector(pose.rotation * local.normal));
            if !local.dist.is_finite() || !normal.iter().all(|c| c.is_finite()) {
                return;
            }
            contacts.push(Contact {
                entity,
                dist: local.dist,
                normal,
                point: from_vector(pose * local.point),
            });
        });
        contacts.sort_unstable_by(|a, b| {
            a.dist
                .total_cmp(&b.dist)
                .then(a.entity.cmp(&b.entity))
                .then_with(|| cmp_triple(&a.normal, &b.normal))
                .then_with(|| cmp_triple(&a.point, &b.point))
        });
        contacts
    }

    /// How far `prop` can travel along `direction` (unit) before a non-rigid collider stops it,
    /// up to `limit`. A prop whose shape cannot be cast (a compound or a mesh) is taken as free.
    /// `filter` already excludes the motor; `skip` names further entities that never stop it.
    pub(crate) fn prop_free_distance(
        &self,
        prop: EntityId,
        direction: [f32; 3],
        limit: f32,
        filter: &impl QuerySieve,
        gather: Option<&Gather>,
        skip: impl Fn(EntityId) -> bool,
    ) -> f32 {
        let Some((shape, translation, rotation)) = self.shape_and_pose(prop) else {
            return limit;
        };
        let Ok(unit_dir) = check_cast(translation, rotation, direction, limit) else {
            return limit;
        };
        let Ok(hits) = self.shape_cast_resolved(
            &shape,
            translation,
            rotation,
            unit_dir,
            limit,
            filter,
            gather,
            true,
        ) else {
            return limit;
        };
        hits.into_iter()
            .find(|hit| {
                let along = hit.normal[0] * direction[0]
                    + hit.normal[1] * direction[1]
                    + hit.normal[2] * direction[2];
                hit.entity != prop
                    && !skip(hit.entity)
                    && !self.is_rigid(hit.entity)
                    && along < PROP_BLOCKING
            })
            .map_or(limit, |hit| hit.distance)
    }

    /// The first ray hit straight down from `origin` within `length`: the walkable face under a
    /// ledge rim. A hit with no usable normal is skipped.
    pub(crate) fn probe_down(
        &self,
        origin: [f32; 3],
        length: f32,
        filter: &impl QuerySieve,
        gather: Option<&Gather>,
    ) -> Option<QueryHit> {
        let unit_dir = check_ray(origin, [0.0, -1.0, 0.0], length).ok()?;
        let hits = self.ray_hits(origin, unit_dir, length, filter, gather);
        hits.into_iter()
            .find(|hit| hit.normal[1] > 0.0 && hit.normal.iter().all(|c| c.is_finite()))
    }
}

/// `normal` with the solver's rounding noise flushed: a component under `1e-5` is an axis-aligned
/// surface's `1e-7` residue, and keeping it makes a push along it drift off the axis.
pub(crate) fn clean_normal(normal: [f32; 3]) -> [f32; 3] {
    let flushed = normal.map(|c| if c.abs() < 1e-5 { 0.0 } else { c });
    let length = ludion_core::math::sqrt(
        flushed[0] * flushed[0] + flushed[1] * flushed[1] + flushed[2] * flushed[2],
    );
    if length > 0.0 {
        flushed.map(|c| c / length)
    } else {
        normal
    }
}

#[cfg(test)]
mod tests {
    use ludion_core::time::{FrameIndex, TickRate};
    use ludion_ecs::{Schedule, SystemCtx, World};
    use ludion_spatial::{Body, Collider as SpatialCollider, Shape, Velocity};
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use rapier3d::parry::query::{DefaultQueryDispatcher, QueryDispatcher, ShapeCastOptions};
    use rapier3d::parry::shape::Cuboid;
    use rapier3d::prelude::{Pose, Rotation, Vector};

    use super::*;
    use crate::motor::capsule_box::{LocalHit, sat_axes, segment_box_closest};
    use crate::queries::unit;
    use crate::world::to_pose;
    use crate::{NoParent, PhysicsPose, PhysicsSettings, PhysicsSpace, QueryFilter};

    #[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
    struct Placed {
        translation: [f32; 3],
        rotation: [f32; 4],
    }

    impl PhysicsPose for Placed {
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

    /// One static box floor of `half` extents, top face at y = 0; one step builds the BVH.
    fn floor_world(half: [f32; 3]) -> World {
        floor_world_posed(half, Rotation::IDENTITY)
    }

    /// [`floor_world`] with the box turned by `rotation` about the origin, which its top face
    /// still passes through.
    fn floor_world_posed(half: [f32; 3], rotation: Rotation) -> World {
        let mut world = World::new();
        let mut schedule = Schedule::new();
        crate::install::<Placed, NoParent>(&mut schedule, PhysicsSettings::new(PhysicsSpace::Free));
        let floor = world.spawn();
        let placed = Placed {
            translation: from_vector(rotation * Vector::new(0.0, -half[1], 0.0)),
            rotation: rotation.to_array(),
        };
        world.insert(floor, placed).unwrap();
        let collider = SpatialCollider {
            shape: Shape::Box { half_extents: half },
            body: Body::new_static(),
            layer: None,
            sensor: false,
        };
        world.insert(floor, collider).unwrap();
        world.insert(floor, Velocity::default()).unwrap();
        schedule.run(
            &mut world,
            &SystemCtx::new(FrameIndex::new(0), TickRate::DEFAULT),
        );
        world
    }

    const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
    const RADIUS: f32 = 0.28;
    const HEIGHT: f32 = 1.6;
    const SKIN: f32 = 0.01;

    fn capsule(radius: f32) -> Capsule {
        Capsule {
            half_height: HEIGHT / 2.0 - RADIUS,
            radius,
        }
    }

    fn center(feet: [f32; 3]) -> [f32; 3] {
        [feet[0], feet[1] + HEIGHT / 2.0, feet[2]]
    }

    /// The crowd marcher's pose that stood still on a 512 m floor: parry's GJK reported
    /// a 1.4 cm gap with a tilted normal, and a skin-clear cast into the floor's plane hit it.
    #[test]
    fn a_large_floor_answers_like_a_small_one() {
        let world = floor_world([256.0, 0.5, 256.0]);
        let physics = world.resource::<PhysicsWorld>().unwrap();
        let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
        let feet = [73.67173, 0.009999884, 48.815166];

        let inflated = capsule(RADIUS + SKIN).built(physics);
        let contacts =
            physics.capsule_contacts(&*inflated, center(feet), IDENTITY, 0.0, &filter, None);
        assert_eq!(contacts.len(), 1, "{contacts:?}");
        assert_eq!(contacts[0].normal, [0.0, 1.0, 0.0], "{contacts:?}");
        assert!(contacts[0].dist.abs() < 1e-5, "{contacts:?}");

        let shape = capsule(RADIUS).built(physics);
        let direction = unit([0.013, -0.0046, 0.9999]).unwrap();
        let hit = physics.cast_capsule(
            &*shape,
            center(feet),
            IDENTITY,
            direction,
            0.077,
            &filter,
            None,
            |_| false,
        );
        assert!(
            hit.is_none(),
            "a cast sinking 0.35 mm of a 1 cm skin hit {hit:?}"
        );
    }

    /// The contact of the skin-inflated capsule standing at `feet` on a floor of `half` extents,
    /// and the whole floor's own answer from the dispatcher.
    fn contact_pair(half: [f32; 3], feet: [f32; 3]) -> (Contact, Contact) {
        let world = floor_world(half);
        let physics = world.resource::<PhysicsWorld>().unwrap();
        let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
        let inflated = capsule(RADIUS + SKIN).built(physics);
        let at = to_pose(center(feet), IDENTITY);
        let contacts =
            physics.capsule_contacts(&*inflated, center(feet), IDENTITY, 0.0, &filter, None);
        assert_eq!(contacts.len(), 1);
        let collider = physics.rapier.colliders.iter().next().unwrap().1;
        let pose = collider.position();
        let direct = physics
            .rapier
            .query_pipeline()
            .dispatcher
            .contact(&pose.inv_mul(&at), collider.shape(), &*inflated, 0.0)
            .unwrap()
            .unwrap();
        let whole = Contact {
            entity: contacts[0].entity,
            dist: direct.dist,
            normal: clean_normal(from_vector(pose.rotation * direct.normal1)),
            point: from_vector(pose * direct.point1),
        };
        (contacts[0], whole)
    }

    fn assert_near(got: [f32; 3], want: [f32; 3], tolerance: f32) {
        for (a, b) in got.iter().zip(want) {
            assert!((a - b).abs() < tolerance, "{got:?} vs {want:?}");
        }
    }

    const THICK: [f32; 3] = [32.0, 5.0, 32.0];
    const DEEP: [f32; 3] = [3.0, -2.0, 1.0];

    /// Two metres into a 10 m thick box, the real top is the nearest way out.
    #[test]
    fn a_deep_overlap_in_a_thick_box_pushes_up() {
        let (got, whole) = contact_pair(THICK, DEEP);
        assert_near(got.normal, [0.0, 1.0, 0.0], 1e-4);
        assert_near(got.normal, whole.normal, 1e-4);
        assert!((got.dist - whole.dist).abs() < 1e-4, "{got:?} vs {whole:?}");
    }

    #[test]
    fn a_cast_starting_deep_in_a_thick_box_hits_up() {
        let world = floor_world(THICK);
        let physics = world.resource::<PhysicsWorld>().unwrap();
        let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
        let shape = capsule(RADIUS).built(physics);
        let direction = unit([1.0, 0.0, 0.0]).unwrap();
        let hits = physics.shape_hits(
            &*shape,
            center(DEEP),
            IDENTITY,
            direction,
            0.5,
            &filter,
            None,
            true,
        );
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].distance, 0.0, "{hits:?}");
        assert_near(hits[0].normal, [0.0, 1.0, 0.0], 1e-4);
    }

    /// The skin-inflated capsule sunk 1 mm into a large floor turned by `rotation`, its lower
    /// sphere over the box-local offset (`x`, `z`) from the origin: the motor's inflated capsule
    /// overlaps its floor the same way, and an overlap is answered exactly where a bare touch
    /// carries GJK's noise.
    fn resting_contact(rotation: Rotation, x: f32, z: f32) -> (Contact, [f32; 3]) {
        let world = floor_world_posed([256.0, 0.5, 256.0], rotation);
        let physics = world.resource::<PhysicsWorld>().unwrap();
        let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
        let inflated = capsule(RADIUS + SKIN).built(physics);
        let up = rotation * Vector::Y;
        let sphere = rotation * Vector::new(x, 0.0, z) + up * (RADIUS + SKIN - SINK);
        let at = from_vector(sphere + Vector::new(0.0, HEIGHT / 2.0 - RADIUS, 0.0));
        let contacts = physics.capsule_contacts(&*inflated, at, IDENTITY, 0.0, &filter, None);
        assert_eq!(contacts.len(), 1, "{contacts:?}");
        (contacts[0], from_vector(up))
    }

    const SINK: f32 = 1e-3;

    #[test]
    fn a_turned_large_floor_answers_along_its_own_up() {
        let yaw = Rotation::from_rotation_y(30f32.to_radians());
        let slope = yaw * Rotation::from_rotation_x(10f32.to_radians());
        for rotation in [yaw, slope] {
            let (contact, up) = resting_contact(rotation, 60.0, -45.0);
            assert_near(contact.normal, up, 1e-5);
            assert!((contact.dist + SINK).abs() < 2e-5, "{contact:?}");
        }
    }

    /// A capsule overhanging a real edge or corner of a large box gets the closest-point normal,
    /// never one pointing into the box from a side. Parry's own edge and corner normals stray up
    /// to 1.7e-2 from the exact one, even on a 10 m whole box.
    #[test]
    fn a_real_edge_and_corner_keep_their_normals() {
        let half = [40.0, 0.5, 40.0];
        let sphere_y = -0.04 + RADIUS;
        for (feet, corner) in [
            ([40.1, -0.04, 0.0], [40.0, 0.0, 0.0]),
            ([40.1, -0.04, 40.1], [40.0, 0.0, 40.0]),
        ] {
            let (got, whole) = contact_pair(half, feet);
            let towards = [
                feet[0] - corner[0],
                sphere_y - corner[1],
                feet[2] - corner[2],
            ];
            let length = ludion_core::math::sqrt(
                towards[0] * towards[0] + towards[1] * towards[1] + towards[2] * towards[2],
            );
            assert!(got.normal[0] >= 0.0 && got.normal[2] >= 0.0, "{got:?}");
            assert_near(got.normal, towards.map(|c| c / length), 1e-4);
            assert_near(got.normal, whole.normal, 2e-2);
        }
    }

    /// A small box prop, the shape a prop's push cast sweeps.
    fn prop(physics: &PhysicsWorld) -> SharedShape {
        shape_builder(
            &Shape::Box {
                half_extents: [0.3; 3],
            },
            physics.plane,
            None,
        )
        .expect("a box always builds")
        .shape
    }

    #[test]
    fn a_prop_cast_starting_deep_in_a_thick_box_hits_up() {
        let world = floor_world(THICK);
        let physics = world.resource::<PhysicsWorld>().unwrap();
        let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
        let shape = prop(physics);
        let at = [DEEP[0], DEEP[1] + 0.3, DEEP[2]];
        let direction = unit([1.0, 0.0, 0.0]).unwrap();
        let hits = physics.shape_hits(&*shape, at, IDENTITY, direction, 0.5, &filter, None, true);
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].distance, 0.0, "{hits:?}");
        assert_near(hits[0].normal, [0.0, 1.0, 0.0], 1e-4);
    }

    /// A prop sunk 4 cm while overhanging a real edge or corner of a large box is pushed up,
    /// never inward from a side the clip made.
    #[test]
    fn a_prop_over_a_real_edge_and_corner_is_pushed_up() {
        let world = floor_world([40.0, 0.5, 40.0]);
        let physics = world.resource::<PhysicsWorld>().unwrap();
        let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
        let shape = prop(physics);
        let direction = unit([1.0, 0.0, 0.0]).unwrap();
        for at in [[40.1, 0.26, 0.0], [40.1, 0.26, 40.1]] {
            let hits =
                physics.shape_hits(&*shape, at, IDENTITY, direction, 0.5, &filter, None, true);
            assert_eq!(hits.len(), 1, "{hits:?}");
            assert_eq!(hits[0].distance, 0.0, "{hits:?}");
            assert!(
                hits[0].normal[0] >= -1e-4 && hits[0].normal[2] >= -1e-4,
                "{hits:?}"
            );
            assert_near(hits[0].normal, [0.0, 1.0, 0.0], 1e-4);
        }
    }

    /// The prop twin of [`a_large_floor_answers_like_a_small_one`]: a box prop 1 cm over a 512 m
    /// floor, cast forward and 0.35 mm down, meets nothing.
    #[test]
    fn a_prop_on_a_large_floor_answers_like_a_small_one() {
        let world = floor_world([256.0, 0.5, 256.0]);
        let physics = world.resource::<PhysicsWorld>().unwrap();
        let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
        let shape = prop(physics);
        let at = [73.67173, 0.31, 48.815166];
        let direction = unit([0.013, -0.0046, 0.9999]).unwrap();
        let hits = physics.shape_hits(&*shape, at, IDENTITY, direction, 0.077, &filter, None, true);
        assert!(hits.is_empty(), "{hits:?}");
    }

    /// A tiny deterministic generator, so the property cases are fixed.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> f32 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }

        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.next()
        }

        fn rotation(&mut self) -> Rotation {
            loop {
                let q = [(); 4].map(|_| self.range(-1.0, 1.0));
                let length2 = q.iter().map(|c| c * c).sum::<f32>();
                if length2 > 0.01 && length2 <= 1.0 {
                    let q = q.map(|c| c / ludion_core::math::sqrt(length2));
                    return Rotation::from_xyzw(q[0], q[1], q[2], q[3]);
                }
            }
        }
    }

    /// One random capsule (or ball) near a random turned box: its half extents, the query shape,
    /// its segment and its pose in the box's frame. The shape sits by a face, an edge, a corner
    /// or inside, often overlapping.
    struct Case {
        half: Vector,
        shape: SharedShape,
        segment: QuerySegment,
        pos12: Pose,
    }

    fn case(rng: &mut Lcg) -> Case {
        let half = Vector::new(
            rng.range(0.2, 8.0),
            rng.range(0.2, 8.0),
            rng.range(0.2, 8.0),
        );
        let radius = rng.range(0.1, 0.5);
        let shape = if rng.next() < 0.15 {
            SharedShape::ball(radius)
        } else {
            SharedShape::capsule_y(rng.range(0.0, 1.0), radius)
        };
        let segment = QuerySegment::of(&*shape).unwrap();
        let mut anchor = Vector::new(
            rng.range(-1.0, 1.0) * half.x,
            rng.range(-1.0, 1.0) * half.y,
            rng.range(-1.0, 1.0) * half.z,
        );
        let snapped = (rng.next() * 4.0) as usize;
        let first = (rng.next() * 3.0) as usize;
        let reach = radius + (segment.b - segment.a).length() / 2.0 + 0.3;
        let mut offset = Vector::new(
            rng.range(-1.0, 1.0),
            rng.range(-1.0, 1.0),
            rng.range(-1.0, 1.0),
        ) * reach;
        let outward = snapped == 3 || rng.next() < 0.6;
        for k in 0..snapped.min(3) {
            let i = (first + k) % 3;
            anchor[i] = if rng.next() < 0.5 { -half[i] } else { half[i] };
            if outward {
                offset[i] = offset[i].abs() * anchor[i].signum();
            }
        }
        let box_pose = Pose::from_parts(
            Vector::new(
                rng.range(-5.0, 5.0),
                rng.range(-5.0, 5.0),
                rng.range(-5.0, 5.0),
            ),
            rng.rotation(),
        );
        let local = Pose::from_parts(anchor + offset, rng.rotation());
        let pos12 = box_pose.inv_mul(&(box_pose * local));
        Case {
            half,
            shape,
            segment,
            pos12,
        }
    }

    /// Whether the least two distinct separating-axis overlaps of a touching segment lie within
    /// 1e-3: the depth direction is then a tie neither side settles.
    fn sat_tied(half: Vector, p0: Vector, p1: Vector) -> bool {
        let (axes, n) = sat_axes(half, p0, p1);
        let mut distinct: Vec<(f32, Vector)> = Vec::new();
        for axis in &axes[..n] {
            if distinct
                .iter()
                .all(|(_, a)| a.dot(axis.axis).abs() < 1.0 - 1e-6)
            {
                distinct.push((axis.overlap, axis.axis));
            }
        }
        distinct.sort_by(|a, b| a.0.total_cmp(&b.0));
        distinct.len() > 1 && distinct[1].0 - distinct[0].0 < 1e-3
    }

    /// Whether the segment touches the box, so its depth direction comes from the overlap test.
    fn touching(half: Vector, p0: Vector, p1: Vector) -> bool {
        let (_, on_segment, on_box) = segment_box_closest(half, p0, p1);
        (on_segment - on_box).length_squared() <= 1e-12
    }

    /// Which feature a contact point lies on: 1 face, 2 edge, 3 corner.
    fn feature(half: Vector, point: Vector) -> usize {
        (0..3).filter(|&i| point[i].abs() >= half[i] - 1e-5).count()
    }

    /// The segment-to-box gap and its normal by brute force: the least exact point-to-box
    /// distance over 100,001 points of the segment. An independent judge when parry and the
    /// closed form disagree.
    fn reference(half: Vector, p0: Vector, p1: Vector) -> (f32, Vector) {
        let mut best = (f32::INFINITY, Vector::ZERO);
        for k in 0..=100_000 {
            let p = p0.lerp(p1, k as f32 / 100_000.0);
            let gap = p - p.clamp(-half, half);
            let length = gap.length();
            if length < best.0 {
                best = (length, gap / length);
            }
        }
        best
    }

    fn normals_agree(a: Vector, b: Vector) -> bool {
        (a - b).abs().max_element() < 2e-2
    }

    #[test]
    fn exact_contacts_agree_with_parry() {
        let mut rng = Lcg(2026);
        let (mut kinds, mut skipped, mut misses) = ([0usize; 5], 0, 0);
        let (mut failures, mut parry_off) = (Vec::new(), 0usize);
        const CASES: usize = 4000;
        for index in 0..CASES {
            let c = case(&mut rng);
            let prediction = rng.range(0.0, 0.1);
            let (p0, p1) = c.segment.posed(&c.pos12);
            let ours = capsule_box::contact(c.half, p0, p1, c.segment.radius, prediction);
            let parry = DefaultQueryDispatcher
                .contact(&c.pos12, &Cuboid::new(c.half), &*c.shape, prediction)
                .unwrap()
                .map(LocalContact::from);
            match (ours, parry) {
                (None, None) => misses += 1,
                (Some(one), None) | (None, Some(one)) => {
                    if (one.dist - prediction).abs() >= 1e-3 {
                        failures.push(format!("{index}: only one found {one:?}"));
                    }
                }
                (Some(a), Some(b)) => {
                    let inside = touching(c.half, p0, p1);
                    if inside && sat_tied(c.half, p0, p1) {
                        skipped += 1;
                        continue;
                    }
                    kinds[if inside { 0 } else { feature(c.half, a.point) }] += 1;
                    if (a.dist - b.dist).abs() >= 1e-3 || !normals_agree(a.normal, b.normal) {
                        let (gap, normal) = reference(c.half, p0, p1);
                        let truth = gap - c.segment.radius;
                        let exact = (a.dist - truth).abs() < 1e-4
                            && (a.normal - normal).abs().max_element() < 1e-3;
                        if !inside && exact {
                            parry_off += 1;
                        } else {
                            failures.push(format!("{index}: ours {a:?} parry {b:?} truth {truth}"));
                        }
                    }
                }
            }
        }
        println!(
            "kinds {kinds:?}, {misses} misses, {skipped} skipped, parry off the reference in {}",
            parry_off
        );
        assert!(
            failures.is_empty(),
            "{} disagree: {:#?}",
            failures.len(),
            &failures[..failures.len().min(8)]
        );
        assert!(skipped * 20 < CASES, "skipped {skipped}");
        assert!(parry_off * 20 < CASES, "parry off in {}", parry_off);
        assert!(
            kinds.iter().skip(1).take(3).all(|&k| k >= 50) && kinds[0] >= 50,
            "{kinds:?}, {misses} misses, {skipped} skipped"
        );
    }

    #[test]
    fn exact_casts_agree_with_parry() {
        let mut rng = Lcg(4049);
        let (mut kinds, mut skipped, mut misses) = ([0usize; 5], 0, 0);
        let (mut failures, mut parry_off) = (Vec::new(), 0usize);
        const CASES: usize = 4000;
        for index in 0..CASES {
            let c = case(&mut rng);
            let toward = -c.pos12.translation.normalize_or_zero();
            let wander = Vector::new(
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
            );
            let dir = if rng.next() < 0.7 {
                toward + wander * 0.5
            } else {
                wander
            }
            .try_normalize()
            .unwrap_or(Vector::X);
            let max_toi = rng.range(0.0, 3.0);
            let (p0, p1) = c.segment.posed(&c.pos12);
            let ours = capsule_box::cast(c.half, p0, p1, c.segment.radius, dir, max_toi);
            let parry = DefaultQueryDispatcher
                .cast_shapes(
                    &c.pos12,
                    dir,
                    &Cuboid::new(c.half),
                    &*c.shape,
                    ShapeCastOptions::with_max_time_of_impact(max_toi),
                )
                .unwrap()
                .map(LocalHit::from);
            let touching_at_start = touching(c.half, p0, p1);
            // Whether the closed form's hit is the brute-force reference's: the gap is the radius
            // there (or under it at a start already in contact) and not yet just before.
            let exact = |hit: &LocalHit| {
                let at = |t: f32| reference(c.half, p0 + dir * t, p1 + dir * t);
                let (gap, normal) = at(hit.toi);
                let reached = if hit.toi > 0.0 {
                    (gap - c.segment.radius).abs() < 1e-4
                        && at((hit.toi - 1e-4).max(0.0)).0 > c.segment.radius
                } else {
                    gap <= c.segment.radius
                };
                !touching_at_start && reached && (hit.normal - normal).abs().max_element() < 1e-3
            };
            match (ours, parry) {
                (None, None) => misses += 1,
                (Some(a), None) => {
                    if exact(&a) {
                        parry_off += 1;
                    } else if (a.toi - max_toi).abs() >= 1e-3 {
                        failures.push(format!(
                            "{index}: only ours {a:?} dir {dir:?} max {max_toi}"
                        ));
                    }
                }
                (None, Some(b)) => {
                    // A miss is confirmed when the reference gap stays over the radius along the
                    // whole path.
                    let clear = (0..=1000).all(|k| {
                        let t = max_toi * k as f32 / 1000.0;
                        reference(c.half, p0 + dir * t, p1 + dir * t).0 > c.segment.radius
                    });
                    if clear {
                        parry_off += 1;
                    } else if (b.toi - max_toi).abs() >= 1e-3 {
                        failures.push(format!(
                            "{index}: only parry {b:?} dir {dir:?} max {max_toi}"
                        ));
                    }
                }
                (Some(a), Some(b)) => {
                    if touching_at_start && sat_tied(c.half, p0, p1) {
                        skipped += 1;
                        continue;
                    }
                    kinds[if a.toi == 0.0 {
                        0
                    } else {
                        feature(c.half, a.witness)
                    }] += 1;
                    if (a.toi - b.toi).abs() >= 1e-3 || !normals_agree(a.normal, b.normal) {
                        if exact(&a) {
                            parry_off += 1;
                        } else {
                            failures.push(format!("{index}: ours {a:?} parry {b:?} dir {dir:?}"));
                        }
                    }
                }
            }
        }
        println!(
            "kinds {kinds:?}, {misses} misses, {skipped} skipped, parry off the reference in {}",
            parry_off
        );
        assert!(
            failures.is_empty(),
            "{} disagree: {:#?}",
            failures.len(),
            &failures[..failures.len().min(8)]
        );
        assert!(skipped * 20 < CASES, "skipped {skipped}");
        assert!(parry_off * 20 < CASES, "parry off in {}", parry_off);
        assert!(
            kinds.iter().take(4).all(|&k| k >= 50),
            "{kinds:?}, {misses} misses, {skipped} skipped"
        );
    }

    /// The segment-to-box gap and its normal by brute force: the gap is convex in the segment
    /// parameter, so the least of 1,001 samples is refined by 1,001 more over the two cells beside
    /// it, which hold the true minimum. The large-box referee; parry plays no part.
    fn referee(half: Vector, p0: Vector, p1: Vector) -> (f32, Vector) {
        let least = |lo: f32, hi: f32| {
            let mut best = (f32::INFINITY, Vector::ZERO, 0.0f32);
            for k in 0..=1000 {
                let t = lo + (hi - lo) * (k as f32 / 1000.0);
                let p = p0.lerp(p1, t);
                let gap = p - p.clamp(-half, half);
                let length = gap.length();
                if length < best.0 {
                    best = (length, gap, t);
                }
            }
            best
        };
        let (.., t) = least(0.0, 1.0);
        let (length, gap, _) = least((t - 1e-3).max(0.0), (t + 1e-3).min(1.0));
        let normal = if length > 0.0 {
            gap / length
        } else {
            Vector::ZERO
        };
        (length, normal)
    }

    /// Whether the segment moved by `shift` is clear of the box.
    fn clear(half: Vector, p0: Vector, p1: Vector, shift: Vector) -> bool {
        referee(half, p0 + shift, p1 + shift).0 > 0.0
    }

    /// The referee's tolerance where a query's coordinates reach `half`, `p0` and `p1`: about eight
    /// f32 ulps of the largest, since nothing finer is resolvable there.
    fn tolerance(half: Vector, p0: Vector, p1: Vector) -> f32 {
        let largest = half
            .max_element()
            .max(p0.abs().max_element())
            .max(p1.abs().max_element());
        1e-6 * largest.max(16.0)
    }

    /// How far an answer's witness pair is from a real one: its `point` on the box, and the point
    /// `length` along its `normal` from there on the segment. A pair as long as the referee's gap is
    /// a closest pair, whose normal is as right as f32 allows even where the gap is nearly flat
    /// along the segment and the referee's own normal is ill-conditioned.
    fn pair_error(
        half: Vector,
        p0: Vector,
        p1: Vector,
        point: Vector,
        normal: Vector,
        length: f32,
    ) -> f32 {
        let on_segment = point + normal * length;
        let d = p1 - p0;
        let t = if d.length_squared() > 0.0 {
            ((on_segment - p0).dot(d) / d.length_squared()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let off_segment = (p0 + d * t - on_segment).abs().max_element();
        let off_box = (point - point.clamp(-half, half)).abs().max_element();
        off_segment.max(off_box)
    }

    /// The normal error a gap of `gap` allows at tolerance `tol`: a tie within `tol` between two
    /// closest points turns the normal by up to sqrt(2 tol / gap).
    fn normal_tolerance(tol: f32, gap: f32) -> f32 {
        1e-3 + 2.0 * tol / gap + ludion_core::math::sqrt(2.0 * tol / gap)
    }

    /// The 26 axis and diagonal directions and 64 fixed random ones a shorter way out is sought in.
    fn shift_directions() -> Vec<Vector> {
        let mut directions = Vec::new();
        for x in -1..=1 {
            for y in -1..=1 {
                for z in -1..=1 {
                    if (x, y, z) != (0, 0, 0) {
                        directions.push(Vector::new(x as f32, y as f32, z as f32).normalize());
                    }
                }
            }
        }
        let mut rng = Lcg(90);
        while directions.len() < 26 + 64 {
            let v = Vector::new(
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
            );
            if let Some(u) = v.try_normalize() {
                directions.push(u);
            }
        }
        directions
    }

    /// One random capsule (or ball) by a face, an edge or a corner (`kind` 0, 1, 2) of a floor,
    /// wall or slab hundreds of metres long, posed far from the origin: its half extents, its
    /// segment and pose in the box's frame, and the feature's outward direction there.
    struct LargeCase {
        half: Vector,
        segment: QuerySegment,
        pos12: Pose,
        kind: usize,
        out: Vector,
    }

    fn far(rng: &mut Lcg) -> f32 {
        let sign = if rng.next() < 0.5 { -1.0 } else { 1.0 };
        sign * rng.range(200.0, 800.0)
    }

    fn large_case(rng: &mut Lcg, index: usize) -> LargeCase {
        let large_axes = if rng.next() < 0.5 { 1 } else { 2 };
        let first = (rng.next() * 3.0) as usize;
        let mut half = Vector::ZERO;
        for k in 0..3 {
            half[(first + k) % 3] = if k < large_axes {
                rng.range(256.0, 512.0)
            } else {
                rng.range(0.5, 5.0)
            };
        }
        let radius = rng.range(0.1, 0.5);
        let half_height = if rng.next() < 0.15 {
            0.0
        } else {
            rng.range(0.0, 1.0)
        };
        let segment = QuerySegment {
            a: Vector::new(0.0, -half_height, 0.0),
            b: Vector::new(0.0, half_height, 0.0),
            radius,
        };
        let kind = index % 3;
        let first_snapped = (rng.next() * 3.0) as usize;
        let (mut anchor, mut out) = (Vector::ZERO, Vector::ZERO);
        for i in 0..3 {
            let sign = if rng.next() < 0.5 { -1.0 } else { 1.0 };
            if (i + 3 - first_snapped) % 3 <= kind {
                anchor[i] = sign * half[i];
                out[i] = sign;
            } else {
                anchor[i] = sign * rng.range(0.5, 1.0) * half[i];
            }
        }
        let tilt = Vector::new(
            rng.range(-1.0, 1.0),
            rng.range(-1.0, 1.0),
            rng.range(-1.0, 1.0),
        ) * 0.15;
        let out = (out.normalize() + tilt).normalize();
        let yaw = Rotation::from_rotation_y(rng.range(-3.1, 3.1));
        let rotation = match index % 4 {
            0 => Rotation::IDENTITY,
            1 => yaw,
            2 => yaw * Rotation::from_rotation_x(10f32.to_radians()),
            _ => rng.rotation(),
        };
        let box_pose = Pose::from_parts(Vector::new(far(rng), far(rng), far(rng)), rotation);
        let capsule_rotation = if rng.next() < 0.7 {
            Rotation::IDENTITY
        } else {
            rng.rotation()
        };
        let axis = rotation.inverse() * capsule_rotation * Vector::new(0.0, half_height, 0.0);
        let gap = rng.range(-0.3, 0.5);
        let centre = anchor + out * (gap + radius + axis.dot(out).abs());
        let capsule_pose = Pose::from_parts(box_pose * centre, capsule_rotation);
        LargeCase {
            half,
            segment,
            pos12: box_pose.inv_mul(&capsule_pose),
            kind,
            out,
        }
    }

    /// The closed-form contact on large boxes far from the origin, judged by the referee alone: a
    /// separated segment's gap and normal match it, and a segment inside the box is answered with
    /// a minimum translation out of it.
    #[test]
    fn large_box_contacts_match_the_referee() {
        let mut rng = Lcg(512);
        let directions = shift_directions();
        // [face, edge, corner] x [capsule separated, capsule overlapping, segment inside]
        let mut kinds = [[0usize; 3]; 3];
        let mut failures = Vec::new();
        let (mut worst_dist, mut worst_normal, mut worst_pair, mut worst_depth) =
            (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        const CASES: usize = 8000;
        for index in 0..CASES {
            let c = large_case(&mut rng, index);
            let (p0, p1) = c.segment.posed(&c.pos12);
            let radius = c.segment.radius;
            let tol = tolerance(c.half, p0, p1);
            let Some(got) = capsule_box::contact(c.half, p0, p1, radius, f32::INFINITY) else {
                failures.push(format!("{index}: no contact"));
                continue;
            };
            if !touching(c.half, p0, p1) {
                kinds[c.kind][usize::from(got.dist <= 0.0)] += 1;
                let (gap, normal) = referee(c.half, p0, p1);
                let dist_error = (got.dist - (gap - radius)).abs();
                let normal_error = (got.normal - normal).abs().max_element();
                let pair = pair_error(c.half, p0, p1, got.point, got.normal, got.dist + radius);
                worst_dist = worst_dist.max(dist_error);
                worst_pair = worst_pair.max(pair);
                if gap > 100.0 * tol {
                    worst_normal = worst_normal.max(normal_error);
                }
                if dist_error > tol || pair > 2.0 * tol || normal_error > normal_tolerance(tol, gap)
                {
                    failures.push(format!(
                        "{index}: {got:?} vs gap {gap} normal {normal:?}, tol {tol}"
                    ));
                }
                continue;
            }
            kinds[c.kind][2] += 1;
            let depth = -got.dist - radius;
            if !clear(c.half, p0, p1, got.normal * (depth + tol)) {
                failures.push(format!("{index}: {got:?} still inside past its depth"));
                continue;
            }
            let short = depth - 10.0 * tol;
            if short > 0.0
                && let Some(u) = std::iter::once(&got.normal)
                    .chain(&directions)
                    .find(|u| clear(c.half, p0, p1, **u * short))
            {
                failures.push(format!("{index}: {got:?} but {u:?} is out by {short}"));
            }
            let (mut inside, mut out) = (0.0f32, depth + tol);
            for _ in 0..20 {
                let mid = 0.5 * (inside + out);
                if clear(c.half, p0, p1, got.normal * mid) {
                    out = mid;
                } else {
                    inside = mid;
                }
            }
            worst_depth = worst_depth.max((out - depth).abs());
        }
        println!(
            "kinds {kinds:?}; worst dist error {worst_dist}, normal error {worst_normal} \
             (gap over 100 tolerances), witness pair error {worst_pair}, depth error {worst_depth}"
        );
        assert!(
            failures.is_empty(),
            "{} disagree: {:#?}",
            failures.len(),
            &failures[..failures.len().min(8)]
        );
        // A uniform gap puts about 6% of the segments inside the box, fewest by a corner.
        assert!(
            kinds.iter().all(|k| k[0] >= 50 && k[1] >= 50 && k[2] >= 30),
            "{kinds:?}"
        );
    }

    /// The closed-form cast on large boxes far from the origin, judged by the referee alone: a hit
    /// is the first time the gap reaches the radius, a miss never gets there, and a start already
    /// in contact hits at 0.
    #[test]
    fn large_box_casts_match_the_referee() {
        let mut rng = Lcg(1024);
        // [face, edge, corner] x [hit after moving, hit at the start, miss]
        let mut kinds = [[0usize; 3]; 3];
        let mut failures = Vec::new();
        let (mut worst_gap, mut worst_normal, mut worst_pair) = (0.0f32, 0.0f32, 0.0f32);
        const CASES: usize = 3000;
        for index in 0..CASES {
            let c = large_case(&mut rng, index);
            let wander = Vector::new(
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
                rng.range(-1.0, 1.0),
            );
            let dir = if rng.next() < 0.7 {
                wander * 0.5 - c.out
            } else {
                wander
            }
            .try_normalize()
            .unwrap_or(Vector::X);
            let max_toi = rng.range(0.0, 3.0);
            let (p0, p1) = c.segment.posed(&c.pos12);
            let radius = c.segment.radius;
            let tol = tolerance(c.half, p0, p1);
            let gap_at = |t: f32| referee(c.half, p0 + dir * t, p1 + dir * t);
            // Whether the gap stays over the radius at 16 evenly spaced instants before `t`.
            let clear_before =
                |t: f32| (0..16).all(|k| gap_at(t * k as f32 / 16.0).0 > radius - tol);
            match capsule_box::cast(c.half, p0, p1, radius, dir, max_toi) {
                None => {
                    kinds[c.kind][2] += 1;
                    if !clear_before(max_toi) || gap_at(max_toi).0 <= radius - tol {
                        failures.push(format!("{index}: missed, dir {dir:?} max {max_toi}"));
                    }
                }
                Some(hit) if hit.toi == 0.0 => {
                    kinds[c.kind][1] += 1;
                    let start = gap_at(0.0).0;
                    if start > radius + tol {
                        failures.push(format!("{index}: {hit:?} with a start gap {start}"));
                    }
                }
                Some(hit) => {
                    kinds[c.kind][0] += 1;
                    let (gap, normal) = gap_at(hit.toi);
                    let gap_error = (gap - radius).abs();
                    let normal_error = (hit.normal - normal).abs().max_element();
                    let shift = dir * hit.toi;
                    let pair =
                        pair_error(c.half, p0 + shift, p1 + shift, hit.witness, hit.normal, gap);
                    worst_gap = worst_gap.max(gap_error);
                    worst_normal = worst_normal.max(normal_error);
                    worst_pair = worst_pair.max(pair);
                    if hit.toi > max_toi
                        || gap_error > tol
                        || pair > 2.0 * tol
                        || normal_error > normal_tolerance(tol, gap)
                        || !clear_before(hit.toi)
                    {
                        failures.push(format!(
                            "{index}: {hit:?} gap {gap} normal {normal:?}, dir {dir:?} max {max_toi}"
                        ));
                    }
                }
            }
        }
        println!(
            "kinds {kinds:?}; worst gap error {worst_gap}, normal error {worst_normal}, \
             witness pair error {worst_pair}"
        );
        assert!(
            failures.is_empty(),
            "{} disagree: {:#?}",
            failures.len(),
            &failures[..failures.len().min(8)]
        );
        assert!(kinds.iter().all(|k| k[0] >= 50 && k[1] >= 50), "{kinds:?}");
    }
}
