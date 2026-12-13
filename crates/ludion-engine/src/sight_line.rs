//! The line-of-sight ray test shared by perception and the cover queries: rays grouped by the set
//! of layers that block them, one batched first hit per group.

use std::collections::BTreeMap;

use ludion_core::ids::EntityId;
use ludion_physics::{LayerSet, PhysicsWorld, QueryFilter, Sweep};

/// How one line-of-sight ray ended: clear, or stopped by an entity (`None` when the filter could
/// not be built, which is treated as blocked).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cast {
    Clear,
    Blocked(Option<EntityId>),
}

/// One ray from an eye to a point.
pub(crate) struct SightRay {
    pub(crate) from: [f32; 3],
    pub(crate) to: [f32; 3],
    /// The layers that block it, as [`blockers`] returns them; never empty.
    pub(crate) layers: Vec<String>,
    /// The entity the eye may sit inside: a hit on it is not a blocker.
    pub(crate) owner: Option<EntityId>,
    /// The entity being looked at, never a blocker.
    pub(crate) target: Option<EntityId>,
}

/// The layers that block a point: `blocked_by` less `see_through` when the point is within
/// `max_range` of the eye, sorted and deduplicated. An empty result means nothing blocks the point.
pub(crate) fn blockers(
    blocked_by: &[String],
    see_through: &[String],
    distance: f32,
    max_range: f32,
) -> Vec<String> {
    let strip = max_range > 0.0 && distance <= max_range;
    let mut set: Vec<String> = blocked_by
        .iter()
        .filter(|name| !(strip && see_through.contains(name)))
        .cloned()
        .collect();
    set.sort();
    set.dedup();
    set
}

/// Casts every ray. Returns the outcomes in input order and the number of rays cast, a re-cast
/// after a hit on the `owner` included. Without a physics world every ray is clear.
pub(crate) fn cast(physics: Option<&PhysicsWorld>, rays: &[SightRay]) -> (Vec<Cast>, u32) {
    let mut groups: BTreeMap<&[String], Vec<usize>> = BTreeMap::new();
    for (at, ray) in rays.iter().enumerate() {
        groups.entry(&ray.layers).or_default().push(at);
    }
    let mut outcomes = vec![Cast::Clear; rays.len()];
    let mut cast_count = 0u32;
    let Some(physics) = physics else {
        return (outcomes, cast_count);
    };
    let sweep = |ray: &SightRay| {
        let direction = std::array::from_fn(|i| ray.to[i] - ray.from[i]);
        let sweep = Sweep::new(ray.from, direction, 0.0);
        match ray.target {
            Some(target) => sweep.excluding(target),
            None => sweep,
        }
    };
    for (set, members) in &groups {
        let layers = LayerSet::from(set.to_vec());
        let Ok(filter) = physics.sweep_filter(&QueryFilter::new().include_set(&layers)) else {
            for &at in members {
                outcomes[at] = Cast::Blocked(None);
            }
            continue;
        };
        let sweeps: Vec<Sweep> = members.iter().map(|&at| sweep(&rays[at])).collect();
        let mut hits = vec![None; sweeps.len()];
        physics.first_hits(&sweeps, &filter, &mut hits);
        cast_count += sweeps.len() as u32;
        for ((&at, sweep), hit) in members.iter().zip(&sweeps).zip(hits) {
            let ray = &rays[at];
            // The eye inside the owner's own blocking collider is not a blocker.
            let hit = match hit {
                Some(h) if Some(h.entity) == ray.owner => {
                    cast_count += 1;
                    let skip: Vec<EntityId> =
                        [ray.owner, ray.target].into_iter().flatten().collect();
                    physics.first_hit_skipping(sweep, &filter, &skip)
                }
                other => other,
            };
            outcomes[at] = hit.map_or(Cast::Clear, |h| Cast::Blocked(Some(h.entity)));
        }
    }
    (outcomes, cast_count)
}
