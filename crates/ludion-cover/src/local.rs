//! The places kept up to date: a changed solid rebuilds only its neighbourhood, and the list stays
//! bit for bit what [`places`](crate::places) gives.
//!
//! A unit's runs depend on the solids within [`reach`] of it, and a place's moves on the solids
//! within [`moves_reach`](crate::moves_reach), so only those near a changed box are worked again.
//! The join is kept exact by **clusters**. Two runs are *related* when one covers the other,
//! continues it, or has an end near enough for the side to go on around a curve: the only ways two
//! runs act on each other. A cluster is a connected component of that relation.
//!
//! - A run's keeper is the first side, in (length, value) order, that covers it, and a subset
//!   keeps the order. Linking is greedy over pairs sorted by their fit and then value order, and a
//!   pair competes only with pairs that share a side. Groups, stretches and ends read one chain
//!   and the sides related to it. So the join of two sets of runs, none of one related to one of
//!   the other, is the two joins together.
//! - Let the *touched* clusters be those that hold a removed run or a run related to an added one.
//!   Their runs, less the removed and with the added, are related to no run outside: not to an old
//!   one, which was in another cluster, nor to an added one, whose cluster would be touched. So
//!   only they are joined again, and every other cluster keeps its places.
//!
//! The bound is the cluster, not a distance: a wall of 500 tiles is one cluster and is joined
//! whole.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use ludion_core::ids::EntityId;
use ludion_core::par;

use crate::join::{P, Side, index_box, related};
use crate::moves::MovesBox;
use crate::places::{by_place, join};
use crate::runs::{meets, unit_box};
use crate::{
    CoverConfig, CoverSolid, CoverWorld, Moves, Place, Run, Unit, place_moves, reach, unit_runs,
    units,
};

/// The side of the cells the runs are looked up in, seen from above.
const GRID_CELL: f64 = 4.0;

/// What one [`LocalPlaces::update`] changed. A place that differs in anything, its moves
/// included, is one removed and one added.
///
/// # Example
/// ```
/// use ludion_cover::Delta;
///
/// let delta = Delta::default();
/// assert!(delta.removed.is_empty() && delta.added.is_empty());
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Delta {
    /// The places that are gone, as they were.
    pub removed: Vec<Place>,
    /// The ids of the places that are new or not equal to before, in the order of the list.
    pub added: Vec<u64>,
}

/// One unit of work by what stays true when solids are added and removed.
type UnitKey = (EntityId, Option<[i32; 2]>);

/// A solid as it was at the last update, and the cells of its units: none when it offers nothing.
struct Known {
    solid: CoverSolid,
    cells: Vec<Option<[i32; 2]>>,
}

struct Kept {
    run: Run,
    /// The [`index_box`] of its side.
    min: P,
    max: P,
    cluster: u32,
}

/// Items by an index that stays theirs while they live.
struct Slab<T> {
    items: Vec<Option<T>>,
    free: Vec<u32>,
}

impl<T> Default for Slab<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            free: Vec::new(),
        }
    }
}

impl<T> Slab<T> {
    fn insert(&mut self, item: T) -> u32 {
        if let Some(at) = self.free.pop() {
            self.items[at as usize] = Some(item);
            return at;
        }
        self.items.push(Some(item));
        (self.items.len() - 1) as u32
    }

    fn remove(&mut self, at: u32) -> T {
        self.free.push(at);
        self.items[at as usize].take().expect("a live item")
    }

    fn get(&self, at: u32) -> &T {
        self.items[at as usize].as_ref().expect("a live item")
    }

    fn get_mut(&mut self, at: u32) -> &mut T {
        self.items[at as usize].as_mut().expect("a live item")
    }
}

/// Which items' boxes meet which cells of side [`GRID_CELL`].
#[derive(Default)]
struct Cells(BTreeMap<[i32; 2], Vec<u32>>);

impl Cells {
    fn keys(min: P, max: P) -> impl Iterator<Item = [i32; 2]> {
        let cell = |c: f64| (c / GRID_CELL).floor() as i32;
        let [x0, z0] = min.map(cell);
        let [x1, z1] = max.map(cell);
        (x0..=x1).flat_map(move |x| (z0..=z1).map(move |z| [x, z]))
    }

    fn insert(&mut self, min: P, max: P, item: u32) {
        for key in Self::keys(min, max) {
            self.0.entry(key).or_default().push(item);
        }
    }

