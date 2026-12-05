//! Attack places: [`attack_places_step`] decides, for every target with [`AttackPlaces`], which of
//! the [`Attacker`]s naming it attack now, which wait on a place of its ring, and which are refused.
//!
//! **Intent is a component.** An attacker claims by setting `Attacker.target`, releases by clearing
//! it or removing the component, and switches by writing another id. All state lives on the
//! attacker and the step scans it, so a despawned holder frees its place with nothing to clean up.
//!
//! **Rules,** per target in ascending id, with `n = ring.count` and the effective limit
//! `L = min(limit, n)`. Place `i` is the point `radius` metres from the target at angle
//! `TAU * i / n` from +X toward +Z, at the target's height.
//! 1. *Normalize.* An attacker new to this target (its `holding` names another or none) starts
//!    `refused` at `since = now`. A held place past `n`, or already held by a lower id, is lost: the
//!    attacker is `refused` at `since = now`.
//! 2. *Seat.* Refused attackers, by `(since, id)`, each take the free place nearest their bearing
//!    from the target (the largest dot product; ties to the lower index, so an attacker standing on
//!    the target takes the lowest free place) and wait there, keeping `since`. A held place never
//!    moves while the attacker keeps its target, however it walks.
//! 3. *Demote.* While more than `L` attack, the latest admitted (largest `(since, id)`) waits again
//!    at `since = now`, keeping its place.
//! 4. *Promote.* While fewer than `L` attack, the waiter with the smallest `(since, id)` attacks at
//!    `since = now`.
//!
//! Holders get `point`, the world point of their place; refused attackers get none. An attacker
//! whose target is gone, absent, or carries no `AttackPlaces` (`L4130`, once) is reset to idle,
//! as are the attackers of a target with no pose (`L4131`, once).
//!
//! **Scheduling.** A game registers the components with [`register`] and schedules
//! `… movers → attack_places_step → ai_levels_step → ai_tick::<M> → nav_steer`. Minds read this
//! tick's results and may set a nav goal to `point`, which steers the same tick; an intent a mind
//! writes resolves on the next tick. A held frame (no gameplay advance) leaves everything as is.
//!
//! **Determinism.** Serial, every list sorted by entity id or `(since, id)`, `f32` add and multiply
//! for the bearing, `ludion_core::math` for the ring's trigonometry. The only hashed writes are to
//! `Attacker`, each made only when the value changes.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::{cos, sin};
use ludion_ecs::{Registry, SystemCtx, World};

use crate::components::{AttackPlaces, AttackState, Attacker, register_attack_places_components};
use crate::diagnostics::{is_latched, report};
use crate::hierarchy::world_transform;

/// Registers the attack place components ([`AttackPlaces`], [`Attacker`]) for
/// [`EngineBuilder::components`]. Opt-in, so no other game's registration order or world hash
/// moves.
///
/// ```
/// let mut registry = ludion_ecs::Registry::new();
/// ludion_engine::attack_places::register(&mut registry).unwrap();
/// assert!(registry.get("AttackPlaces").is_some());
/// ```
///
/// [`EngineBuilder::components`]: crate::EngineBuilder::components
pub fn register(registry: &mut Registry) -> Result<(), Diagnostic> {
    register_attack_places_components(registry)
}

/// One attacker's working state while its target is resolved.
struct Slot {
    id: EntityId,
    state: AttackState,
    place: Option<u32>,
    since: u64,
}

impl Slot {
    fn key(&self) -> (u64, EntityId) {
        (self.since, self.id)
    }

    fn refuse(&mut self, now: u64) {
        self.state = AttackState::Refused;
        self.place = None;
        self.since = now;
    }
}

/// Resolves every [`Attacker`] against its target's [`AttackPlaces`]; a no-op on a held frame.
pub fn attack_places_step(world: &mut World, ctx: &SystemCtx) {
    if !ctx.game_advanced() {
        return;
    }
    let now = ctx.game_time.ticks();
    let mut attackers: Vec<EntityId> = world
        .query_ids::<(&Attacker,)>()
        .map(|(id, _)| id)
        .collect();
    attackers.sort();

    let mut claims: Vec<(EntityId, EntityId)> = Vec::new();
    for attacker in attackers {
        let Some(target) = world.component::<Attacker>(attacker).and_then(|a| a.target) else {
            write(world, attacker, idle(None));
            continue;
        };
        let alive = world.is_alive(target);
        if alive && world.has::<AttackPlaces>(target) {
            claims.push((target, attacker));
            continue;
        }
        if alive {
            report_missing_places(world, attacker, target);
        }
        write(world, attacker, idle(Some(target)));
    }
    claims.sort();

    for group in claims.chunk_by(|a, b| a.0 == b.0) {
        let target = group[0].0;
        let members: Vec<EntityId> = group.iter().map(|&(_, id)| id).collect();
        resolve(world, target, &members, now);
    }
}

