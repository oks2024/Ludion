//! The posed-solid view: chosen colliders, each at a pose, rebased to a local origin, and the
//! probes read off them (`ludion devdocs physics-solid-view`).

mod geometry;
mod probes;
#[cfg(test)]
mod tests;

use std::ops::Range;

use ludion_core::ids::EntityId;
use rapier3d::parry::partitioning::{Bvh, BvhBuildStrategy};
use rapier3d::parry::shape::Shape as ParryShape;
use rapier3d::prelude::{Aabb, Collider, Pose};

use self::geometry::{Frame, Grid, Hull, Triangles, hull, loosen, margin};
use crate::queries::{check_finite, check_rotation};
use crate::sweep::SweepFilter;
use crate::world::{
    BodyEntry, BodyKind, PhysicsError, PhysicsWorld, from_vector, pose_revision, to_pose, to_vector,
};

/// How far into a solid [`SolidView::body_fits`] lets a body reach, so that one resting on a floor
/// or against a wall fits: 1 mm.
///
/// # Example
/// ```
/// assert_eq!(ludion_physics::FIT_SLACK, 0.001);
/// ```
pub const FIT_SLACK: f32 = 1e-3;

/// One solid collider: in [`PhysicsWorld::solids`] with world-space bounds, in a
/// [`SolidView`] with bounds relative to the view's origin.
///
/// # Example
/// ```
/// use ludion_core::time::TickRate;
/// use ludion_physics::{PhysicsWorld, QueryFilter, Solid};
///
/// let world = PhysicsWorld::new(TickRate::DEFAULT);
/// let filter = world.sweep_filter(&QueryFilter::new()).unwrap();
/// let fixed: Vec<Solid> = world.solids(&filter).into_iter().filter(|s| s.fixed).collect();
/// assert!(fixed.is_empty());
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Solid {
    /// The entity that owns the body.
    pub entity: EntityId,
    /// Whether the body is `static`.
    pub fixed: bool,
    /// The collision layers the solid is on, one bit per layer of the scene's table, its
    /// query-only layers included; bit 0 with no table.
    pub layers: u32,
    /// Minimum corner of the posed shape's box.
    pub min: [f32; 3],
    /// Maximum corner of the posed shape's box.
    pub max: [f32; 3],
    /// Changes when the collider is rebuilt or the pose in force changes.
    pub revision: u64,
    /// Whether the collider is a triangle mesh, which is its triangles only: a body wholly inside
    /// a closed one fits.
    pub hollow: bool,
}

/// One solid to put in a view, and where.
///
/// `pose` is a world-space **body** pose, translation and unit quaternion `[x, y, z, w]`; for a
/// character motor the body is the capsule's centre, not its feet. `None` takes the body's own.
///
/// # Example
/// ```
/// use ludion_core::ids::EntityId;
/// use ludion_physics::SolidPick;
///
/// let door = EntityId::new(4, 0);
/// let shut = SolidPick { entity: door, pose: None };
/// let open = SolidPick { entity: door, pose: Some(([2.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0])) };
/// assert_ne!(shut, open);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolidPick {
    /// An entity with a solid body.
    pub entity: EntityId,
    /// Where to put it instead of where it is.
    pub pose: Option<([f32; 3], [f32; 4])>,
}

/// One segment of a solid's outline at a height ([`SolidView::slice`]), in `[x, z]`.
///
/// # Example
/// ```
/// use ludion_physics::SliceSegment;
///
/// // The +z face of a box, seen from +z: `a` is on the left.
/// let side = SliceSegment {
///     a: [-1.0, 1.0],
///     b: [1.0, 1.0],
///     outward: [0.0, 1.0],
///     tilt_deg: 0.0,
///     round: false,
/// };
/// assert!(side.a[0] < side.b[0]);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliceSegment {
    /// The left end, facing the solid (looking along `-outward`).
    pub a: [f32; 2],
    /// The right end.
    pub b: [f32; 2],
    /// Horizontal unit normal out of the solid. A mesh triangle's comes from its winding.
    pub outward: [f32; 2],
    /// The face's angle from vertical in degrees, positive when its normal points up.
    pub tilt_deg: f32,
    /// Whether the face is curved: a cylinder's side, a ball or a capsule.
    pub round: bool,
}

