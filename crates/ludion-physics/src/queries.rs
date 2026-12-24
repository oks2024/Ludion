//! [`QueryHit`] and the three read-only queries against a [`PhysicsWorld`]: ray cast, shape cast
//! and overlap. See the crate's `# Queries` docs for the freshness and ordering contract shared by
//! all three.

use ludion_core::ids::EntityId;
use ludion_core::math::sqrt;
use ludion_spatial::Shape;
use rapier3d::parry::query::RayCast as _;
use rapier3d::parry::query::ShapeCastOptions;
use rapier3d::parry::shape::{Cuboid, Shape as ParryShape};
use rapier3d::prelude::{
    Aabb, Ball, BoundingVolume, Collider, Pose, Ray, RayIntersection, SharedShape, Vector,
};

use crate::motor::Gather;
use crate::motor::capsule_box::{self, LocalHit, QuerySegment};
use crate::motor::capsule_grid::{self, GridCast};
use crate::motor::family::QuerySieve;
use crate::motor::query_stats::{QueryKind, timed_count};
use crate::surface_tag::SurfaceId;
use crate::sweep::SweepFilter;
use crate::world::{
    PhysicsError, PhysicsWorld, cmp_triple, entity_from_bits, from_vector, shape_builder, to_pose,
    to_vector,
};

/// One hit from [`PhysicsWorld::ray_cast`] or [`PhysicsWorld::shape_cast`].
///
/// Never snapshotted: a query is a pure read over a stepped world, so a hit carries no state a
/// restore would need to reproduce.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QueryHit {
    /// The entity whose collider was hit.
    pub entity: EntityId,
    /// World units travelled along the query's (normalized) direction before the hit — `0.0` when
    /// a shape cast starts already overlapping.
    pub distance: f32,
    /// World-space point on the hit collider's surface.
    pub point: [f32; 3],
    /// World-space normal at `point`, pointing out of the hit collider. Parry reports a zero
    /// vector for a ray whose origin starts inside the shape.
    pub normal: [f32; 3],
    /// The hit collider's surface tag; `None` when untagged and the scene has no `default_surface`.
    pub surface: Option<SurfaceId>,
}

/// One hit from [`PhysicsWorld::closest_points`].
///
/// Never snapshotted: a query is a pure read over a stepped world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointHit {
    /// The entity whose collider the point was projected onto.
    pub entity: EntityId,
    /// World units from the query point to the collider's surface — `0.0` when the point is inside
    /// a solid collider.
    pub distance: f32,
    /// World-space closest point on the collider's surface; the query point itself when inside.
    pub point: [f32; 3],
    /// The hit collider's surface tag; `None` when untagged and the scene has no `default_surface`.
    pub surface: Option<SurfaceId>,
}

/// Slack on a ray segment's box when deciding whether a gather covers it: the slab test rounds its
/// own entry point, so a graze at the far end must not count as covered. Looser only means more
/// fallbacks to the BVH.
const RAY_COVER_MARGIN: f32 = 1e-3;

/// Sorts hits `(distance, entity)` ascending — the wrapper's own tie-break, never rapier's BVH
/// traversal order. A terrain entity owns several colliders, so normal and point finish the order.
fn sort_hits(hits: &mut [QueryHit]) {
    hits.sort_unstable_by(|a, b| {
        a.distance
            .total_cmp(&b.distance)
            .then(a.entity.cmp(&b.entity))
            .then_with(|| cmp_triple(&a.normal, &b.normal))
            .then_with(|| cmp_triple(&a.point, &b.point))
    });
}

/// Normalizes `direction`, or `None` if it is zero or a component is non-finite; a direction whose
/// squared length leaves `f32`'s range is scaled by its largest component first. Inputs the plain
/// formula handles are normalized by it unchanged, so no existing result moves.
pub(crate) fn unit(direction: [f32; 3]) -> Option<[f32; 3]> {
    let length = sqrt(
        direction[0] * direction[0] + direction[1] * direction[1] + direction[2] * direction[2],
    );
    if !length.is_finite() || length == 0.0 {
        let max = direction.iter().fold(0.0f32, |m, c| m.max(c.abs()));
        if !direction.iter().all(|c| c.is_finite()) || max == 0.0 {
            return None;
        }
        let scaled = direction.map(|c| c / max);
        let length = sqrt(scaled[0] * scaled[0] + scaled[1] * scaled[1] + scaled[2] * scaled[2]);
        return Some(scaled.map(|c| c / length));
    }
    Some([
        direction[0] / length,
        direction[1] / length,
        direction[2] / length,
    ])
}

/// `point` advanced by `distance` world units along `direction` (assumed unit length).
pub(crate) fn advance(point: [f32; 3], direction: [f32; 3], distance: f32) -> [f32; 3] {
    from_vector(to_vector(point) + to_vector(direction) * distance)
}

/// `Err(QueryInput)` naming `name` if any component of `value` is non-finite.
pub(crate) fn check_finite(name: &str, value: &[f32]) -> Result<(), PhysicsError> {
    if value.iter().all(|component| component.is_finite()) {
        Ok(())
    } else {
        Err(PhysicsError::QueryInput(format!(
            "`{name}` must be finite, found {value:?}"
        )))
    }
}