    fn remove(&mut self, min: P, max: P, item: u32) {
        for key in Self::keys(min, max) {
            let Some(items) = self.0.get_mut(&key) else {
                continue;
            };
            items.retain(|&i| i != item);
            if items.is_empty() {
                self.0.remove(&key);
            }
        }
    }

    /// The items of the cells the box meets, ascending, each once.
    fn near(&self, min: P, max: P) -> Vec<u32> {
        let mut found: Vec<u32> = Self::keys(min, max)
            .filter_map(|key| self.0.get(&key))
            .flatten()
            .copied()
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }
}

fn overlap(a: (P, P), b: (P, P)) -> bool {
    (0..2).all(|k| a.0[k] <= b.1[k] && a.1[k] >= b.0[k])
}

fn root(parents: &mut [usize], mut i: usize) -> usize {
    while parents[i] != i {
        parents[i] = parents[parents[i]];
        i = parents[i];
    }
    i
}

/// The places of a world, kept up to date as its solids change.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, LocalPlaces, places};
/// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
/// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
/// # fn main() {
/// let config = CoverConfig::default();
/// let mut kept = LocalPlaces::new(config.clone());
/// let world = Wall([wall([0.0; 3])]);
/// assert_eq!(kept.update(&world, &[]).added.len(), 2);
/// assert_eq!(kept.places(), places(&world, &config));
///
/// // A solid that is named and comes out as before changes nothing.
/// let delta = kept.update(&world, &[world.0[0].entity]);
/// assert!(delta.removed.is_empty() && delta.added.is_empty());
/// # }
/// ```
pub struct LocalPlaces {
    config: CoverConfig,
    built: bool,
    solids: BTreeMap<EntityId, Known>,
    /// The runs of each unit that has any.
    units: BTreeMap<UnitKey, Vec<u32>>,
    runs: Slab<Kept>,
    cells: Cells,
    /// The runs of each cluster.
    clusters: Slab<Vec<u32>>,
    places: Vec<Place>,
    /// For each place, its cluster and the box its moves depend on.
    owners: Vec<(u32, MovesBox)>,
}

impl LocalPlaces {
    /// Nothing yet: the first [`update`](Self::update) builds everything.
    ///
    /// # Example
    /// ```
    /// use ludion_cover::{CoverConfig, LocalPlaces};
    ///
    /// assert!(LocalPlaces::new(CoverConfig::default()).places().is_empty());
    /// ```
    pub fn new(config: CoverConfig) -> Self {
        Self {
            config,
            built: false,
            solids: BTreeMap::new(),
            units: BTreeMap::new(),
            runs: Slab::default(),
            cells: Cells::default(),
            clusters: Slab::default(),
            places: Vec::new(),
            owners: Vec::new(),
        }
    }

    /// The places, in the order of [`places`](crate::places).
    ///
    /// # Example
    /// ```
    /// use ludion_cover::{CoverConfig, LocalPlaces};
    /// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
    /// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
    /// # fn main() {
    /// let mut kept = LocalPlaces::new(CoverConfig::default());
    /// kept.update(&Wall([wall([0.0; 3])]), &[]);
    /// assert_eq!(kept.places().len(), 2);
    /// # }
    /// ```
    pub fn places(&self) -> &[Place] {
        &self.places
    }

    /// Follows `world`. `changed`, ascending, holds every entity whose solid was added, removed,
    /// posed, reshaped or re-offered since the last update; the list is only right if it is
    /// complete. An entity with no solid, now or before, is ignored. The first update takes every
    /// solid of `world` and does not read `changed`.
    ///
    /// # Example
    /// ```
    /// use ludion_cover::{CoverConfig, LocalPlaces};
    /// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
    /// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
    /// # fn main() {
    /// let world = Wall([wall([0.0; 3])]);
    /// let mut kept = LocalPlaces::new(CoverConfig::default());
    /// assert_eq!(kept.update(&world, &[]).added.len(), 2);
    /// assert!(kept.update(&world, &[]).added.is_empty());
    /// # }
    /// ```
    pub fn update<W: CoverWorld>(&mut self, world: &W, changed: &[EntityId]) -> Delta {
        self.update_marked(world, changed, &mut || {})
    }

