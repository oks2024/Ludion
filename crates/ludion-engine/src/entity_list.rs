//! The frame's live-entity list and the walks extract makes over it.
//!
//! `extract` builds one ascending-by-slot list (simulation entities, then presentation ones) and
//! every per-entity walk reads it. A walk that looks for a component asks the list for that
//! component's carriers ([`EntityList::with`]) rather than probing every entity, so its cost follows
//! the carriers, not the scene. Each walk adds the entities it yields to a counter — the number
//! `WalkCounts::entities_walked` reports.

use std::any::TypeId;
use std::ops::Deref;
use std::sync::atomic::{AtomicU32, Ordering};

use ludion_core::ids::EntityId;
use ludion_ecs::World;

pub(crate) struct EntityList {
    ids: Vec<EntityId>,
    walked: AtomicU32,
}

impl EntityList {
    /// Every live entity of `world`, ascending by slot (presentation slots sit above the sim's).
    pub(crate) fn of(world: &World) -> Self {
        Self {
            ids: listed(world.entities().chain(world.presentation_entities())),
            walked: AtomicU32::new(0),
        }
    }

    /// The simulation's entities alone, ascending.
    pub(crate) fn sim(world: &World) -> Self {
        Self {
            ids: listed(world.entities()),
            walked: AtomicU32::new(0),
        }
    }

    /// The carriers of `T` alone, simulation and presentation: [`with`](Self::with) finds the same
    /// ones through it as through [`of`](Self::of), without listing the world.
    pub(crate) fn carriers<T: 'static>(world: &World) -> Self {
        Self::carriers_any(world, &[TypeId::of::<T>()])
    }

    /// [`carriers`](Self::carriers) of any of `types`.
    pub(crate) fn carriers_any(world: &World, types: &[TypeId]) -> Self {
        let slots = slots_with_any(world, types);
        let mut ids: Vec<EntityId> = slots
            .iter()
            .filter_map(|&slot| world.live_id_at(slot))
            .collect();
        if ids.len() < slots.len() {
            let last = slots.last().copied().unwrap_or_default();
            ids.extend(
                world
                    .presentation_entities()
                    .take_while(|id| id.index() <= last)
                    .filter(|id| slots.binary_search(&id.index()).is_ok()),
            );
        }
        Self {
            ids,
            walked: AtomicU32::new(0),
        }
    }

    /// No entities: a walk over it finds nothing.
    pub(crate) fn empty() -> Self {
        Self {
            ids: Vec::new(),
            walked: AtomicU32::new(0),
        }
    }

    /// Entities the counted walks have yielded so far.
    pub(crate) fn walked(&self) -> u32 {
        self.walked.load(Ordering::Relaxed)
    }

    fn count(&self, visited: usize) {
        self.walked.fetch_add(visited as u32, Ordering::Relaxed);
    }

    fn resolve(&self, slot: u32) -> Option<(usize, EntityId)> {
        let position = self.ids.binary_search_by_key(&slot, |id| id.index()).ok()?;
        Some((position, self.ids[position]))
    }

    /// The carriers of `T`, ascending, with each one's position in the list (the scene index a
    /// pointer or texture site names).
    pub(crate) fn with<'a, T: 'static>(
        &'a self,
        world: &'a World,
    ) -> impl Iterator<Item = (usize, EntityId)> + 'a {
        world
            .entity_indices_with(TypeId::of::<T>())
            .filter_map(|slot| self.resolve(slot))
            .inspect(|_| self.count(1))
    }

    /// The carriers of any of `types`: the ascending union, each entity once.
    pub(crate) fn with_any(&self, world: &World, types: &[TypeId]) -> Vec<(usize, EntityId)> {
        self.with_any_except(world, types, &[])
    }

    /// [`with_any`](Self::with_any) minus `except` (ascending): an excepted entity is resolved,
    /// then neither yielded nor counted. Every `except` entry must be live: runs of them are
    /// skipped by slot alone.
    pub(crate) fn with_any_except(
        &self,
        world: &World,
        types: &[TypeId],
        except: &[EntityId],
    ) -> Vec<(usize, EntityId)> {
        let out = self.union_except(world, types, except);
        self.count(out.len());
        out
    }

    /// The ascending union of `places_mesh`'s carriers (minus `except`) and `others`' carriers,
    /// each entity once, flagged `true` when it came from `places_mesh`. An excepted entity that carries
    /// one of `others` is still yielded, flagged `false`. Counted once, by the merged length.
    /// Every `except` entry must be live, as for [`with_any_except`](Self::with_any_except).
    pub(crate) fn with_any_split(
        &self,
        world: &World,
        places_mesh: &[TypeId],
        except: &[EntityId],
        others: &[TypeId],
    ) -> Vec<(usize, EntityId, bool)> {
        let first = self.union_except(world, places_mesh, except);
        let rest = self.union_except(world, others, &[]);
        let mut out = Vec::with_capacity(first.len() + rest.len());
        let (mut a, mut b) = (first.into_iter().peekable(), rest.into_iter().peekable());
        loop {
            let next = match (a.peek(), b.peek()) {
                (Some(&(_, x)), Some(&(_, y))) => x.index().cmp(&y.index()),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => break,
            };
            match next {
                std::cmp::Ordering::Less => {
                    let (position, id) = a.next().expect("peeked");
                    out.push((position, id, true));
                }
                std::cmp::Ordering::Greater => {
                    let (position, id) = b.next().expect("peeked");
                    out.push((position, id, false));
                }
                std::cmp::Ordering::Equal => {
                    let (position, id) = a.next().expect("peeked");
                    b.next();
                    out.push((position, id, true));
                }
            }
        }
        self.count(out.len());
        out
    }

    fn union_except(
        &self,
        world: &World,
        types: &[TypeId],
        except: &[EntityId],
    ) -> Vec<(usize, EntityId)> {
        // The slots ascend and so do the list's ids and `except`, so forward cursors resolve every
        // slot. A run that is consecutive integers in both slot lists is excepted as a whole and is
        // jumped, so held entities cost next to nothing.
        let slots = slots_with_any(world, types);
        let mut out = Vec::with_capacity(slots.len().saturating_sub(except.len()));
        let (mut next, mut skip, mut cursor) = (0, 0, 0);
        while let Some(&slot) = slots.get(next) {
            while except.get(skip).is_some_and(|held| held.index() < slot) {
                skip += 1;
            }
            if except.get(skip).is_some_and(|held| held.index() == slot) {
                let run = shared_run(&slots[next..], &except[skip..]);
                if run > 0 {
                    debug_assert!([0, run].into_iter().all(|n| {
                        let held = except[skip + n];
                        self.resolve(held.index()).is_none_or(|(_, id)| id == held)
                    }));
                    next += run + 1;
                    skip += run + 1;
                    continue;
                }
            }
            next += 1;
            cursor = seek(&self.ids, cursor, slot);
            let Some(&id) = self.ids.get(cursor).filter(|id| id.index() == slot) else {
                continue;
            };
            if except.get(skip) != Some(&id) {
                out.push((cursor, id));
            }
        }
        out
    }
}

