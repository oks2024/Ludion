//! [`LocalPlaces`] gives after every change what [`places`] gives, and works only what is near it.

#[allow(dead_code)]
mod common;

use std::sync::atomic::{AtomicUsize, Ordering};

use common::fixtures::{Piece, bending, every_scene, props, ring, tiling};
use common::{Scene, Thing, V, blocks, box_mesh, crowd, ground, random_thing, range, shifted};
use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_cover::{
    CoverConfig, CoverSolid, CoverWorld, Delta, LocalPlaces, Place, PlaceEnd, Run, Unit, all_runs,
    places, reach, related_pairs, unit_runs,
};

const THREADS: [usize; 2] = [1, 8];

/// What a [`Delta`] from `old` to `new` has to say.
fn difference(old: &[Place], new: &[Place]) -> Delta {
    let mut used = vec![false; old.len()];
    let mut added = Vec::new();
    for place in new {
        match (0..old.len()).find(|&k| !used[k] && old[k] == *place) {
            Some(k) => used[k] = true,
            None => added.push(place.id),
        }
    }
    let removed = old
        .iter()
        .zip(used)
        .filter(|(_, used)| !used)
        .map(|(place, _)| place.clone())
        .collect();
    Delta { removed, added }
}

/// A scene and one kept list for each thread count, held against [`places`] after every change.
struct Followed {
    scene: Scene,
    config: CoverConfig,
    kept: [LocalPlaces; 2],
    want: Vec<Place>,
}

impl Followed {
    fn new(scene: Scene, config: CoverConfig) -> Self {
        let want = places(&scene, &config);
        let mut kept = THREADS.map(|_| LocalPlaces::new(config.clone()));
        for (kept, threads) in kept.iter_mut().zip(THREADS) {
            par::with_threads(threads, || kept.update(&scene, &[]));
            assert_eq!(format!("{:?}", kept.places()), format!("{want:?}"));
        }
        Followed {
            scene,
            config,
            kept,
            want,
        }
    }

    /// Settles the scene's edits and updates: whether the list changed.
    #[track_caller]
    fn step(&mut self, what: &str) -> bool {
        let changed = self.scene.settle();
        let want = places(&self.scene, &self.config);
        let delta = difference(&self.want, &want);
        for (kept, threads) in self.kept.iter_mut().zip(THREADS) {
            let got = par::with_threads(threads, || kept.update(&self.scene, &changed));
            assert_eq!(
                format!("{:?}", kept.places()),
                format!("{want:?}"),
                "{what}, {threads} threads"
            );
            assert_eq!(got, delta, "{what}, {threads} threads");
        }
        self.want = want;
        !delta.removed.is_empty() || !delta.added.is_empty()
    }

    /// A step that has to change the list.
    #[track_caller]
    fn changes(&mut self, what: &str) {
        assert!(self.step(what), "{what}: the list did not change");
    }
}

fn moved(mut thing: Thing, x: f32, z: f32) -> Thing {
    thing.at[0] += x;
    thing.at[2] += z;
    thing
}

/// A wall from `x0` to `x1` with its front face at `z = -30`.
fn tail_wall(x0: f32, x1: f32) -> Thing {
    Thing::span([x0, 0.0, -30.3], [x1, 2.0, -30.0])
}

/// Scenery that goes on behind a wall from where it ends: only the tail of its run sees it.
fn tail_post(x: f32, bottom: f32) -> Thing {
    Thing::span([x, bottom, -30.3], [x + 0.25, 2.0, -30.0]).scenery()
}

