//! Who holds which spot: [`resolve`] turns every [`CoverHolder`]'s `want` into `held`, `refused`
//! or `lost`, following each hold's anchor through the places of this tick.
//!
//! The rules, per tick: a hold that goes on is matched to the place where its holder stands;
//! those are accepted by `(since, entity)`, then the new claims by entity. Nothing accepted
//! conflicts with anything accepted before it.

use ludion_components::{CoverHoldReason, CoverHoldState, CoverHolder, CoverSpot};
use ludion_core::codes::code;
use ludion_core::ids::EntityId;
use ludion_core::math::{cos, sqrt};
use ludion_cover::Place;
use ludion_ecs::{SystemCtx, World};
use ludion_physics::{PhysicsWorld, SolidPick};

use crate::cover::{Cover, CoverLost, length, nearest_along};
use crate::cover_rest::Movers;
use crate::cover_source::CoverConfig;
use crate::diagnostics::{is_latched, report};

/// How much farther than `hold_drift` the places are looked for, so rounding drops nothing.
const SEARCH_PAD: f32 = 1.0;

/// A hold that wants to stand this tick.
struct Ask {
    entity: EntityId,
    spot: CoverSpot,
    since: u64,
    /// Claimed this tick, so it gives way to every hold that goes on.
    new: bool,
}

/// Which of `asks` are held: those that go on by `(since, entity)`, then the new claims by entity,
/// each unless one already accepted is on the same place and closer than `spacing` along it.
fn accept(asks: &[Ask], spacing: f32) -> Vec<bool> {
    let mut order: Vec<usize> = (0..asks.len()).collect();
    order.sort_unstable_by_key(|&i| (asks[i].new, asks[i].since, asks[i].entity));
    let mut accepted = vec![false; asks.len()];
    let mut taken: Vec<CoverSpot> = Vec::new();
    for i in order {
        let spot = asks[i].spot;
        if !taken.iter().any(|other| conflicts(*other, spot, spacing)) {
            accepted[i] = true;
            taken.push(spot);
        }
    }
    accepted
}

/// Whether two spots are too close for two bodies.
pub(crate) fn conflicts(a: CoverSpot, b: CoverSpot, spacing: f32) -> bool {
    a.place == b.place && (a.along - b.along).abs() < spacing
}

/// Whether two wants are one. By bits, so that a want with a NaN is still itself.
fn same(a: Option<CoverSpot>, b: Option<CoverSpot>) -> bool {
    let bits = |spot: Option<CoverSpot>| spot.map(|s| (s.place, s.along.to_bits()));
    bits(a) == bits(b)
}

/// What the continuing hold of one holder was, as its last tick left it.
struct Anchor {
    spot: CoverSpot,
    point: [f32; 3],
    origin: [f32; 3],
    facing: [f32; 2],
}

/// The anchor of a hold that goes on: held, and still wanting what it claimed or where it is.
fn anchor(holder: &CoverHolder) -> Option<Anchor> {
    let wanted = same(holder.want, holder.claimed) || same(holder.want, holder.spot);
    if holder.state != CoverHoldState::Held || !wanted {
        return None;
    }
    Some(Anchor {
        spot: holder.spot?,
        point: holder.point?,
        origin: holder.origin?,
        facing: holder.facing?,
    })
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d: [f32; 3] = std::array::from_fn(|i| a[i] - b[i]);
    sqrt(d.iter().map(|v| v * v).sum())
}

/// The place where the holder of `anchor` stands now, and the spot and point on it: the nearest to
/// its point, of those facing as the claimed place did and within `hold_drift`, ties to the lower
/// id. A place that is as it was keeps the spot and point to the bit.
fn matched<'a>(
    cover: &'a Cover,
    anchor: &Anchor,
    config: &CoverConfig,
) -> Option<(&'a Place, f32, [f32; 3])> {
    let reach = config.hold_drift + SEARCH_PAD;
    let cos_min = cos(config.join_angle_deg.to_radians());
    let mut best: Option<(f32, &Place, f32, [f32; 3])> = None;
    for place in cover.places_in(
        anchor.point.map(|v| v - reach),
        anchor.point.map(|v| v + reach),
    ) {
        let unchanged = place.id == anchor.spot.place
            && place.facing == anchor.facing
            && place.at(anchor.spot.along) == anchor.point;
        let (along, at) = if unchanged {
            (anchor.spot.along, anchor.point)
        } else {
            let dot = anchor.facing[0] * place.facing[0] + anchor.facing[1] * place.facing[1];
            if dot < cos_min {
                continue;
            }
            let along = nearest_along(place, anchor.point);
            (along, place.at(along))
        };
        let far = distance(at, anchor.point);
        if far <= config.hold_drift
            && best.is_none_or(|(d, other, ..)| (far, place.id) < (d, other.id))
        {
            best = Some((far, place, along, at));
        }
    }
    best.map(|(_, place, along, at)| (place, along, at))
}

