//! The motor's capsule queries against a [`PhysicsWorld`]: the first blocking cast hit and the
//! penetration contacts that the public queries do not expose.

use ludion_core::ids::EntityId;
use ludion_spatial::Shape;
use rapier3d::parry::shape::{Cuboid, Shape as ParryShape};
use rapier3d::prelude::{Aabb, BoundingVolume, Collider, Pose, SharedShape, Vector};

use crate::motor::Gather;
use crate::queries::{QueryHit, check_cast, check_ray};
use crate::sweep::SweepFilter;
use crate::world::{PhysicsWorld, entity_from_bits, from_vector, shape_builder, to_pose};

/// How far along the cast direction a hit's normal must oppose it to count as blocking: a surface
/// the capsule only touches while moving away reports distance 0 and is skipped.
const BLOCKING: f32 = -1e-4;

/// The same test for a prop resting on the ground: its cast reports the floor it touches with a
/// normal a few thousandths off vertical, which must not read as a wall in its way.
const PROP_BLOCKING: f32 = -0.1;

/// The largest half-extent above which a motor queries only the part of a cuboid near it: parry
/// answers capsule-versus-cuboid with GJK, whose error grows with the box (32 m tiles measure clean).
const CLIP_ABOVE: f32 = 16.0;

/// How far past the query's bounds a clipped cuboid reaches, so its faces near the capsule are real.
const CLIP_MARGIN: f32 = 1.0;

/// The shape and pose a motor query uses for one collider.
pub(crate) enum Target<'a> {
    Whole(&'a dyn ParryShape, Pose),
    Clipped(Cuboid, Pose, ClipFaces),
    /// The collider lies outside the query's bounds: no contact is possible.
    Clear,
}

/// Per axis, whether the clipped cuboid's low and high faces are clip faces rather than the
/// collider's own.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClipFaces([[bool; 2]; 3]);

impl Target<'_> {
    pub(crate) fn shape(&self) -> &dyn ParryShape {
        match self {
            Target::Whole(shape, _) => *shape,
            Target::Clipped(cuboid, ..) => cuboid,
            Target::Clear => unreachable!("a clear target is skipped before its shape is read"),
        }
    }

    pub(crate) fn pose(&self) -> Pose {
        match self {
            Target::Whole(_, pose) | Target::Clipped(_, pose, _) => *pose,
            Target::Clear => unreachable!("a clear target is skipped before its pose is read"),
        }
    }

    /// Whether `local` (a witness in the target's own frame) lies on a clip face: a deep overlap
    /// can be nearer a clip face than a real one, and that answer is not the collider's.
    pub(crate) fn on_clip_face(&self, local: Vector) -> bool {
        let Target::Clipped(cuboid, _, ClipFaces(faces)) = self else {
            return false;
        };
        let half = cuboid.half_extents;
        (0..3).any(|i| {
            let near = half[i] - CLIP_MARGIN / 2.0;
            (faces[i][0] && local[i] <= -near) || (faces[i][1] && local[i] >= near)
        })
    }
}