/// The two floors, then everything the random steps work on, then the two walls with a tail and
/// what stands in front of the second.
fn layout(rng: &mut DeterministicRng) -> Vec<Thing> {
    // The main floor offers, is wider than a cell, and has a lower one beyond its rim.
    let mut things = vec![
        Thing::cuboid([0.0, -0.75, 0.0], [32.0, 0.75, 32.0]),
        Thing::cuboid([0.0, -2.0, 0.0], [48.0, 0.5, 48.0]).scenery(),
    ];
    things.extend(
        crowd(rng, 0)
            .into_iter()
            .skip(1)
            .map(|t| moved(t, -18.0, -18.0)),
    );
    things.extend(tiling(3).iter().map(|p| moved(p.thing(), 14.0, -18.0)));
    things.extend(ring().iter().map(|p| moved(p.thing(), -22.0, 10.0)));
    things.extend(bending(30, 1.0).iter().map(|p| moved(p.thing(), 0.0, 10.0)));
    things.push(Thing::mesh([18.0, 0.0, -4.0], "blocks").turned([0.0, 20.0, 0.0]));
    things.push(random_thing(rng, 3, 20.0, 6.0));
    things.push(random_thing(rng, 3, 25.0, 9.0));
    things.push(Thing::span([-20.0, 0.0, 24.0], [20.0, 2.0, 24.3]));
    // One wall runs off the main floor, one into a blocker.
    things.push(tail_wall(26.0, 32.2));
    things.push(tail_wall(-30.0, -20.3));
    things.push(Thing::span([-20.1, 0.0, -29.99], [-19.5, 1.5, -29.0]).scenery());
    things
}

/// The runs of a thing that offers and is not cut into cells.
fn runs_of(scene: &Scene, entity: EntityId, config: &CoverConfig) -> Vec<Run> {
    let solid = scene
        .solids()
        .iter()
        .position(|s| s.entity == entity)
        .unwrap();
    unit_runs(scene, Unit { solid, cell: None }, config)
}

/// Adds each tail's post and checks that of its wall's runs the tails changed and nothing else.
fn tail_steps(followed: &mut Followed) {
    let count = followed.scene.entities.len();
    let walls = [
        followed.scene.entities[count - 3],
        followed.scene.entities[count - 2],
    ];
    for (wall, post) in walls
        .into_iter()
        .zip([tail_post(32.25, -1.5), tail_post(-20.3, 0.0)])
    {
        let before = runs_of(&followed.scene, wall, &followed.config);
        let post = followed.scene.add(post);
        followed.step("a post in a tail");
        let after = runs_of(&followed.scene, wall, &followed.config);
        let bare = |runs: &[Run]| {
            let mut runs = runs.to_vec();
            for run in &mut runs {
                run.tails = Default::default();
            }
            runs
        };
        assert_eq!(bare(&before), bare(&after));
        assert_ne!(before, after, "no tail changed");
        followed.scene.remove(post);
        followed.step("the post gone");
    }
}

const KINDS: [&str; 8] = [
    "add",
    "move short",
    "move far",
    "tip",
    "remove",
    "swap shape",
    "flip offers",
    "several",
];

fn edit(rng: &mut DeterministicRng, scene: &mut Scene, floors: [EntityId; 2], kind: usize) {
    let alive: Vec<EntityId> = scene
        .things
        .keys()
        .copied()
        .filter(|e| !floors.contains(e))
        .collect();
    let target = alive[((rng.next_f32() * alive.len() as f32) as usize).min(alive.len() - 1)];
    let shape_kind = ((rng.next_f32() * 5.0) as usize).min(4);
    let [x, z] = [range(rng, -30.0, 30.0), range(rng, -30.0, 30.0)];
    match kind {
        // Keeps the count of bodies about where it started.
        4 if alive.len() > 90 => scene.remove(target),
        0 | 4 => {
            scene.add(random_thing(rng, shape_kind, x, z));
        }
        1 => {
            let by = [range(rng, -0.5, 0.5), range(rng, -0.5, 0.5)];
            scene.edit(target, |t| {
                t.at[0] += by[0];
                t.at[2] += by[1];
            });
        }
        2 => scene.edit(target, |t| {
            t.at[0] = x;
            t.at[2] = z;
        }),
        3 => {
            let tip = [range(rng, -30.0, 30.0), range(rng, -30.0, 30.0)];
            scene.edit(target, |t| {
                t.degrees[0] = tip[0];
                t.degrees[2] = tip[1];
            });
        }
        5 => {
            let other = random_thing(rng, shape_kind, x, z);
            scene.edit(target, |t| {
                t.shape = other.shape;
                t.at[1] = other.at[1];
            });
        }
        _ => scene.edit(target, |t| t.offers = !t.offers),
    }
}