/// The floor [`SolidView::floor_below`] found.
///
/// # Example
/// ```
/// use ludion_core::ids::EntityId;
/// use ludion_physics::SolidFloor;
///
/// let floor = SolidFloor { entity: EntityId::new(1, 0), y: 0.5, normal: [0.0, 1.0, 0.0] };
/// assert_eq!(floor.normal[1], 1.0);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolidFloor {
    /// Whose surface it is.
    pub entity: EntityId,
    /// Its height, relative to the view's origin.
    pub y: f32,
    /// Its unit normal, upward.
    pub normal: [f32; 3],
}

enum Shape<'w> {
    Hull(Hull),
    Triangles(Triangles<'w>),
}

/// One convex piece or triangle grid of a solid.
struct Part<'w> {
    /// Index into [`SolidView::solids`].
    solid: usize,
    shape: Shape<'w>,
    min: [f32; 3],
    max: [f32; 3],
}

impl Part<'_> {
    /// `min..max` cut down to this part's own box, both widened by the part's [`margin`], or
    /// `None` if they miss. The result is finite even for an unbounded query.
    fn clip(&self, min: [f32; 3], max: [f32; 3]) -> Option<([f32; 3], [f32; 3])> {
        let pad = margin(self.min, self.max);
        let low: [f32; 3] = std::array::from_fn(|i| (self.min[i] - pad).max(min[i] - pad));
        let high: [f32; 3] = std::array::from_fn(|i| (self.max[i] + pad).min(max[i] + pad));
        (0..3).all(|i| low[i] <= high[i]).then_some((low, high))
    }
}

/// Chosen solids at explicit poses, in coordinates relative to one origin, from
/// [`PhysicsWorld::solid_view`]. It borrows the world's meshes and heightfields.
///
/// A terrain's invisible edge walls are not part of it.
///
/// # Example
/// ```
/// use ludion_core::time::TickRate;
/// use ludion_physics::PhysicsWorld;
///
/// let world = PhysicsWorld::new(TickRate::DEFAULT);
/// let view = world.solid_view([100.0, 0.0, -40.0], &[]).unwrap();
/// assert!(view.solids().is_empty());
/// ```
pub struct SolidView<'w> {
    solids: Vec<Solid>,
    /// Grouped by solid, in the order of `solids`.
    parts: Vec<Part<'w>>,
    ranges: Vec<Range<usize>>,
    bvh: Bvh,
}

impl SolidView<'_> {
    /// The solids in the view, in ascending entity order.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::PhysicsWorld;
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// assert!(world.solid_view([0.0; 3], &[]).unwrap().solids().is_empty());
    /// ```
    pub fn solids(&self) -> &[Solid] {
        &self.solids
    }

    fn parts_of(&self, solid: usize) -> &[Part<'_>] {
        &self.parts[self.ranges[solid].clone()]
    }

    /// Calls `visit` with each part whose box reaches `min..max`, and that box clipped to it.
    fn near(
        &self,
        min: [f32; 3],
        max: [f32; 3],
        mut visit: impl FnMut(&Part<'_>, [f32; 3], [f32; 3]),
    ) {
        if self.parts.is_empty() {
            return;
        }
        let (low, high) = loosen(min, max);
        let aabb = Aabb::new(to_vector(low), to_vector(high));
        for id in self.bvh.intersect_aabb(&aabb) {
            let part = &self.parts[id as usize];
            if let Some((low, high)) = part.clip(min, max) {
                visit(part, low, high);
            }
        }
    }
}