/// What a motor query should test against `collider`, given the query's world bounds `region`: a
/// cuboid larger than [`CLIP_ABOVE`] is clipped to `region` (plus [`CLIP_MARGIN`]), which is
/// geometrically identical there and numerically a small box; any other collider is whole.
pub(crate) fn target<'a>(collider: &'a Collider, region: &Aabb) -> Target<'a> {
    let pose = *collider.position();
    let Some(cuboid) = collider.shape().as_cuboid() else {
        return Target::Whole(collider.shape(), pose);
    };
    let he = cuboid.half_extents;
    if he.max_element() <= CLIP_ABOVE {
        return Target::Whole(collider.shape(), pose);
    }
    let local = region.transform_by(&pose.inverse()).loosened(CLIP_MARGIN);
    let lo = local.mins.max(-he);
    let hi = local.maxs.min(he);
    if lo.cmpgt(hi).any() {
        return Target::Clear;
    }
    let centre = pose.translation + pose.rotation * ((lo + hi) * 0.5);
    let faces = ClipFaces([0, 1, 2].map(|i| [lo[i] > -he[i], hi[i] < he[i]]));
    Target::Clipped(
        Cuboid::new((hi - lo) * 0.5),
        Pose::from_parts(centre, pose.rotation),
        faces,
    )
}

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
        filter: &SweepFilter,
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
    /// Composite shapes (a level mesh) report their single deepest contact.
    pub(crate) fn capsule_contacts(
        &self,
        shape: &dyn ParryShape,
        center: [f32; 3],
        rotation: [f32; 4],
        prediction: f32,
        filter: &SweepFilter,
        gather: Option<&Gather>,
    ) -> Vec<Contact> {
        let at = to_pose(center, rotation);
        let aabb = shape.compute_aabb(&at).loosened(prediction);
        let pipeline = self.rapier.query_pipeline();
        let mut contacts = Vec::new();
        self.visit(gather, aabb, |collider| {
            let entity = entity_from_bits(collider.user_data);
            if filter.drops(self, entity, collider) {
                return;
            }
            let query = |target: &Target| {
                let pose = target.pose();
                let contact = pipeline
                    .dispatcher
                    .contact(&pose.inv_mul(&at), target.shape(), shape, prediction)
                    .ok()
                    .flatten()?;
                Some((pose, contact))
            };
            let clipped = target(collider, &aabb);
            if let Target::Clear = clipped {
                return;
            }
            let Some((pose, contact)) = query(&clipped).and_then(|(pose, contact)| {
                if clipped.on_clip_face(contact.point1) {
                    query(&Target::Whole(collider.shape(), *collider.position()))
                } else {
                    Some((pose, contact))
                }
            }) else {
                return;
            };
            let normal = clean_normal(from_vector(pose.rotation * contact.normal1));
            if !contact.dist.is_finite() || !normal.iter().all(|c| c.is_finite()) {
                return;
            }
            contacts.push(Contact {
                entity,
                dist: contact.dist,
                normal,
                point: from_vector(pose * contact.point1),
            });
        });
        contacts.sort_unstable_by(|a, b| a.dist.total_cmp(&b.dist).then(a.entity.cmp(&b.entity)));
        contacts
    }

    /// How far `prop` can travel along `direction` (unit) before a non-rigid collider stops it,
    /// up to `limit`. A prop whose shape cannot be cast (a compound or a mesh) is taken as free.
    /// `filter` already excludes the motor.
    pub(crate) fn prop_free_distance(
        &self,
        prop: EntityId,
        direction: [f32; 3],
        limit: f32,
        filter: &SweepFilter,
        gather: Option<&Gather>,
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
                hit.entity != prop && !self.is_rigid(hit.entity) && along < PROP_BLOCKING
            })
            .map_or(limit, |hit| hit.distance)
    }

    /// The first ray hit straight down from `origin` within `length`: the walkable face under a
    /// ledge rim. A hit with no usable normal is skipped.
    pub(crate) fn probe_down(
        &self,
        origin: [f32; 3],
        length: f32,
        filter: &SweepFilter,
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

    use rapier3d::prelude::Rotation;

    use super::*;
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

    /// The crowd marcher's pose that stood still on a 512 m floor: unclipped, parry's GJK reported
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

    /// A box at or under the clip threshold is queried whole: the same bits as the dispatcher.
    #[test]
    fn a_small_box_is_queried_whole() {
        let world = floor_world([2.0, 0.5, 2.0]);
        let physics = world.resource::<PhysicsWorld>().unwrap();
        let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
        let feet = [0.7, 0.004, -1.3];
        let inflated = capsule(RADIUS + SKIN).built(physics);
        let at = to_pose(center(feet), IDENTITY);

        let contacts =
            physics.capsule_contacts(&*inflated, center(feet), IDENTITY, 0.0, &filter, None);
        assert_eq!(contacts.len(), 1);
        let collider = physics.rapier.colliders.iter().next().unwrap().1;
        assert!(matches!(
            target(collider, &inflated.compute_aabb(&at)),
            Target::Whole(..)
        ));
        let pose = collider.position();
        let direct = physics
            .rapier
            .query_pipeline()
            .dispatcher
            .contact(&pose.inv_mul(&at), collider.shape(), &*inflated, 0.0)
            .unwrap()
            .unwrap();
        assert_eq!(contacts[0].dist.to_bits(), direct.dist.to_bits());
        let point = from_vector(pose * direct.point1);
        assert_eq!(contacts[0].point.map(f32::to_bits), point.map(f32::to_bits));

        let shape = capsule(RADIUS).built(physics);
        let direction = unit([0.2, -1.0, 0.1]).unwrap();
        let cast = |clip| {
            physics.shape_hits(
                &*shape,
                center(feet),
                IDENTITY,
                direction,
                0.5,
                &filter,
                None,
                clip,
            )
        };
        let (clipped, whole) = (cast(true), cast(false));
        assert_eq!(clipped.len(), 1);
        assert_eq!(clipped.len(), whole.len());
        for (a, b) in clipped.iter().zip(&whole) {
            assert_eq!(a.distance.to_bits(), b.distance.to_bits());
            assert_eq!(a.point.map(f32::to_bits), b.point.map(f32::to_bits));
            assert_eq!(a.normal.map(f32::to_bits), b.normal.map(f32::to_bits));
        }
    }

    /// The contacts of the skin-inflated capsule standing at `feet` on a floor of `half` extents,
    /// and the whole floor's own answer from the dispatcher; also what `target` makes of the floor.
    fn contact_pair(half: [f32; 3], feet: [f32; 3]) -> (Contact, Contact, bool) {
        let world = floor_world(half);
        let physics = world.resource::<PhysicsWorld>().unwrap();
        let filter = physics.sweep_filter(&QueryFilter::new()).unwrap();
        let inflated = capsule(RADIUS + SKIN).built(physics);
        let at = to_pose(center(feet), IDENTITY);
        let contacts =
            physics.capsule_contacts(&*inflated, center(feet), IDENTITY, 0.0, &filter, None);
        assert_eq!(contacts.len(), 1);
        let collider = physics.rapier.colliders.iter().next().unwrap().1;
        let clipped = matches!(
            target(collider, &inflated.compute_aabb(&at)),
            Target::Clipped(..)
        );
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
        (contacts[0], whole, clipped)
    }

    #[test]
    fn a_box_just_under_the_threshold_is_whole() {
        let (got, whole, clipped) = contact_pair([15.9, 0.5, 15.9], [0.3, 0.004, -0.2]);
        assert!(!clipped);
        assert_eq!(got.dist.to_bits(), whole.dist.to_bits());
        assert_eq!(got.normal.map(f32::to_bits), whole.normal.map(f32::to_bits));
        assert_eq!(got.point.map(f32::to_bits), whole.point.map(f32::to_bits));
    }

    #[test]
    fn a_box_just_over_the_threshold_is_clipped_to_the_same_answer() {
        let (got, whole, clipped) = contact_pair([16.1, 0.5, 16.1], [0.3, 0.004, -0.2]);
        assert!(clipped);
        assert!((got.dist - whole.dist).abs() < 1e-5, "{got:?} vs {whole:?}");
        for (a, b) in got.normal.iter().zip(whole.normal) {
            assert!((a - b).abs() < 1e-5, "{got:?} vs {whole:?}");
        }
    }

    fn assert_near(got: [f32; 3], want: [f32; 3], tolerance: f32) {
        for (a, b) in got.iter().zip(want) {
            assert!((a - b).abs() < tolerance, "{got:?} vs {want:?}");
        }
    }

    const THICK: [f32; 3] = [32.0, 5.0, 32.0];
    const DEEP: [f32; 3] = [3.0, -2.0, 1.0];

    /// Two metres into a 10 m thick box, the clip face beside the capsule is nearer than the real
    /// top: the clipped answer is that fake face's, so the whole box is asked instead.
    #[test]
    fn a_deep_overlap_in_a_thick_box_pushes_up() {
        let (got, whole, clipped) = contact_pair(THICK, DEEP);
        assert!(clipped);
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

    /// A capsule overhanging a real edge or corner of a large box gets the analytic closest-point
    /// normal, never one pointing into the box from a side: the clip invents no wall. Parry's own
    /// edge and corner normals stray up to 1.7e-2 from the analytic one, even on a 10 m whole box.
    #[test]
    fn a_real_edge_and_corner_keep_their_normals() {
        let half = [40.0, 0.5, 40.0];
        let sphere_y = -0.04 + RADIUS;
        for (feet, corner) in [
            ([40.1, -0.04, 0.0], [40.0, 0.0, 0.0]),
            ([40.1, -0.04, 40.1], [40.0, 0.0, 40.0]),
        ] {
            let (got, whole, clipped) = contact_pair(half, feet);
            assert!(clipped);
            let towards = [
                feet[0] - corner[0],
                sphere_y - corner[1],
                feet[2] - corner[2],
            ];
            let length = ludion_core::math::sqrt(
                towards[0] * towards[0] + towards[1] * towards[1] + towards[2] * towards[2],
            );
            assert!(got.normal[0] >= 0.0 && got.normal[2] >= 0.0, "{got:?}");
            assert_near(got.normal, towards.map(|c| c / length), 2e-2);
            assert_near(got.normal, whole.normal, 2e-2);
        }
    }
}