/// 300 seeded steps over [`layout`], moved by `shift`.
fn random_steps(shift: V, seed: u64) {
    let mut rng = DeterministicRng::new(seed);
    let things = layout(&mut rng);
    let meshes = vec![("blocks", box_mesh(&blocks()))];
    let scene = shifted(shift, || Scene::with_meshes(&things, meshes));
    let floors = [scene.entities[0], scene.entities[1]];
    let mut followed = Followed::new(scene, CoverConfig::default());
    assert!(followed.want.len() > 100, "{}", followed.want.len());
    tail_steps(&mut followed);

    let mut changed = [0; KINDS.len()];
    for step in 0..300 {
        let kind = step % KINDS.len();
        if KINDS[kind] == "several" {
            let count = 2 + ((rng.next_f32() * 4.0) as usize).min(3);
            for _ in 0..count {
                let each = ((rng.next_f32() * 7.0) as usize).min(6);
                edit(&mut rng, &mut followed.scene, floors, each);
            }
        } else {
            edit(&mut rng, &mut followed.scene, floors, kind);
        }
        let what = format!("step {step}, {}", KINDS[kind]);
        changed[kind] += usize::from(followed.step(&what));
    }
    println!("steps that changed the list, of 37 each: {changed:?}");
    for (kind, changed) in KINDS.iter().zip(changed) {
        assert!(changed >= 10, "{kind}: {changed}");
    }
}

#[test]
fn l1_random_steps_near_the_origin() {
    random_steps([0.0; 3], 0x10CA1);
}

#[test]
fn l1_random_steps_50_km_out() {
    random_steps([50_000.0, 0.0, -50_000.0], 0xFA2);
}

// --- L2: aimed cases ------------------------------------------------------------------------

fn followed(things: &[Thing]) -> Followed {
    Followed::new(Scene::new(things), CoverConfig::default())
}

/// A wall 2 m high with its front at `z = 0`.
fn slab(x0: f32, x1: f32) -> Thing {
    Thing::span([x0, 0.0, -0.3], [x1, 2.0, 0.0])
}

#[test]
fn l2_a_tile_leaves_the_middle_of_a_wall_and_returns() {
    let mut f = followed(&[
        ground(30.0),
        slab(-3.0, -1.0),
        slab(-1.0, 1.0),
        slab(1.0, 3.0),
    ]);
    let whole = f.want.clone();
    f.scene.remove(f.scene.entities[2]);
    f.changes("the middle out");
    f.scene.add(slab(-1.0, 1.0));
    f.changes("the middle back");
    assert_eq!(f.want.len(), whole.len());
}

#[test]
fn l2_a_tile_bridges_two_walls() {
    let mut f = followed(&[ground(30.0), slab(-3.0, -1.0), slab(1.0, 3.0)]);
    let apart = f.want.len();
    f.scene.add(slab(-1.0, 1.0));
    f.changes("the bridge");
    assert!(f.want.len() < apart, "{} of {apart}", f.want.len());
}

#[test]
fn l2_a_run_that_absorbed_another_leaves() {
    let mut f = followed(&[ground(30.0), slab(-2.0, 2.0), slab(-0.5, 0.5)]);
    f.scene.remove(f.scene.entities[1]);
    f.changes("the longer gone");
    assert!(!f.want.is_empty());
}

#[test]
fn l2_a_facet_leaves_a_curve_and_a_turn_becomes_a_corner() {
    let curve = bending(4, 20.0);
    let mut things = vec![ground(30.0)];
    things.extend(curve.iter().map(Piece::thing));
    let mut f = followed(&things);
    let turns = |places: &[Place]| {
        places
            .iter()
            .flat_map(|p| p.ends)
            .filter(|&e| e == PlaceEnd::Turn)
            .count()
    };
    let before = turns(&f.want);
    assert!(before > 0, "{:?}", f.want);
    f.scene.remove(f.scene.entities[3]);
    f.changes("a facet gone");
    assert!(turns(&f.want) < before, "{:?}", f.want);
}

#[test]
fn l2_one_of_two_equal_solids_leaves() {
    let mut f = followed(&[ground(30.0), slab(-2.0, 2.0), slab(-2.0, 2.0)]);
    f.scene.remove(f.scene.entities[2]);
    f.changes("one of two gone");
}