/// Appends the parts of `shape` posed by `frame`.
fn push_parts<'w>(
    parts: &mut Vec<Part<'w>>,
    solid: usize,
    shape: &'w dyn ParryShape,
    frame: &Frame,
) {
    if let Some(compound) = shape.as_compound() {
        for (pose, part) in compound.shapes() {
            push_parts(parts, solid, &**part, &frame.part(pose));
        }
        return;
    }
    let grid = shape
        .as_trimesh()
        .map(Grid::Mesh)
        .or_else(|| shape.as_heightfield().map(Grid::Height));
    let (shape, (min, max)) = match grid {
        Some(grid) => {
            let triangles = Triangles {
                grid,
                frame: *frame,
            };
            (Shape::Triangles(triangles), triangles.bounds())
        }
        None => {
            let Some(hull) = hull(shape, frame) else {
                return;
            };
            let bounds = hull.bounds();
            (Shape::Hull(hull), bounds)
        }
    };
    parts.push(Part {
        solid,
        shape,
        min,
        max,
    });
}

fn refuse(entity: EntityId, why: &str) -> PhysicsError {
    PhysicsError::QueryInput(format!("entity {entity:?} {why}"))
}

impl PhysicsWorld {
    fn solid_layers(&self, entity: EntityId, collider: &Collider) -> u32 {
        let member = if self.has_layer_table() {
            collider.collision_groups().memberships.bits()
        } else {
            1
        };
        member | self.query_mask(entity)
    }

    /// The solid colliders `filter` keeps, in ascending entity order, with world-space boxes. A
    /// default filter drops sensors.
    ///
    /// Reads the state as of the last completed step, like the queries.
    ///
    /// # Example
    /// ```
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::{PhysicsWorld, QueryFilter};
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let filter = world.sweep_filter(&QueryFilter::new()).unwrap();
    /// assert!(world.solids(&filter).is_empty());
    /// ```
    pub fn solids(&self, filter: &SweepFilter) -> Vec<Solid> {
        let mut solids: Vec<Solid> = self
            .table
            .iter()
            .filter_map(|entry| {
                let collider = self.rapier.colliders.get(entry.collider)?;
                if filter.drops(self, entry.entity, collider) {
                    return None;
                }
                let pose = self.rapier.bodies.get(entry.body)?.position();
                Some(self.listed(entry, collider, pose))
            })
            .collect();
        solids.sort_by_key(|s| s.entity);
        solids
    }

    /// The entry [`solids`](Self::solids) holds for a body posed at `pose`.
    fn listed(&self, entry: &BodyEntry, collider: &Collider, pose: &Pose) -> Solid {
        let aabb = collider.shape().compute_aabb(pose);
        Solid {
            entity: entry.entity,
            fixed: entry.kind == BodyKind::Fixed,
            layers: self.solid_layers(entry.entity, collider),
            min: from_vector(aabb.mins),
            max: from_vector(aabb.maxs),
            revision: pose_revision(entry.collider, pose.translation, pose.rotation),
            hollow: collider.shape().as_trimesh().is_some(),
        }
    }

    /// The body, collider and pose `pick` names.
    fn picked(&self, pick: &SolidPick) -> Result<(&BodyEntry, &Collider, Pose), PhysicsError> {
        let refuse = |why: &str| refuse(pick.entity, why);
        let found = self.entry(pick.entity).and_then(|entry| {
            Some((
                entry,
                self.rapier.colliders.get(entry.collider)?,
                self.rapier.bodies.get(entry.body)?,
            ))
        });
        let Some((entry, collider, body)) = found else {
            return Err(refuse("has no body"));
        };
        if collider.is_sensor() {
            return Err(refuse("is a sensor, which is not solid"));
        }
        let pose = match pick.pose {
            Some((translation, rotation)) => {
                check_finite("translation", &translation)
                    .and_then(|()| check_rotation(rotation))
                    .map_err(|fault| match fault {
                        PhysicsError::QueryInput(why) => refuse(&format!("has a bad pose: {why}")),
                        other => other,
                    })?;
                to_pose(translation, rotation)
            }
            None => *body.position(),
        };
        Ok((entry, collider, pose))
    }

    /// The pose of `entity`'s body, translation and unit quaternion `[x, y, z, w]`, as of the last
    /// completed step; `None` if it has no body.
    ///
    /// # Example
    /// ```
    /// use ludion_core::ids::EntityId;
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::PhysicsWorld;
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// assert_eq!(world.solid_pose(EntityId::new(0, 0)), None);
    /// ```
    pub fn solid_pose(&self, entity: EntityId) -> Option<([f32; 3], [f32; 4])> {
        let entry = self.entry(entity)?;
        let pose = self.rapier.bodies.get(entry.body)?.position();
        let r = pose.rotation;
        Some((from_vector(pose.translation), [r.x, r.y, r.z, r.w]))
    }