/// How far `x² + y² + z² + w²` may drift from `1.0` and still count as a unit quaternion — loose
/// enough to pass an `f32` Euler→quat conversion's own drift (around `1e-7`), tight enough to catch
/// a zero, an identity-typo `[0, 0, 0, 0]`, or an otherwise unnormalized quaternion.
const UNIT_ROTATION_TOLERANCE: f32 = 1e-4;

/// `Err(QueryInput)` unless `rotation` is finite and a unit quaternion (within
/// [`UNIT_ROTATION_TOLERANCE`]). The value is never renormalized; it passes through as given.
pub(crate) fn check_rotation(rotation: [f32; 4]) -> Result<(), PhysicsError> {
    check_finite("rotation", &rotation)?;
    let norm_sq = rotation[0] * rotation[0]
        + rotation[1] * rotation[1]
        + rotation[2] * rotation[2]
        + rotation[3] * rotation[3];
    if (norm_sq - 1.0).abs() <= UNIT_ROTATION_TOLERANCE {
        Ok(())
    } else {
        Err(PhysicsError::QueryInput(format!(
            "`rotation` must be a unit quaternion (x² + y² + z² + w² == 1), found {rotation:?}"
        )))
    }
}

/// `Err(QueryInput)` unless `max_distance` is finite and non-negative (`0.0` is valid).
fn check_max_distance(max_distance: f32) -> Result<(), PhysicsError> {
    if max_distance.is_finite() && max_distance >= 0.0 {
        Ok(())
    } else {
        Err(PhysicsError::QueryInput(format!(
            "`max_distance` must be finite and non-negative, found {max_distance}"
        )))
    }
}

/// `Err(QueryInput)` for a `compound`, `mesh` or `terrain`: a query shape is one convex-or-simple
/// shape, and a composite is not accepted (cast or overlap each part's shape instead).
fn reject_composite(shape: &Shape) -> Result<(), PhysicsError> {
    match shape {
        Shape::Compound { .. } => Err(PhysicsError::QueryInput(
            "a compound is not a query shape; cast or overlap each part's shape instead".into(),
        )),
        Shape::Mesh { .. } | Shape::Terrain { .. } => Err(PhysicsError::QueryInput(
            "a mesh or terrain is not a query shape; cast or overlap a convex shape against it instead"
                .into(),
        )),
        _ => Ok(()),
    }
}

/// The input checks of [`PhysicsWorld::ray_cast`] in their documented order, then the normalized
/// direction.
pub(crate) fn check_ray(
    origin: [f32; 3],
    direction: [f32; 3],
    max_distance: f32,
) -> Result<[f32; 3], PhysicsError> {
    check_finite("origin", &origin)?;
    check_max_distance(max_distance)?;
    check_direction(direction)
}

/// The input checks of [`PhysicsWorld::shape_cast`] in their documented order, then the normalized
/// direction.
pub(crate) fn check_cast(
    translation: [f32; 3],
    rotation: [f32; 4],
    direction: [f32; 3],
    max_distance: f32,
) -> Result<[f32; 3], PhysicsError> {
    check_finite("translation", &translation)?;
    check_rotation(rotation)?;
    check_max_distance(max_distance)?;
    check_direction(direction)
}

/// `Err(QueryInput)` naming `direction`, or the normalized direction.
fn check_direction(direction: [f32; 3]) -> Result<[f32; 3], PhysicsError> {
    unit(direction).ok_or_else(|| {
        PhysicsError::QueryInput(format!(
            "`direction` must be finite and non-zero, found {direction:?}"
        ))
    })
}

/// What a query leaves out: one entity (typically the caller's own body), any number of
/// collision layers by name, sensor colliders unless [`include_sensors`](QueryFilter::include_sensors)
/// is called, and every non-static body if [`only_fixed`](QueryFilter::only_fixed) is called.
///
/// The filter only drops hits after they are collected, so result order is unchanged. An ignored
/// name must be `default` (always valid) or a layer the scene's `physics.layers` declares;
/// otherwise the query is [`PhysicsError::QueryInput`], checked before any candidate is gathered.
/// Never snapshotted or hashed.
///
/// # Example
/// ```
/// use ludion_core::time::TickRate;
/// use ludion_physics::{PhysicsError, PhysicsWorld, QueryFilter};
/// use ludion_spatial::Shape;
///
/// let world = PhysicsWorld::new(TickRate::DEFAULT);
/// let sphere = Shape::Sphere { radius: 0.5 };
/// let at = [0.0, 0.0, 0.0];
/// let identity = [0.0, 0.0, 0.0, 1.0];
///
/// let filter = QueryFilter::new().ignore_layer("default");
/// assert!(world.overlap(&sphere, at, identity, &filter).unwrap().is_empty());
///
/// // A world with no layer table declares nothing but `default`.
/// let typo = QueryFilter::new().ignore_layer("dumy");
/// let err = world.overlap(&sphere, at, identity, &typo).unwrap_err();
/// assert!(matches!(err, PhysicsError::QueryInput(_)));
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueryFilter {
    pub(crate) exclude: Option<EntityId>,
    pub(crate) ignored_layers: Vec<String>,
    pub(crate) included_layers: Vec<String>,
    pub(crate) include_sensors: bool,
    pub(crate) only_fixed: bool,
    pub(crate) body_layers_only: bool,
    pub(crate) partners: Vec<EntityId>,
}