/// Why no place is at the anchor of a hold that came from `sources`: the first of these that holds
/// for any of them. Read from the world as it is, so that a restored world says the same.
fn source_reason(
    world: &World,
    cover: &Cover,
    movers: &Movers,
    sources: &[EntityId],
) -> CoverHoldReason {
    let moving = |entity: &EntityId| {
        movers.all.binary_search(entity).is_ok()
            && movers
                .settled
                .binary_search_by_key(entity, |&(e, _)| e)
                .is_err()
    };
    if sources.iter().any(moving) {
        return CoverHoldReason::Moving;
    }
    let physics = world.resource::<PhysicsWorld>();
    let removed = |&entity: &EntityId| {
        !world.is_alive(entity)
            || physics
                .is_none_or(|physics| physics.solid_at(SolidPick { entity, pose: None }).is_err())
    };
    if sources.iter().any(removed) {
        return CoverHoldReason::Removed;
    }
    if sources.iter().any(|&entity| !cover.on_a_layer(entity)) {
        return CoverHoldReason::Layers;
    }
    CoverHoldReason::Changed
}

/// The state of a claim that was refused or lost at `now`.
fn ended(
    want: Option<CoverSpot>,
    state: CoverHoldState,
    reason: CoverHoldReason,
    now: u64,
) -> CoverHolder {
    CoverHolder {
        want,
        state,
        reason: Some(reason),
        claimed: want,
        since: now,
        ..CoverHolder::default()
    }
}

/// Resolves every [`CoverHolder`] against the places of this tick and writes those that changed;
/// returns the holds lost, by ascending entity.
pub(crate) fn resolve(
    world: &mut World,
    ctx: &SystemCtx,
    cover: &Cover,
    movers: &Movers,
) -> Vec<CoverLost> {
    let now = ctx.game_time.ticks();
    let config = cover.config();
    let mut holders: Vec<EntityId> = world
        .query_ids::<(&CoverHolder,)>()
        .map(|(entity, _)| entity)
        .collect();
    holders.sort_unstable();

    let mut writes: Vec<(EntityId, CoverHolder)> = Vec::new();
    let mut lost: Vec<CoverLost> = Vec::new();
    // Each with what its holder becomes if accepted, and the spot it held before.
    let mut asks: Vec<Ask> = Vec::new();
    let mut becomes: Vec<(CoverHolder, Option<CoverSpot>)> = Vec::new();
    let mut invalid = None;
    for entity in holders {
        let Some(holder) = world.component::<CoverHolder>(entity) else {
            continue;
        };
        let Some(want) = holder.want else {
            writes.push((entity, CoverHolder::default()));
            continue;
        };
        if let Some(anchor) = anchor(holder) {
            // A game that copied the spot back into `want` claims that from here on.
            let claimed = holder.want;
            let Some((place, along, point)) = matched(cover, &anchor, config) else {
                let reason = source_reason(world, cover, movers, &holder.sources);
                writes.push((entity, ended(claimed, CoverHoldState::Lost, reason, now)));
                lost.push(CoverLost {
                    entity,
                    spot: anchor.spot,
                    reason,
                });
                continue;
            };
            if distance(point, anchor.origin) > config.hold_drift {
                let reason = CoverHoldReason::Drift;
                writes.push((entity, ended(claimed, CoverHoldState::Lost, reason, now)));
                lost.push(CoverLost {
                    entity,
                    spot: anchor.spot,
                    reason,
                });
                continue;
            }
            let spot = CoverSpot {
                place: place.id,
                along,
            };
            asks.push(Ask {
                entity,
                spot,
                since: holder.since,
                new: false,
            });
            let next = CoverHolder {
                spot: Some(spot),
                point: Some(point),
                sources: place.sources.clone(),
                claimed,
                ..holder.clone()
            };
            becomes.push((next, Some(anchor.spot)));
            continue;
        }
        let ended_already = matches!(holder.state, CoverHoldState::Refused | CoverHoldState::Lost);
        if ended_already && same(holder.want, holder.claimed) {
            continue;
        }
        let refused = |reason| ended(Some(want), CoverHoldState::Refused, reason, now);
        if !want.along.is_finite() {
            invalid.get_or_insert((entity, want.along));
            writes.push((entity, refused(CoverHoldReason::Invalid)));
            continue;
        }
        let Some(place) = cover.place(want.place) else {
            writes.push((entity, refused(CoverHoldReason::UnknownPlace)));
            continue;
        };
        let along = want.along.clamp(0.0, length(place));
        let spot = CoverSpot {
            place: place.id,
            along,
        };
        let point = place.at(along);
        asks.push(Ask {
            entity,
            spot,
            since: now,
            new: true,
        });
        let next = CoverHolder {
            want: Some(want),
            state: CoverHoldState::Held,
            reason: None,
            spot: Some(spot),
            point: Some(point),
            origin: Some(point),
            facing: Some(place.facing),
            sources: place.sources.clone(),
            claimed: Some(want),
            since: now,
        };
        becomes.push((next, None));
    }

    let accepted = accept(&asks, config.spot_spacing);
    for ((ask, (next, before)), held) in asks.iter().zip(becomes).zip(accepted) {
        let next = match (held, before) {
            (true, _) => next,
            (false, Some(spot)) => {
                let reason = CoverHoldReason::Conflict;
                lost.push(CoverLost {
                    entity: ask.entity,
                    spot,
                    reason,
                });
                ended(next.claimed, CoverHoldState::Lost, reason, now)
            }
            (false, None) => ended(
                next.claimed,
                CoverHoldState::Refused,
                CoverHoldReason::Taken,
                now,
            ),
        };
        writes.push((ask.entity, next));
    }

    for (entity, next) in writes {
        if world
            .component::<CoverHolder>(entity)
            .is_some_and(|holder| *holder != next)
            && let Some(holder) = world.component_mut::<CoverHolder>(entity)
        {
            *holder = next;
        }
    }
    if let Some((entity, along)) = invalid {
        report_invalid(world, entity, along);
    }
    lost.sort_unstable_by_key(|loss| loss.entity);
    lost
}