    /// [`update`](Self::update), calling `mark` after the runs, after the join and after the
    /// moves: what the benchmark reads its clock at.
    #[doc(hidden)]
    pub fn update_marked<W: CoverWorld>(
        &mut self,
        world: &W,
        changed: &[EntityId],
        mark: &mut dyn FnMut(),
    ) -> Delta {
        let all: Vec<EntityId>;
        let changed = if self.built {
            changed
        } else {
            all = world.solids().iter().map(|s| s.entity).collect();
            &all
        };
        self.built = true;
        let (boxes, dirty) = self.dirty(world, changed);
        if boxes.is_empty() {
            return Delta::default();
        }
        let (removed, added) = self.rerun(world, dirty);
        mark();
        let (touched, fresh) = self.rejoin(removed, added);
        mark();
        self.merge(world, &boxes, &touched, fresh, mark)
    }

    /// How many runs each cluster has.
    #[doc(hidden)]
    pub fn cluster_sizes(&self) -> Vec<usize> {
        self.clusters.items.iter().flatten().map(Vec::len).collect()
    }

    /// The old and new boxes of the changed solids, and the units to work again, each with its
    /// solid's index in `world`, `None` when the unit is gone.
    fn dirty<W: CoverWorld>(
        &mut self,
        world: &W,
        changed: &[EntityId],
    ) -> (Vec<CoverSolid>, BTreeMap<UnitKey, Option<usize>>) {
        let solids = world.solids();
        let find = |entity| solids.binary_search_by_key(&entity, |s| s.entity).ok();
        let mut boxes = Vec::new();
        let mut known = BTreeMap::new();
        for &entity in changed {
            let old = self.solids.get(&entity).map(|k| k.solid);
            let new = find(entity);
            if known.contains_key(&entity) || (old.is_none() && new.is_none()) {
                continue;
            }
            boxes.extend(old);
            boxes.extend(new.map(|i| solids[i]));
            known.insert(entity, new);
        }
        let mut dirty = BTreeMap::new();
        let reach = reach(&self.config);
        for (&entity, stored) in &self.solids {
            if known.contains_key(&entity) {
                continue;
            }
            for &cell in &stored.cells {
                let (min, max) = unit_box(&stored.solid, cell);
                if boxes.iter().any(|b| meets(min, max, reach, b)) {
                    dirty.insert((entity, cell), find(entity));
                }
            }
        }
        for (entity, new) in known {
            if let Some(old) = self.solids.remove(&entity) {
                dirty.extend(old.cells.into_iter().map(|cell| ((entity, cell), None)));
            }
            let Some(i) = new else {
                continue;
            };
            let cells: Vec<_> = if solids[i].offers {
                units(world, i, &self.config)
                    .into_iter()
                    .map(|unit| unit.cell)
                    .collect()
            } else {
                Vec::new()
            };
            dirty.extend(cells.iter().map(|&cell| ((entity, cell), Some(i))));
            let solid = solids[i];
            self.solids.insert(entity, Known { solid, cells });
        }
        (boxes, dirty)
    }

    /// Works the dirty units again: the ids of the runs that are gone, and the new runs of each
    /// unit. A unit whose runs come out as before keeps them.
    fn rerun<W: CoverWorld>(
        &mut self,
        world: &W,
        dirty: BTreeMap<UnitKey, Option<usize>>,
    ) -> (BTreeSet<u32>, Vec<(UnitKey, Vec<Run>)>) {
        let work: Vec<Unit> = dirty
            .iter()
            .filter_map(|(&(_, cell), &solid)| solid.map(|solid| Unit { solid, cell }))
            .collect();
        let config = &self.config;
        let mut done = par::par_map_chunks(&work, 1, |_, chunk| unit_runs(world, chunk[0], config))
            .into_iter();
        let mut removed = BTreeSet::new();
        let mut added = Vec::new();
        for (key, solid) in dirty {
            let runs = match solid {
                Some(_) => done.next().expect("one answer for each unit"),
                None => Vec::new(),
            };
            let old = self.units.get(&key).map_or(&[][..], Vec::as_slice);
            let same = old.len() == runs.len()
                && old
                    .iter()
                    .zip(&runs)
                    .all(|(&id, run)| self.runs.get(id).run == *run);
            if same {
                continue;
            }
            removed.extend(old.iter().copied());
            self.units.remove(&key);
            if !runs.is_empty() {
                added.push((key, runs));
            }
        }
        (removed, added)
    }