impl QueryFilter {
    /// A filter that drops only sensor colliders (see [`include_sensors`](QueryFilter::include_sensors)).
    pub fn new() -> Self {
        Self::default()
    }

    /// Drops `entity`'s hit, replacing any earlier excluded entity.
    pub fn exclude(mut self, entity: EntityId) -> Self {
        self.exclude = Some(entity);
        self
    }

    /// Drops `entity`'s hit too; independent of [`exclude`](QueryFilter::exclude). Repeatable: each
    /// call adds one more entity.
    ///
    /// # Example
    /// ```
    /// use ludion_core::ids::EntityId;
    /// use ludion_physics::QueryFilter;
    ///
    /// let filter = QueryFilter::new().exclude(EntityId::new(0, 0)).ignore_partner(EntityId::new(1, 0));
    /// assert_ne!(filter, QueryFilter::new());
    /// ```
    pub fn ignore_partner(mut self, entity: EntityId) -> Self {
        self.partners.push(entity);
        self
    }

    /// Drops every hit on the layer `name`. Repeatable; a repeat is harmless.
    pub fn ignore_layer(mut self, name: impl Into<String>) -> Self {
        self.ignored_layers.push(name.into());
        self
    }

    /// Keeps only hits on the layer `name` (or another included layer): a hit is kept when its
    /// layers intersect the included set. No `include_layer` call means no such clause. Repeatable.
    /// A hit's layers are its body layer plus its [`QueryLayers`](crate::QueryLayers); a drop by
    /// `exclude`, `ignore_layer`, a sensor or `only_fixed` still wins over an include.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::{PhysicsError, PhysicsWorld, QueryFilter};
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let hits = world
    ///     .ray_cast([0.0; 3], [1.0, 0.0, 0.0], 10.0, &QueryFilter::new().include_layer("default"))
    ///     .unwrap();
    /// assert!(hits.is_empty());
    /// let typo = QueryFilter::new().include_layer("dumy");
    /// let err = world.ray_cast([0.0; 3], [1.0, 0.0, 0.0], 10.0, &typo).unwrap_err();
    /// assert!(matches!(err, PhysicsError::QueryInput(_)));
    /// ```
    pub fn include_layer(mut self, name: impl Into<String>) -> Self {
        self.included_layers.push(name.into());
        self
    }

    /// [`include_layer`](QueryFilter::include_layer) for every name in `set`.
    ///
    /// # Example
    /// ```
    /// use ludion_physics::{LayerSet, QueryFilter};
    ///
    /// let set = LayerSet::from(vec!["cover_low".to_string(), "wall".to_string()]);
    /// let filter = QueryFilter::new().include_set(&set);
    /// assert_eq!(filter, QueryFilter::new().include_layer("cover_low").include_layer("wall"));
    /// ```
    pub fn include_set(mut self, set: &crate::LayerSet) -> Self {
        self.included_layers.extend(set.iter().map(String::from));
        self
    }

    /// [`ignore_layer`](QueryFilter::ignore_layer) for every name in `set`.
    ///
    /// # Example
    /// ```
    /// use ludion_physics::{LayerSet, QueryFilter};
    ///
    /// let set = LayerSet::from(vec!["actors".to_string()]);
    /// assert_eq!(
    ///     QueryFilter::new().ignore_set(&set),
    ///     QueryFilter::new().ignore_layer("actors")
    /// );
    /// ```
    pub fn ignore_set(mut self, set: &crate::LayerSet) -> Self {
        self.ignored_layers.extend(set.iter().map(String::from));
        self
    }

    /// Tests layer names against the body layer only, ignoring `QueryLayers`: the character motor
    /// emulates the solver's matrix, which never sees query-only layers.
    pub(crate) fn body_layers_only(mut self) -> Self {
        self.body_layers_only = true;
        self
    }

    /// Keeps hits on sensor colliders, which every query drops by default.
    pub fn include_sensors(mut self) -> Self {
        self.include_sensors = true;
        self
    }

    /// Keeps hits on static (`body: static`) colliders only and drops kinematic bodies, rigid
    /// bodies and character motors.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::{PhysicsWorld, QueryFilter};
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// // `tests/queries.rs` covers a static, a kinematic and a rigid box on one ray.
    /// let filter = QueryFilter::new().only_fixed();
    /// let hits = world.ray_cast([0.0; 3], [1.0, 0.0, 0.0], 10.0, &filter).unwrap();
    /// assert!(hits.is_empty());
    /// ```
    pub fn only_fixed(mut self) -> Self {
        self.only_fixed = true;
        self
    }
}