fn listed(live: impl Iterator<Item = EntityId>) -> Vec<EntityId> {
    // Sized once from the upper bound, so a large world's list never regrows.
    let mut ids = Vec::with_capacity(live.size_hint().1.unwrap_or(0));
    live.for_each(|id| ids.push(id));
    ids
}

/// The largest `n` for which `slots[..=n]` and `except[..=n]` are the same consecutive integers,
/// both starting on the same slot. Both ascend strictly, so the property holds up to `n` and
/// never after: grow by doubling, then narrow.
fn shared_run(slots: &[u32], except: &[EntityId]) -> usize {
    let start = slots[0];
    let len = slots.len().min(except.len());
    let consecutive =
        |n: usize| slots[n] - start == n as u32 && except[n].index() - start == n as u32;
    let (mut good, mut step) = (0, 1);
    while good + step < len && consecutive(good + step) {
        good += step;
        step *= 2;
    }
    let mut bad = len.min(good + step);
    while good + 1 < bad {
        let mid = good + (bad - good) / 2;
        if consecutive(mid) {
            good = mid;
        } else {
            bad = mid;
        }
    }
    good
}

/// The first position at or after `from` whose slot is at least `slot`. It gallops, so the cost
/// follows the logarithm of the distance and the next element is the first one tried.
fn seek(ids: &[EntityId], from: usize, slot: u32) -> usize {
    if ids.get(from).is_none_or(|id| id.index() >= slot) {
        return from;
    }
    let (mut below, mut step) = (from, 1);
    while ids.get(below + step).is_some_and(|id| id.index() < slot) {
        below += step;
        step *= 2;
    }
    let end = ids.len().min(below + step);
    below + 1 + ids[below + 1..end].partition_point(|id| id.index() < slot)
}

