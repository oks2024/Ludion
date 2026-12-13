//! The `Parent` hierarchy as the motors' queries see it: a character motor looks through every
//! collider below it.

use ludion_core::ids::EntityId;
use ludion_ecs::{Parent, ReadColumn, World, is_presentation};
use rapier3d::prelude::Collider;

use crate::motor::CharacterMotor;
use crate::sweep::SweepFilter;
use crate::world::{PhysicsWorld, owned_by};

/// The most `Parent` links followed from a candidate; a longer chain is a cycle. Matches
/// `MAX_HIERARCHY_DEPTH` in `ludion-engine`, which this crate cannot see.
pub(crate) const MAX_ANCESTORS: usize = 64;

/// `entity` and every live ancestor of it, nearest first; stops at a root, a dead or presentation
/// parent, or [`MAX_ANCESTORS`] links.
pub(crate) fn lineage(world: &World, entity: EntityId) -> impl Iterator<Item = EntityId> + '_ {
    let mut next = Some(entity);
    let mut links = 0;
    std::iter::from_fn(move || {
        let current = next?;
        next = if links < MAX_ANCESTORS {
            links += 1;
            world
                .get_unrecorded::<Parent>(current)
                .ok()
                .flatten()
                .map(|parent| parent.0)
                // A presentation id is rejected before any lookup on it: the sim queues `L0028`.
                .filter(|parent| !is_presentation(*parent) && world.is_alive(*parent))
        } else {
            None
        };
        Some(current)
    })
}

/// The last of `entity`'s ancestors with a `CharacterMotor`, within the [`lineage`] bounds; `None`
/// for a root. The columns are resolved by the caller, once for all the bodies of a pass.
pub(crate) fn outermost_motor(
    parents: &ReadColumn<'_, Parent>,
    motors: &ReadColumn<'_, CharacterMotor>,
    entity: EntityId,
) -> Option<EntityId> {
    let mut at = entity;
    let mut outermost = None;
    for _ in 0..MAX_ANCESTORS {
        let Some(parent) = parents.get(at) else {
            break;
        };
        at = parent.0;
        if is_presentation(at) {
            break;
        }
        if motors.get(at).is_some() {
            outermost = Some(at);
        }
    }
    outermost
}

/// What a query skips.
pub(crate) trait QuerySieve {
    /// Whether the query skips `entity`'s `collider` ([`SweepFilter::drops`]).
    fn drops(&self, physics: &PhysicsWorld, entity: EntityId, collider: &Collider) -> bool;

    /// Whether the query skips `candidate` for where it hangs, whatever [`drops`](Self::drops)
    /// says. Asked once per candidate: by the gather, or by a query the gather does not cover.
    fn looks_through(&self, _candidate: EntityId, _collider: &Collider) -> bool {
        false
    }
}

impl QuerySieve for SweepFilter {
    fn drops(&self, physics: &PhysicsWorld, entity: EntityId, collider: &Collider) -> bool {
        SweepFilter::drops(self, physics, entity, collider)
    }
}

/// A character motor's filter: `base`, and every collider below `motor` looked through.
#[derive(Clone, Copy)]
pub(crate) struct MotorFilter<'a> {
    pub base: SweepFilter,
    pub world: &'a World,
    pub motor: EntityId,
    /// Resolved by the caller, once for all the motors of a batch.
    pub parents: &'a ReadColumn<'a, Parent>,
}

impl QuerySieve for MotorFilter<'_> {
    fn drops(&self, physics: &PhysicsWorld, entity: EntityId, collider: &Collider) -> bool {
        self.base.drops(physics, entity, collider)
    }

    /// Read live, so a child reparented away blocks from the next call. A despawned collider has
    /// no `Parent` left: the owner the last write recorded in it answers, so only a child of this
    /// motor is looked through and anything else despawned blocks until the next write.
    fn looks_through(&self, candidate: EntityId, collider: &Collider) -> bool {
        let mut at = candidate;
        for link in 0..MAX_ANCESTORS {
            let Some(parent) = self.parents.get(at) else {
                // The ownership bits first: they are already loaded, and rule out almost all.
                return link == 0
                    && owned_by(collider.user_data, self.motor)
                    && !self.world.is_alive(candidate);
            };
            if is_presentation(parent.0) {
                return false;
            }
            if parent.0 == self.motor {
                return true;
            }
            at = parent.0;
        }
        false
    }
}