impl PhysicsWorld {
    /// Casts a ray from `origin` along `direction` (need not be unit length; normalized here) up
    /// to `max_distance` world units, returning every hit sorted `(distance, entity)` ascending —
    /// never rapier's BVH traversal order. `filter` drops excluded entities, ignored layers, sensors
    /// and, with `only_fixed`, non-static bodies ([`QueryFilter`]).
    ///
    /// Reads the state as of the last completed step (see the crate's `# Queries` docs): a body
    /// created, moved, teleported or despawned this tick is visible only after the step that
    /// follows. `origin` must be finite, `direction` finite and non-zero, and `max_distance`
    /// finite and non-negative (`0.0` is valid — only a hit exactly at `origin` qualifies);
    /// anything else, or a layer name the scene does not declare, is [`PhysicsError::QueryInput`].
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::{PhysicsWorld, QueryFilter};
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let hits = world
    ///     .ray_cast([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 100.0, &QueryFilter::new())
    ///     .unwrap();
    /// assert!(hits.is_empty());
    /// ```
    pub fn ray_cast(
        &self,
        origin: [f32; 3],
        direction: [f32; 3],
        max_distance: f32,
        filter: &QueryFilter,
    ) -> Result<Vec<QueryHit>, PhysicsError> {
        let unit_dir = check_ray(origin, direction, max_distance)?;
        let filter = self.sweep_filter(filter)?;
        Ok(self.ray_hits(origin, unit_dir, max_distance, &filter, None))
    }

    /// [`ray_cast`](PhysicsWorld::ray_cast) past the input checks, with the filter already resolved
    /// and `unit_dir` normalized.
    pub(crate) fn ray_hits(
        &self,
        origin: [f32; 3],
        unit_dir: [f32; 3],
        max_distance: f32,
        filter: &impl QuerySieve,
        gather: Option<&Gather>,
    ) -> Vec<QueryHit> {
        let ray = Ray::new(to_vector(origin), to_vector(unit_dir));
        let hit = |collider: &Collider, hit: RayIntersection| {
            let entity = entity_from_bits(collider.user_data);
            if filter.drops(self, entity, collider) {
                return None;
            }
            let point = advance(origin, unit_dir, hit.time_of_impact);
            Some(QueryHit {
                entity,
                distance: hit.time_of_impact,
                point,
                normal: from_vector(hit.normal),
                surface: self.surface_at(entity, point),
            })
        };
        let end = to_vector(advance(origin, unit_dir, max_distance));
        let segment = Aabb::new(ray.origin.min(end), ray.origin.max(end));
        let mut hits: Vec<QueryHit> =
            match gather.filter(|g| g.covers(&segment.loosened(RAY_COVER_MARGIN))) {
                Some(gather) => self
                    .gathered(gather, |leaf| leaf.intersects_local_ray(&ray, max_distance))
                    .filter_map(|collider| {
                        let intersection = collider.shape().cast_ray_and_get_normal(
                            collider.position(),
                            &ray,
                            max_distance,
                            true,
                        )?;
                        hit(collider, intersection)
                    })
                    .collect(),
                None => self
                    .rapier
                    .query_pipeline()
                    .intersect_ray(ray, max_distance, true)
                    .filter(|(_, collider, _)| {
                        !filter.looks_through(entity_from_bits(collider.user_data), collider)
                    })
                    .filter_map(|(_, collider, intersection)| hit(collider, intersection))
                    .collect(),
            };
        sort_hits(&mut hits);
        hits
    }

    /// Sweeps `shape` (authored the same way a `Collider` is, laid out on the world's plane if it
    /// has one) from `translation`/`rotation` along `direction` up to `max_distance` world units,
    /// returning every hit sorted `(distance, entity)` ascending. `filter` drops excluded entities,
    /// ignored layers, sensors and, with `only_fixed`, non-static bodies ([`QueryFilter`]).
    ///
    /// Candidates come from the swept axis-aligned bounding box of the start and end poses, each
    /// then given one exact cast — never rapier's first-hit `cast_shape`, which would pick among
    /// equal times of impact by BVH traversal order rather than ours. Reads the state as of the
    /// last completed step, same as [`ray_cast`](PhysicsWorld::ray_cast).
    ///
    /// `translation` must be finite, `rotation` finite and a unit quaternion, `direction` finite
    /// and non-zero, `max_distance` finite and non-negative, and every ignored layer name one the
    /// scene declares — otherwise [`PhysicsError::QueryInput`], as is a `compound` shape (cast each
    /// part's shape instead). A shape the solver cannot build
    /// (a degenerate `convex` hull, a malformed `heightfield` grid) is [`PhysicsError::QueryShape`],
    /// checked before any candidate is gathered so a bad shape errors even in an empty world.
    ///
    /// For many casts of one shape with one filter in one region, prepare them once with
    /// [`shape_queries`](PhysicsWorld::shape_queries): same results, one shape build and one BVH walk.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::{PhysicsWorld, QueryFilter};
    /// use ludion_spatial::Shape;
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let sphere = Shape::Sphere { radius: 0.5 };
    /// let hits = world
    ///     .shape_cast(
    ///         &sphere,
    ///         [0.0, 0.0, 0.0],
    ///         [0.0, 0.0, 0.0, 1.0],
    ///         [1.0, 0.0, 0.0],
    ///         10.0,
    ///         &QueryFilter::new(),
    ///     )
    ///     .unwrap();
    /// assert!(hits.is_empty());
    /// ```
    pub fn shape_cast(
        &self,
        shape: &Shape,
        translation: [f32; 3],
        rotation: [f32; 4],
        direction: [f32; 3],
        max_distance: f32,
        filter: &QueryFilter,
    ) -> Result<Vec<QueryHit>, PhysicsError> {
        let unit_dir = check_cast(translation, rotation, direction, max_distance)?;
        let filter = self.sweep_filter(filter)?;
        self.shape_cast_resolved(
            shape,
            translation,
            rotation,
            unit_dir,
            max_distance,
            &filter,
            None,
            false,
        )
    }