/// The slots carrying any of `types`, ascending: each column ascends, so the union is a linear
/// merge.
fn slots_with_any(world: &World, types: &[TypeId]) -> Vec<u32> {
    types
        .iter()
        .map(|&type_id| world.entity_indices_with(type_id).collect::<Vec<u32>>())
        .filter(|column| !column.is_empty())
        .reduce(|a, b| merge_ascending(&a, &b))
        .unwrap_or_default()
}

/// The ascending union of two ascending slot lists, each slot once.
fn merge_ascending(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let next = match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => {
                i += 1;
                a[i - 1]
            }
            std::cmp::Ordering::Greater => {
                j += 1;
                b[j - 1]
            }
            std::cmp::Ordering::Equal => {
                i += 1;
                j += 1;
                a[i - 1]
            }
        };
        out.push(next);
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    out
}

impl Deref for EntityList {
    type Target = [EntityId];

    fn deref(&self) -> &[EntityId] {
        &self.ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{Mesh, MeshGrid};
    use ludion_core::rng::DeterministicRng;

    /// How the random world's `except` list is drawn.
    #[derive(Clone, Copy, Debug)]
    enum Held {
        None,
        All,
        /// All but one in the middle.
        AllButOne,
        Some(u32),
    }

    /// Carriers in both ranges with despawn gaps, mostly meshes so long runs occur.
    fn random_world(rng: &mut DeterministicRng, mesh_odds: u32) -> (World, Vec<EntityId>) {
        let mut world = World::new();
        let mut spawned = Vec::new();
        for i in 0..240 {
            let id = if i < 160 {
                world.spawn()
            } else {
                world.spawn_presentation()
            };
            if rng.gen_range_u32(0..100) < mesh_odds {
                world.insert(id, Mesh::default()).unwrap();
            }
            if rng.gen_range_u32(0..12) == 0 {
                world.insert(id, MeshGrid::default()).unwrap();
            }
            spawned.push(id);
        }
        for id in spawned {
            if rng.gen_range_u32(0..40) == 0 {
                world.despawn(id).unwrap();
            }
        }
        let live = EntityList::of(&world).to_vec();
        (world, live)
    }

    fn except_of(rng: &mut DeterministicRng, live: &[EntityId], held: Held) -> Vec<EntityId> {
        let middle = live.len() / 2;
        live.iter()
            .enumerate()
            .filter(|&(i, _)| match held {
                Held::None => false,
                Held::All => true,
                Held::AllButOne => i != middle,
                Held::Some(odds) => rng.gen_range_u32(0..100) < odds,
            })
            .map(|(_, &id)| id)
            .collect()
    }

    fn assert_matches_naive(world: &World, except: &[EntityId]) {
        let has_mesh = |id| world.has::<Mesh>(id);
        let has_grid = |id| world.has::<MeshGrid>(id);
        let types = [TypeId::of::<Mesh>(), TypeId::of::<MeshGrid>()];

        let ids = EntityList::of(world);
        let expected: Vec<(usize, EntityId)> = ids
            .iter()
            .copied()
            .enumerate()
            .filter(|&(_, id)| (has_mesh(id) || has_grid(id)) && !except.contains(&id))
            .collect();
        assert_eq!(ids.with_any_except(world, &types, except), expected);
        assert_eq!(ids.walked() as usize, expected.len());

        let ids = EntityList::of(world);
        let expected: Vec<(usize, EntityId, bool)> = ids
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(position, id)| {
                let placed = has_mesh(id) && !except.contains(&id);
                (placed || has_grid(id)).then_some((position, id, placed))
            })
            .collect();
        let split = ids.with_any_split(world, &types[..1], except, &types[1..]);
        assert_eq!(split, expected);
        assert_eq!(ids.walked() as usize, expected.len());
    }

    #[test]
    fn skipping_held_runs_matches_a_naive_filter() {
        let mut rng = DeterministicRng::new(17);
        let kinds = [
            Held::None,
            Held::All,
            Held::AllButOne,
            Held::Some(50),
            Held::Some(97),
        ];
        for round in 0..60 {
            let mesh_odds = [100, 95, 60][round % 3];
            let (world, live) = random_world(&mut rng, mesh_odds);
            for held in kinds {
                // `All` and the random draws also hold entities that carry no mesh.
                let except = except_of(&mut rng, &live, held);
                assert_matches_naive(&world, &except);
            }
        }
    }
}