/// `L4154`, once: a holder wants a spot at no distance.
fn report_invalid(world: &mut World, entity: EntityId, along: f32) {
    if is_latched(world, code::COVER_HOLDER_INVALID, "cover_update") {
        return;
    }
    let holder = crate::scene_physics::entity_label(world, entity);
    report(
        world,
        code::COVER_HOLDER_INVALID,
        "cover_update",
        format!(
            "the holder {holder} wants along = {along}, not a distance, so the claim is refused; \
             write a finite number of metres to `CoverHolder.want`"
        ),
    );
}

#[cfg(test)]
mod tests {
    use ludion_ecs::World;

    use super::*;

    fn ids(count: usize) -> Vec<EntityId> {
        let mut world = World::new();
        (0..count).map(|_| world.spawn()).collect()
    }

    fn ask(entity: EntityId, place: u64, along: f32, since: u64, new: bool) -> Ask {
        Ask {
            entity,
            spot: CoverSpot { place, along },
            since,
            new,
        }
    }

    #[test]
    fn the_earlier_claim_wins_then_the_lower_entity() {
        let id = ids(2);
        let asks = [ask(id[0], 1, 0.0, 5, false), ask(id[1], 1, 0.0, 4, false)];
        assert_eq!(accept(&asks, 0.8), [false, true]);
        let asks = [ask(id[1], 1, 0.0, 4, false), ask(id[0], 1, 0.0, 4, false)];
        assert_eq!(accept(&asks, 0.8), [false, true]);
    }

    #[test]
    fn a_new_claim_gives_way_to_a_hold_that_goes_on() {
        let id = ids(2);
        // Even one whose `since` is later than now.
        let asks = [ask(id[0], 1, 0.0, 4, true), ask(id[1], 1, 0.0, 9, false)];
        assert_eq!(accept(&asks, 0.8), [false, true]);
        let asks = [ask(id[1], 1, 0.0, 4, true), ask(id[0], 1, 0.0, 4, true)];
        assert_eq!(accept(&asks, 0.8), [false, true]);
    }

    #[test]
    fn only_spots_closer_than_the_spacing_on_one_place_conflict() {
        let id = ids(3);
        let asks = [
            ask(id[0], 1, 1.0, 1, false),
            ask(id[1], 1, 1.75, 1, false),
            ask(id[2], 2, 1.0, 1, false),
        ];
        assert_eq!(accept(&asks, 0.75), [true, true, true]);
        assert_eq!(accept(&asks, 0.76), [true, false, true]);
    }

    #[test]
    fn a_hold_that_is_not_accepted_takes_no_room() {
        let id = ids(3);
        let asks = [
            ask(id[0], 1, 0.0, 1, false),
            ask(id[1], 1, 0.5, 1, false),
            ask(id[2], 1, 1.0, 1, false),
        ];
        assert_eq!(accept(&asks, 0.8), [true, false, true]);
    }
}