    /// [`shape_cast`](PhysicsWorld::shape_cast) past the input checks and the layer names: builds
    /// `shape` and casts it with the resolved `filter`; `exact_boxes` as in
    /// [`shape_hits`](PhysicsWorld::shape_hits).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn shape_cast_resolved(
        &self,
        shape: &Shape,
        translation: [f32; 3],
        rotation: [f32; 4],
        unit_dir: [f32; 3],
        max_distance: f32,
        filter: &impl QuerySieve,
        gather: Option<&Gather>,
        exact_boxes: bool,
    ) -> Result<Vec<QueryHit>, PhysicsError> {
        let built = self.query_shape(shape)?;
        Ok(self.shape_hits(
            &*built,
            translation,
            rotation,
            unit_dir,
            max_distance,
            filter,
            gather,
            exact_boxes,
        ))
    }

    /// The profiler row a parry fallback against `collider` falls in: a kinematic capsule is
    /// another motor's body.
    pub(crate) fn parry_kind(&self, collider: &Collider, cast: bool) -> QueryKind {
        let motor = collider.shape().as_capsule().is_some()
            && collider
                .parent()
                .and_then(|body| self.rapier.bodies.get(body))
                .is_some_and(|body| body.is_kinematic());
        match (motor, cast) {
            (true, true) => QueryKind::MotorPairCast,
            (true, false) => QueryKind::MotorPairContact,
            (false, true) => QueryKind::ParryCast,
            (false, false) => QueryKind::ParryContact,
        }
    }

    /// [`shape_cast`](PhysicsWorld::shape_cast) past the input checks, with the filter resolved,
    /// `unit_dir` normalized and `query_shape` already built (a motor builds each of its capsules
    /// once per solve). `exact_boxes`, set by the motor's casts and its prop-push casts, answers a
    /// capsule or ball against a cuboid ([`capsule_box`]) or a heightfield ([`capsule_grid`],
    /// unless the sweep is [`GridCast::Wide`]) in closed form and casts any other shape against
    /// only the part of a large cuboid near the sweep ([`target`]); public queries leave it off
    /// and go through parry.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn shape_hits(
        &self,
        query_shape: &dyn ParryShape,
        translation: [f32; 3],
        rotation: [f32; 4],
        unit_dir: [f32; 3],
        max_distance: f32,
        filter: &impl QuerySieve,
        gather: Option<&Gather>,
        exact_boxes: bool,
    ) -> Vec<QueryHit> {
        let start = to_pose(translation, rotation);
        let end = to_pose(advance(translation, unit_dir, max_distance), rotation);
        let swept = query_shape
            .compute_aabb(&start)
            .merged(&query_shape.compute_aabb(&end));
        let options = ShapeCastOptions::with_max_time_of_impact(max_distance);
        let segment = exact_boxes.then(|| QuerySegment::of(query_shape)).flatten();
        let pipeline = self.rapier.query_pipeline();
        let mut hits = Vec::new();
        self.visit(gather, swept, filter, |collider| {
            let entity = entity_from_bits(collider.user_data);
            if filter.drops(self, entity, collider) {
                return;
            }
            // `None` leaves the pair to parry.
            let exact = segment.and_then(|segment| {
                let solid = collider.shape();
                let pose = *collider.position();
                let local = || {
                    let (p0, p1) = segment.posed(&pose.inv_mul(&start));
                    (p0, p1, pose.rotation.inverse() * to_vector(unit_dir))
                };
                let hit = if let Some(cuboid) = solid.as_cuboid() {
                    let (p0, p1, dir) = local();
                    capsule_box::cast(
                        cuboid.half_extents,
                        p0,
                        p1,
                        segment.radius,
                        dir,
                        max_distance,
                    )
                } else {
                    let field = solid.as_heightfield()?;
                    let (p0, p1, dir) = local();
                    match capsule_grid::cast(field, p0, p1, segment.radius, dir, max_distance) {
                        GridCast::Hit(hit) => hit,
                        GridCast::Wide => return None,
                    }
                };
                Some(hit.map(|hit| (pose, hit)))
            });
            let found = match exact {
                Some(found) => found,
                None => {
                    let target = if exact_boxes {
                        target(collider, &swept)
                    } else {
                        Target::Whole(collider.shape(), *collider.position())
                    };
                    if let Target::Clear = target {
                        return;
                    }
                    let query = |target: &Target| {
                        let pose = target.pose();
                        let hit = pipeline
                            .dispatcher
                            .cast_shapes(
                                &pose.inv_mul(&start),
                                pose.rotation.inverse() * to_vector(unit_dir),
                                target.shape(),
                                query_shape,
                                options,
                            )
                            .ok()
                            .flatten()?;
                        Some((pose, LocalHit::from(hit)))
                    };
                    let cast = || {
                        query(&target).and_then(|(pose, hit)| {
                            if target.on_clip_face(hit.witness) {
                                query(&Target::Whole(collider.shape(), *collider.position()))
                            } else {
                                Some((pose, hit))
                            }
                        })
                    };
                    if exact_boxes {
                        timed_count(|| self.parry_kind(collider, true), cast)
                    } else {
                        cast()
                    }
                }
            };
            let Some((pose, hit)) = found else {
                return;
            };
            let point = from_vector(pose * hit.witness);
            hits.push(QueryHit {
                entity,
                distance: hit.toi,
                point,
                normal: from_vector(pose.rotation * hit.normal),
                surface: self.surface_at(entity, point),
            });
        });
        sort_hits(&mut hits);
        hits
    }

    /// Every entity whose collider overlaps `shape` at `translation`/`rotation`, sorted by entity
    /// ascending. `filter` drops excluded entities, ignored layers, sensors and, with
    /// `only_fixed`, non-static bodies ([`QueryFilter`]).
    ///
    /// Reads the state as of the last completed step, same as
    /// [`ray_cast`](PhysicsWorld::ray_cast). `translation` must be finite and `rotation` finite and
    /// a unit quaternion, and every ignored layer name one the scene declares — otherwise
    /// [`PhysicsError::QueryInput`], as is a `compound` shape (overlap each part's shape instead) —
    /// and a shape the solver cannot build is [`PhysicsError::QueryShape`].
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::{PhysicsError, PhysicsWorld, QueryFilter};
    /// use ludion_spatial::Shape;
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let degenerate = Shape::Convex {
    ///     points: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
    /// };
    /// let err = world
    ///     .overlap(&degenerate, [0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], &QueryFilter::new())
    ///     .unwrap_err();
    /// assert!(matches!(err, PhysicsError::QueryShape { .. }));
    /// ```
    pub fn overlap(
        &self,
        shape: &Shape,
        translation: [f32; 3],
        rotation: [f32; 4],
        filter: &QueryFilter,
    ) -> Result<Vec<EntityId>, PhysicsError> {
        check_finite("translation", &translation)?;
        check_rotation(rotation)?;
        let drops = self.sweep_filter(filter)?;
        let built = self.query_shape(shape)?;
        Ok(self.overlap_hits(&*built, translation, rotation, &drops, None))
    }

    /// [`overlap`](PhysicsWorld::overlap) with the filter already resolved.
    pub(crate) fn overlap_sieved(
        &self,
        shape: &Shape,
        translation: [f32; 3],
        rotation: [f32; 4],
        sieve: &impl QuerySieve,
    ) -> Result<Vec<EntityId>, PhysicsError> {
        check_finite("translation", &translation)?;
        check_rotation(rotation)?;
        let built = self.query_shape(shape)?;
        Ok(self.overlap_hits(&*built, translation, rotation, sieve, None))
    }

    /// `shape` built as a query shape: [`PhysicsError::QueryInput`] for a composite,
    /// [`PhysicsError::QueryShape`] for one the solver cannot build.
    fn query_shape(&self, shape: &Shape) -> Result<SharedShape, PhysicsError> {
        reject_composite(shape)?;
        shape_builder(shape, self.plane, None)
            .map(|built| built.shape)
            .map_err(|(code, reason)| PhysicsError::QueryShape { code, reason })
    }

    /// [`overlap`](PhysicsWorld::overlap) past the input checks, with the filter resolved and
    /// `query_shape` built: rapier's `intersect_shape` test, over `gather` when it covers the
    /// shape's box (the gather has already applied `drops` and `looks_through`).
    fn overlap_hits(
        &self,
        query_shape: &dyn ParryShape,
        translation: [f32; 3],
        rotation: [f32; 4],
        drops: &impl QuerySieve,
        gather: Option<&Gather>,
    ) -> Vec<EntityId> {
        let start = to_pose(translation, rotation);
        let shape_aabb = query_shape.compute_aabb(&start);
        let pipeline = self.rapier.query_pipeline();
        let mut entities: Vec<EntityId> = match gather.filter(|g| g.covers(&shape_aabb)) {
            Some(gather) => self
                .gathered(gather, |leaf| leaf.intersects(&shape_aabb))
                .filter(|collider| {
                    let pos12 = start.inv_mul(collider.position());
                    pipeline
                        .dispatcher
                        .intersection_test(&pos12, query_shape, collider.shape())
                        == Ok(true)
                })
                .map(|collider| entity_from_bits(collider.user_data))
                .collect(),
            None => pipeline
                .intersect_shape(start, query_shape)
                .filter_map(|(_, collider)| {
                    let entity = entity_from_bits(collider.user_data);
                    (!drops.drops(self, entity, collider) && !drops.looks_through(entity, collider))
                        .then_some(entity)
                })
                .collect(),
        };
        entities.sort_unstable();
        entities.dedup();
        entities
    }

    /// Prepares many [`shape_cast`](PhysicsWorld::shape_cast)s and
    /// [`overlap`](PhysicsWorld::overlap)s of one `shape` with one `filter` inside one region: the
    /// shape is built and the filter resolved once, and one BVH walk gathers the colliders inside
    /// `bounds_min..bounds_max`. Every query then returns exactly what the unprepared one would; a
    /// query reaching outside the bounds walks the BVH as the unprepared one does, so the bounds
    /// set speed, never results.
    ///
    /// # Errors
    /// The layer-name [`PhysicsError::QueryInput`], the composite-shape `QueryInput` and the
    /// [`PhysicsError::QueryShape`] that `shape_cast` reports for this shape and filter, in the
    /// same order.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::{PhysicsWorld, QueryFilter};
    /// use ludion_spatial::Shape;
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let sphere = Shape::Sphere { radius: 0.5 };
    /// let queries = world
    ///     .shape_queries(&sphere, &QueryFilter::new(), [-1.0; 3], [11.0, 1.0, 1.0])
    ///     .unwrap();
    /// for step in 0..10 {
    ///     let at = [step as f32, 0.0, 0.0];
    ///     let hits = queries
    ///         .shape_cast(at, [0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 1.0)
    ///         .unwrap();
    ///     assert!(hits.is_empty());
    /// }
    /// ```
    pub fn shape_queries(
        &self,
        shape: &Shape,
        filter: &QueryFilter,
        bounds_min: [f32; 3],
        bounds_max: [f32; 3],
    ) -> Result<ShapeQueries<'_>, PhysicsError> {
        let filter = self.sweep_filter(filter)?;
        let shape = self.query_shape(shape)?;
        let gather = self.gather(
            Aabb::new(to_vector(bounds_min), to_vector(bounds_max)),
            &filter,
        );
        Ok(ShapeQueries {
            world: self,
            shape,
            filter,
            gather,
        })
    }

    /// Every collider within `max_distance` of `point`, ranked by distance to its *surface* rather
    /// than its origin: a long wall whose edge is under `point` ranks ahead of a small ball whose
    /// centre is nearer. Sorted `(distance, entity)` ascending. `filter` drops excluded entities,
    /// ignored layers, sensors and, with `only_fixed`, non-static bodies ([`QueryFilter`]).
    ///
    /// A `point` inside a solid collider gives `distance` `0.0` and `point` itself, as a
    /// [`Blast`](crate::Blast) measures it. Reads the state as of the last completed step, same as
    /// [`ray_cast`](PhysicsWorld::ray_cast). `point` must be finite, `max_distance` finite and
    /// non-negative, and every ignored layer name one the scene declares — otherwise
    /// [`PhysicsError::QueryInput`].
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::{PhysicsWorld, QueryFilter};
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let hits = world
    ///     .closest_points([0.0, 0.0, 0.0], 5.0, &QueryFilter::new())
    ///     .unwrap();
    /// assert!(hits.is_empty());
    /// ```
    pub fn closest_points(
        &self,
        point: [f32; 3],
        max_distance: f32,
        filter: &QueryFilter,
    ) -> Result<Vec<PointHit>, PhysicsError> {
        check_finite("point", &point)?;
        check_max_distance(max_distance)?;
        let drops = self.sweep_filter(filter)?;
        let center = to_vector(point);
        let ball = Ball::new(max_distance);
        let mut hits: Vec<PointHit> = Vec::new();
        for (handle, collider) in self
            .rapier
            .query_pipeline()
            .intersect_shape(Pose::from_translation(center), &ball)
        {
            // Rapier maps a BVH leaf to a collider by slot alone, so a leaf of a collider retired
            // this tick can resolve to a new one that reused the slot.
            if self.fresh_colliders.contains(&handle) {
                continue;
            }
            let entity = entity_from_bits(collider.user_data);
            if drops.drops(self, entity, collider) {
                continue;
            }
            let closest = collider
                .shape()
                .project_point(collider.position(), center, true)
                .point;
            let offset = closest - center;
            let distance = sqrt(offset.x * offset.x + offset.y * offset.y + offset.z * offset.z);
            if distance <= max_distance {
                let point = from_vector(closest);
                hits.push(PointHit {
                    entity,
                    distance,
                    point,
                    surface: self.surface_at(entity, point),
                });
            }
        }
        hits.sort_unstable_by(|a, b| {
            a.distance
                .total_cmp(&b.distance)
                .then(a.entity.cmp(&b.entity))
                .then_with(|| cmp_triple(&a.point, &b.point))
        });
        Ok(hits)
    }
}