/// Seats, demotes and promotes the `members` (ascending ids) of one target.
fn resolve(world: &mut World, target: EntityId, members: &[EntityId], now: u64) {
    let Some(places) = world.component::<AttackPlaces>(target).cloned() else {
        return;
    };
    let Some(centre) = world_transform(world, target).map(|pose| pose.trs.translation) else {
        report_no_pose(world, target);
        for &id in members {
            write(world, id, idle(Some(target)));
        }
        return;
    };
    let n = places.ring.count;
    let limit = places.limit.min(n) as usize;
    let tau = core::f32::consts::TAU;
    let bearings: Vec<(f32, f32)> = (0..n)
        .map(|i| {
            let theta = tau * i as f32 / n as f32;
            (cos(theta), sin(theta))
        })
        .collect();

    let mut taken = vec![false; n as usize];
    let mut slots: Vec<Slot> = Vec::with_capacity(members.len());
    for &id in members {
        let Some(current) = world.component::<Attacker>(id) else {
            continue;
        };
        let mut slot = Slot {
            id,
            state: current.state,
            place: current.place,
            since: current.since,
        };
        if current.holding != Some(target) {
            slot.refuse(now);
        } else {
            match (slot.state, slot.place) {
                (AttackState::Attacking | AttackState::Waiting, Some(p))
                    if p < n && !taken[p as usize] =>
                {
                    taken[p as usize] = true;
                }
                (AttackState::Refused, _) => slot.place = None,
                _ => slot.refuse(now),
            }
        }
        slots.push(slot);
    }

    let mut refused: Vec<usize> = (0..slots.len())
        .filter(|&s| slots[s].state == AttackState::Refused)
        .collect();
    refused.sort_by_key(|&s| slots[s].key());
    let mut free = taken.iter().filter(|&&t| !t).count();
    for s in refused {
        if free == 0 {
            break;
        }
        let at = world_transform(world, slots[s].id).map_or(centre, |pose| pose.trs.translation);
        let (dx, dz) = (at[0] - centre[0], at[2] - centre[2]);
        let mut best: Option<(u32, f32)> = None;
        for (i, &(c, sn)) in bearings.iter().enumerate() {
            if taken[i] {
                continue;
            }
            let score = dx * c + dz * sn;
            if best.is_none_or(|(_, b)| score > b) {
                best = Some((i as u32, score));
            }
        }
        if let Some((i, _)) = best {
            taken[i as usize] = true;
            free -= 1;
            slots[s].state = AttackState::Waiting;
            slots[s].place = Some(i);
        }
    }

    let count = |slots: &[Slot], state| slots.iter().filter(|s| s.state == state).count();
    while count(&slots, AttackState::Attacking) > limit {
        let Some(latest) = slots
            .iter_mut()
            .filter(|s| s.state == AttackState::Attacking)
            .max_by_key(|s| s.key())
        else {
            break;
        };
        latest.state = AttackState::Waiting;
        latest.since = now;
    }
    while count(&slots, AttackState::Attacking) < limit {
        let Some(earliest) = slots
            .iter_mut()
            .filter(|s| s.state == AttackState::Waiting)
            .min_by_key(|s| s.key())
        else {
            break;
        };
        earliest.state = AttackState::Attacking;
        earliest.since = now;
    }

    let radius = places.ring.radius;
    for slot in slots {
        let point = slot.place.map(|p| {
            let (c, sn) = bearings[p as usize];
            [centre[0] + radius * c, centre[1], centre[2] + radius * sn]
        });
        write(
            world,
            slot.id,
            Attacker {
                target: Some(target),
                state: slot.state,
                place: slot.place,
                point,
                holding: Some(target),
                since: slot.since,
            },
        );
    }
}

/// The idle runtime state for an attacker whose intent is `target`.
fn idle(target: Option<EntityId>) -> Attacker {
    Attacker {
        target,
        ..Attacker::default()
    }
}

/// Writes `next` to `id`'s [`Attacker`] when it differs from the stored value.
fn write(world: &mut World, id: EntityId, next: Attacker) {
    if world.component::<Attacker>(id).is_some_and(|a| *a != next)
        && let Some(attacker) = world.component_mut::<Attacker>(id)
    {
        *attacker = next;
    }
}

/// `L4130`, once: an attacker names a live entity without `AttackPlaces`.
fn report_missing_places(world: &mut World, attacker: EntityId, target: EntityId) {
    if is_latched(
        world,
        code::ATTACK_TARGET_MISSING_PLACES,
        "attack_places_step",
    ) {
        return;
    }
    let named = crate::scene_physics::entity_label(world, attacker);
    let target = crate::scene_physics::entity_label(world, target);
    report(
        world,
        code::ATTACK_TARGET_MISSING_PLACES,
        "attack_places_step",
        format!(
            "{named}'s `Attacker` names {target}, which has no `AttackPlaces`; the attacker stays \
             idle: give {target} an `AttackPlaces`, or point the attacker at a target that has one"
        ),
    );
}

/// `L4131`, once: a target with `AttackPlaces` has no pose to place its ring around.
fn report_no_pose(world: &mut World, target: EntityId) {
    if is_latched(world, code::ATTACK_TARGET_NO_POSE, "attack_places_step") {
        return;
    }
    let target = crate::scene_physics::entity_label(world, target);
    report(
        world,
        code::ATTACK_TARGET_NO_POSE,
        "attack_places_step",
        format!(
            "{target} has `AttackPlaces` but no pose, so its ring has no centre; its attackers stay \
             idle until it has one: give {target} a `Transform`, or remove its `AttackPlaces`"
        ),
    );
}
