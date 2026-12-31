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
            ids: world
                .entities()
                .chain(world.presentation_entities())
                .collect(),
            walked: AtomicU32::new(0),
        }
    }

    /// The simulation's entities alone, ascending.
    pub(crate) fn sim(world: &World) -> Self {
        Self {
            ids: world.entities().collect(),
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
            ids.extend(
                world
                    .presentation_entities()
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
    /// then neither yielded nor counted.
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
        // The slots ascend and so do the list's ids, so one forward cursor resolves every slot.
        let slots = slots_with_any(world, types);
        let mut skip = except.iter().peekable();
        let mut out = Vec::with_capacity(slots.len());
        let mut cursor = 0;
        for slot in slots {
            while self.ids.get(cursor).is_some_and(|id| id.index() < slot) {
                cursor += 1;
            }
            let Some(&id) = self.ids.get(cursor).filter(|id| id.index() == slot) else {
                continue;
            };
            while skip.next_if(|&&held| held < id).is_some() {}
            if skip.peek() != Some(&&id) {
                out.push((cursor, id));
            }
        }
        out
    }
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