    /// The entry [`solids`](Self::solids) would hold for `pick`'s body at `pick`'s pose.
    ///
    /// # Errors
    /// [`PhysicsError::QueryInput`] for what [`solid_view`](Self::solid_view) refuses in a pick.
    ///
    /// # Example
    /// ```
    /// use ludion_core::ids::EntityId;
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::{PhysicsError, PhysicsWorld, SolidPick};
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let ghost = SolidPick { entity: EntityId::new(0, 0), pose: None };
    /// assert!(matches!(world.solid_at(ghost), Err(PhysicsError::QueryInput(_))));
    /// ```
    pub fn solid_at(&self, pick: SolidPick) -> Result<Solid, PhysicsError> {
        let (entry, collider, pose) = self.picked(&pick)?;
        Ok(self.listed(entry, collider, &pose))
    }

    /// The solids `picks` name, at their poses, in coordinates relative to `origin`. Put `origin`
    /// near what you probe: no world-space vertex is ever formed, so precision does not fall with
    /// the distance from the world's origin.
    ///
    /// # Errors
    /// [`PhysicsError::QueryInput`] for a non-finite `origin`, an entity with no body, a sensor, an
    /// entity picked twice, a non-finite translation or a rotation that is not a unit quaternion.
    ///
    /// # Example
    /// ```
    /// use ludion_core::ids::EntityId;
    /// use ludion_core::time::TickRate;
    /// use ludion_physics::{PhysicsError, PhysicsWorld, SolidPick};
    ///
    /// let world = PhysicsWorld::new(TickRate::DEFAULT);
    /// let ghost = SolidPick { entity: EntityId::new(0, 0), pose: None };
    /// assert!(matches!(
    ///     world.solid_view([0.0; 3], &[ghost]),
    ///     Err(PhysicsError::QueryInput(_))
    /// ));
    /// ```
    pub fn solid_view(
        &self,
        origin: [f32; 3],
        picks: &[SolidPick],
    ) -> Result<SolidView<'_>, PhysicsError> {
        check_finite("origin", &origin)?;
        let mut picks = picks.to_vec();
        picks.sort_by_key(|p| p.entity);
        if let Some(pair) = picks.windows(2).find(|w| w[0].entity == w[1].entity) {
            return Err(refuse(pair[0].entity, "is picked twice"));
        }
        let mut solids = Vec::with_capacity(picks.len());
        let mut parts = Vec::new();
        let mut ranges = Vec::with_capacity(picks.len());
        for pick in &picks {
            let (entry, collider, pose) = self.picked(pick)?;
            let t = from_vector(pose.translation);
            let local: [f32; 3] = std::array::from_fn(|i| t[i] - origin[i]);
            let r = pose.rotation;
            let frame = Frame::new(local, [r.x, r.y, r.z, r.w]);
            let start = parts.len();
            push_parts(&mut parts, solids.len(), collider.shape(), &frame);
            let empty = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
            let (min, max) = parts[start..].iter().fold(empty, |(min, max), part| {
                (
                    std::array::from_fn(|i| f32::min(min[i], part.min[i])),
                    std::array::from_fn(|i| f32::max(max[i], part.max[i])),
                )
            });
            ranges.push(start..parts.len());
            solids.push(Solid {
                entity: pick.entity,
                fixed: entry.kind == BodyKind::Fixed,
                layers: self.solid_layers(pick.entity, collider),
                min,
                max,
                revision: pose_revision(entry.collider, pose.translation, pose.rotation),
                hollow: collider.shape().as_trimesh().is_some(),
            });
        }
        let boxes: Vec<Aabb> = parts
            .iter()
            .map(|p| Aabb::new(to_vector(p.min), to_vector(p.max)))
            .collect();
        Ok(SolidView {
            solids,
            parts,
            ranges,
            bvh: Bvh::from_leaves(BvhBuildStrategy::default(), &boxes),
        })
    }
}