/// The largest half-extent above which a prop's push cast meets only the part of a cuboid near
/// it: a box or convex prop has no exact query against a cuboid, and parry's GJK error grows with
/// the box (32 m tiles measure clean).
const CLIP_ABOVE: f32 = 16.0;

/// How far past the query's bounds a clipped cuboid reaches, so its faces near the prop are real.
const CLIP_MARGIN: f32 = 1.0;

/// The shape and pose a prop's push cast uses for one collider.
enum Target<'a> {
    Whole(&'a dyn ParryShape, Pose),
    Clipped(Cuboid, Pose, ClipFaces),
    /// The collider lies outside the query's bounds: no contact is possible.
    Clear,
}

/// Per axis, whether the clipped cuboid's low and high faces are clip faces rather than the
/// collider's own.
#[derive(Clone, Copy, Debug)]
struct ClipFaces([[bool; 2]; 3]);

impl Target<'_> {
    fn shape(&self) -> &dyn ParryShape {
        match self {
            Target::Whole(shape, _) => *shape,
            Target::Clipped(cuboid, ..) => cuboid,
            Target::Clear => unreachable!("a clear target is skipped before its shape is read"),
        }
    }

    fn pose(&self) -> Pose {
        match self {
            Target::Whole(_, pose) | Target::Clipped(_, pose, _) => *pose,
            Target::Clear => unreachable!("a clear target is skipped before its pose is read"),
        }
    }

    /// Whether `local` (a witness in the target's own frame) lies on a clip face: a deep overlap
    /// can be nearer a clip face than a real one, and that answer is not the collider's.
    fn on_clip_face(&self, local: Vector) -> bool {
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

/// What a prop's push cast should test against `collider`, given the cast's world bounds
/// `region`: a cuboid larger than [`CLIP_ABOVE`] is clipped to `region` (plus [`CLIP_MARGIN`]),
/// which is geometrically identical there and numerically a small box; any other collider is
/// whole.
fn target<'a>(collider: &'a Collider, region: &Aabb) -> Target<'a> {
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