    /// Takes the removed runs out and the added ones in, and joins the touched clusters again:
    /// which clusters those were, and their places, each with its new cluster.
    fn rejoin(
        &mut self,
        removed: BTreeSet<u32>,
        added: Vec<(UnitKey, Vec<Run>)>,
    ) -> (BTreeSet<u32>, Vec<(Place, u32)>) {
        let mut touched = BTreeSet::new();
        for &id in &removed {
            let kept = self.runs.get(id);
            touched.insert(kept.cluster);
            self.cells.remove(kept.min, kept.max, id);
        }
        for run in added.iter().flat_map(|(_, runs)| runs) {
            let side = Side::new(0, run);
            let own = index_box(&side, &self.config);
            for id in self.cells.near(own.0, own.1) {
                let kept = self.runs.get(id);
                if !touched.contains(&kept.cluster)
                    && overlap(own, (kept.min, kept.max))
                    && related(&side, &Side::new(0, &kept.run), &self.config)
                {
                    touched.insert(kept.cluster);
                }
            }
        }
        let mut again = Vec::new();
        for &cluster in &touched {
            let runs = self.clusters.remove(cluster);
            again.extend(runs.into_iter().filter(|id| !removed.contains(id)));
        }
        for &id in &removed {
            self.runs.remove(id);
        }
        for (key, runs) in added {
            let ids: Vec<u32> = runs
                .into_iter()
                .map(|run| {
                    let (min, max) = index_box(&Side::new(0, &run), &self.config);
                    let id = self.runs.insert(Kept {
                        run,
                        min,
                        max,
                        cluster: 0,
                    });
                    self.cells.insert(min, max, id);
                    id
                })
                .collect();
            again.extend(&ids);
            self.units.insert(key, ids);
        }
        again.sort_unstable();

        let runs: Vec<&Run> = again.iter().map(|&id| &self.runs.get(id).run).collect();
        let joined = join(&runs, &self.config);
        let clusters = self.split(&again);
        let mut of = BTreeMap::new();
        for members in clusters {
            let ids: Vec<u32> = members.iter().map(|&i| again[i]).collect();
            let cluster = self.clusters.insert(ids);
            for i in members {
                self.runs.get_mut(again[i]).cluster = cluster;
                of.insert(i, cluster);
            }
        }
        let fresh = joined
            .into_iter()
            .map(|(place, run)| (place, of[&run]))
            .collect();
        (touched, fresh)
    }

    /// The clusters among the runs `ids`, ascending, as positions in it.
    fn split(&self, ids: &[u32]) -> Vec<Vec<usize>> {
        let kept: Vec<&Kept> = ids.iter().map(|&id| self.runs.get(id)).collect();
        let sides: Vec<Side<'_>> = kept.iter().map(|k| Side::new(0, &k.run)).collect();
        let mut parents: Vec<usize> = (0..ids.len()).collect();
        for (i, here) in kept.iter().enumerate() {
            for id in self.cells.near(here.min, here.max) {
                let Ok(j) = ids.binary_search(&id) else {
                    continue;
                };
                if j <= i || !overlap((here.min, here.max), (kept[j].min, kept[j].max)) {
                    continue;
                }
                let [a, b] = [root(&mut parents, i), root(&mut parents, j)];
                if a != b && related(&sides[i], &sides[j], &self.config) {
                    parents[a.max(b)] = a.min(b);
                }
            }
        }
        let mut clusters = BTreeMap::<usize, Vec<usize>>::new();
        for i in 0..ids.len() {
            clusters.entry(root(&mut parents, i)).or_default().push(i);
        }
        clusters.into_values().collect()
    }