/// A crate that no run of the wall can see, where a vault from it would land.
#[test]
fn l2_a_solid_within_the_moves_reach_and_outside_the_sides() {
    let config = CoverConfig {
        vault_depth: 3.0,
        ..CoverConfig::default()
    };
    let wall = Thing::span([-2.0, 0.0, -0.3], [2.0, 1.0, 0.0]);
    let behind = Thing::span([-2.0, 0.0, -2.5], [2.0, 1.0, -0.3]).scenery();
    let landing = Thing::span([-2.0, 0.0, -3.4], [2.0, 2.0, -2.8]).scenery();
    assert!(-2.8 < -0.3 - reach(&config)[2]);
    let scene = Scene::new(&[ground(30.0), wall, behind]);
    let mut f = Followed::new(scene, config);
    let bare = |places: &[Place]| {
        places
            .iter()
            .map(|p| Place {
                moves: Default::default(),
                ..p.clone()
            })
            .collect::<Vec<_>>()
    };
    let before = f.want.clone();
    assert!(before.iter().any(|p| !p.moves.vaults.is_empty()));
    f.scene.add(landing);
    f.changes("a crate where a vault lands");
    assert_eq!(bare(&before), bare(&f.want), "a run saw the crate");
}

#[test]
fn l2_two_floors_one_above_the_other() {
    let upper = Thing::span([-4.0, 3.5, -4.0], [4.0, 4.0, 4.0]).scenery();
    let above = Thing::span([-2.0, 4.0, -0.3], [2.0, 6.0, 0.0]);
    let mut f = followed(&[ground(30.0), slab(-2.0, 2.0), upper, above]);
    let both = f.want.len();
    let top = f.scene.entities[3];
    f.scene.edit(top, |t| t.at[0] += 1.0);
    f.changes("the upper wall moved");
    f.scene.remove(top);
    f.changes("the upper wall gone");
    assert!(f.want.len() < both);
}

// --- L3: locality ---------------------------------------------------------------------------

/// Counts the [`CoverWorld::local`] calls: one for each unit and each place worked.
struct Counting<'s> {
    scene: &'s Scene,
    calls: AtomicUsize,
}

impl CoverWorld for Counting<'_> {
    type Local<'a>
        = common::Local<'a>
    where
        Self: 'a;

    fn solids(&self) -> &[CoverSolid] {
        self.scene.solids()
    }

    fn local(&self, origin: V, picks: &[usize]) -> Self::Local<'_> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.scene.local(origin, picks)
    }

    fn side_cells(&self, solid: usize, max_tilt_deg: f32) -> Option<Vec<[i32; 2]>> {
        self.scene.side_cells(solid, max_tilt_deg)
    }
}

#[test]
fn l3_a_moved_prop_works_only_what_is_near_it() {
    let config = CoverConfig::default();
    let mut scene = Scene::new(&props());
    let mut kept = LocalPlaces::new(config.clone());
    kept.update(&scene, &[]);
    for prop in [24, 47, 139, 369, 438] {
        scene.edit(scene.entities[prop], |t| t.at[0] += 1.0);
        let changed = scene.settle();
        let world = Counting {
            scene: &scene,
            calls: AtomicUsize::new(0),
        };
        let delta = kept.update(&world, &changed);
        assert!(!delta.added.is_empty(), "prop {prop}");
        let calls = world.calls.into_inner();
        println!("prop {prop}: {calls} units and places worked");
        assert!(calls < 30, "prop {prop}: {calls}");
    }
    assert_eq!(
        format!("{:?}", kept.places()),
        format!("{:?}", places(&scene, &config))
    );
}

// --- L4: the index finds every related pair -------------------------------------------------

#[test]
fn l4_every_related_pair_is_found() {
    let config = CoverConfig::default();
    let mut pairs = 0;
    for (name, scene) in every_scene() {
        let (related, missed) = related_pairs(&all_runs(&scene, &config), &config);
        assert_eq!(missed, 0, "{name}: {missed} of {related}");
        pairs += related;
    }
    assert!(pairs > 400, "{pairs}");
}