/// One shape and one filter, prepared for many casts and overlaps in one region
/// ([`PhysicsWorld::shape_queries`]).
pub struct ShapeQueries<'w> {
    world: &'w PhysicsWorld,
    shape: SharedShape,
    filter: SweepFilter,
    gather: Gather,
}

impl ShapeQueries<'_> {
    /// [`PhysicsWorld::shape_cast`] of the prepared shape with the prepared filter.
    ///
    /// # Errors
    /// The same pose, direction and distance [`PhysicsError::QueryInput`]s as `shape_cast`.
    pub fn shape_cast(
        &self,
        translation: [f32; 3],
        rotation: [f32; 4],
        direction: [f32; 3],
        max_distance: f32,
    ) -> Result<Vec<QueryHit>, PhysicsError> {
        let unit_dir = check_cast(translation, rotation, direction, max_distance)?;
        Ok(self.world.shape_hits(
            &*self.shape,
            translation,
            rotation,
            unit_dir,
            max_distance,
            &self.filter,
            Some(&self.gather),
            false,
        ))
    }

    /// [`PhysicsWorld::overlap`] of the prepared shape with the prepared filter.
    ///
    /// # Errors
    /// The same pose [`PhysicsError::QueryInput`]s as `overlap`.
    pub fn overlap(
        &self,
        translation: [f32; 3],
        rotation: [f32; 4],
    ) -> Result<Vec<EntityId>, PhysicsError> {
        check_finite("translation", &translation)?;
        check_rotation(rotation)?;
        Ok(self.world.overlap_hits(
            &*self.shape,
            translation,
            rotation,
            &self.filter,
            Some(&self.gather),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(entity: u32, distance: f32) -> QueryHit {
        QueryHit {
            entity: EntityId::new(entity, 0),
            distance,
            point: [0.0; 3],
            normal: [0.0; 3],
            surface: None,
        }
    }

    #[test]
    fn sort_hits_orders_by_distance_then_entity() {
        let mut hits = vec![hit(3, 1.0), hit(1, 1.0), hit(2, 0.5)];
        sort_hits(&mut hits);
        assert_eq!(
            hits.iter().map(|h| h.entity.index()).collect::<Vec<_>>(),
            vec![2, 1, 3]
        );
        assert_eq!(hits[1].distance, 1.0);
        assert_eq!(hits[2].distance, 1.0);
    }

    #[test]
    fn unit_rejects_zero_and_nan() {
        assert_eq!(unit([0.0, 0.0, 0.0]), None);
        assert_eq!(unit([f32::NAN, 0.0, 0.0]), None);
        assert_eq!(unit([f32::INFINITY, 0.0, 0.0]), None);
        assert!(unit([2.0, 0.0, 0.0]).is_some());
    }

    #[test]
    fn unit_normalizes_directions_whose_squared_length_leaves_f32() {
        assert_eq!(unit([1e20, 0.0, 0.0]), Some([1.0, 0.0, 0.0]));
        assert_eq!(unit([0.0, -3e38, 0.0]), Some([0.0, -1.0, 0.0]));
        assert_eq!(unit([1e-30, 0.0, 0.0]), Some([1.0, 0.0, 0.0]));
        let diagonal = unit([3e38, 3e38, 0.0]).expect("finite and non-zero");
        for c in &diagonal[..2] {
            assert!(
                (c - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6,
                "{diagonal:?}"
            );
        }
        assert_eq!(diagonal[2], 0.0);
    }

    #[test]
    fn unit_leaves_an_ordinary_direction_bit_identical() {
        assert_eq!(unit([3.0, 4.0, 0.0]), Some([0.6, 0.8, 0.0]));
    }
}