    /// Replaces the places of the touched clusters by `fresh`, and works the moves again of every
    /// place that is new or near one of `boxes`.
    fn merge<W: CoverWorld>(
        &mut self,
        world: &W,
        boxes: &[CoverSolid],
        touched: &BTreeSet<u32>,
        fresh: Vec<(Place, u32)>,
        mark: &mut dyn FnMut(),
    ) -> Delta {
        let config = &self.config;
        let near = |of: &MovesBox| boxes.iter().any(|b| of.touches(b.min, b.max, config));
        let mut fresh: Vec<(Place, u32, MovesBox, bool)> = fresh
            .into_iter()
            .map(|(mut place, cluster)| {
                let around = MovesBox::of(&place);
                // Equal in all but its moves, and nothing they depend on changed.
                let before = (!near(&around))
                    .then(|| self.places.binary_search_by(|p| by_place(p, &place)).ok())
                    .flatten();
                if let Some(k) = before {
                    place.moves = self.places[k].moves.clone();
                }
                (place, cluster, around, before.is_none())
            })
            .collect();
        fresh.sort_by(|p, q| by_place(&p.0, &q.0));
        let stale: Vec<usize> = (0..self.places.len())
            .filter(|&i| {
                let (cluster, around) = &self.owners[i];
                !touched.contains(cluster) && near(around)
            })
            .collect();

        let work: Vec<&Place> = fresh
            .iter()
            .filter(|f| f.3)
            .map(|f| &f.0)
            .chain(stale.iter().map(|&i| &self.places[i]))
            .collect();
        let mut moves: std::vec::IntoIter<Moves> =
            par::par_map_chunks(&work, 1, |_, chunk| place_moves(world, chunk[0], config))
                .into_iter();
        mark();
        for f in fresh.iter_mut().filter(|f| f.3) {
            f.0.moves = moves.next().expect("one answer for each place");
        }
        // As they were, and as they are.
        let mut gone = Vec::new();
        let mut came = Vec::new();
        for i in stale {
            let new = moves.next().expect("one answer for each place");
            if self.places[i].moves != new {
                gone.push(self.places[i].clone());
                self.places[i].moves = new;
                came.push(self.places[i].clone());
            }
        }

        let mut places = Vec::with_capacity(self.places.len() + fresh.len());
        let mut owners = Vec::with_capacity(places.capacity());
        let mut fresh = fresh.into_iter().peekable();
        let old = std::mem::take(&mut self.places);
        for (place, owner) in old.into_iter().zip(std::mem::take(&mut self.owners)) {
            if touched.contains(&owner.0) {
                gone.push(place);
                continue;
            }
            while let Some((new, cluster, around, _)) =
                fresh.next_if(|f| by_place(&f.0, &place) == Ordering::Less)
            {
                came.push(new.clone());
                places.push(new);
                owners.push((cluster, around));
            }
            places.push(place);
            owners.push(owner);
        }
        for (new, cluster, around, _) in fresh {
            came.push(new.clone());
            places.push(new);
            owners.push((cluster, around));
        }
        self.places = places;
        self.owners = owners;
        delta(gone, came)
    }
}

/// What is in `gone` and not in `came`, and the ids of what is in `came` and not in `gone`.
fn delta(mut gone: Vec<Place>, mut came: Vec<Place>) -> Delta {
    gone.sort_by(by_place);
    came.sort_by(by_place);
    let mut matched = vec![false; gone.len()];
    let mut added = Vec::new();
    for place in came {
        let from = gone.partition_point(|g| by_place(g, &place) == Ordering::Less);
        let same = (from..gone.len())
            .take_while(|&k| by_place(&gone[k], &place) == Ordering::Equal)
            .find(|&k| !matched[k] && gone[k] == place);
        match same {
            Some(k) => matched[k] = true,
            None => added.push(place.id),
        }
    }
    let mut matched = matched.into_iter();
    gone.retain(|_| !matched.next().unwrap_or(false));
    Delta {
        removed: gone,
        added,
    }
}

/// How many pairs of `runs` are [`related`], and how many of those the index does not find: what
/// the tests hold the index against.
#[doc(hidden)]
pub fn related_pairs(runs: &[Run], config: &CoverConfig) -> (usize, usize) {
    let sides: Vec<Side<'_>> = runs.iter().map(|run| Side::new(0, run)).collect();
    let boxes: Vec<(P, P)> = sides.iter().map(|side| index_box(side, config)).collect();
    let mut cells = Cells::default();
    for (i, &(min, max)) in boxes.iter().enumerate() {
        cells.insert(min, max, i as u32);
    }
    let (mut pairs, mut missed) = (0, 0);
    for i in 0..sides.len() {
        let near = cells.near(boxes[i].0, boxes[i].1);
        for j in i + 1..sides.len() {
            if !related(&sides[i], &sides[j], config) {
                continue;
            }
            pairs += 1;
            let found = near.binary_search(&(j as u32)).is_ok() && overlap(boxes[i], boxes[j]);
            missed += usize::from(!found);
        }
    }
    (pairs, missed)
}
