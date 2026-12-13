//! A large solid is worked only in the cells where a side can be, and the runs are those of
//! working every cell.

#[allow(dead_code)]
mod common;

use common::fixtures::{dense, every_scene, level, long_wall, props, walls_on_terrain};
use common::{Scene, Thing, V, blocks, box_mesh, crowd, ground, shifted};
use ludion_core::par;
use ludion_core::rng::DeterministicRng;
use ludion_cover::{CoverConfig, CoverSolid, CoverWorld, all_runs, units};
use ludion_physics::TriangleMesh;

/// A scene whose every solid offers, so that floors are cut into units too; `every_cell` says
/// nothing of where sides can be.
struct Offering<'a> {
    scene: &'a Scene,
    solids: Vec<CoverSolid>,
    every_cell: bool,
}

impl<'a> Offering<'a> {
    fn new(scene: &'a Scene, every_cell: bool) -> Self {
        let solids = scene.solids().iter().map(|&solid| CoverSolid {
            offers: true,
            ..solid
        });
        Offering {
            scene,
            solids: solids.collect(),
            every_cell,
        }
    }

    fn units(&self) -> usize {
        let config = CoverConfig::default();
        (0..self.solids.len())
            .map(|i| units(self, i, &config).len())
            .sum()
    }
}

impl CoverWorld for Offering<'_> {
    type Local<'s>
        = <Scene as CoverWorld>::Local<'s>
    where
        Self: 's;
    fn solids(&self) -> &[CoverSolid] {
        &self.solids
    }
    fn local(&self, origin: V, picks: &[usize]) -> Self::Local<'_> {
        self.scene.local(origin, picks)
    }
    fn side_cells(&self, solid: usize, max_tilt_deg: f32) -> Option<Vec<[i32; 2]>> {
        if self.every_cell {
            None
        } else {
            self.scene.side_cells(solid, max_tilt_deg)
        }
    }
}

/// As they are, with more faces on cell borders, and 50 km out.
const SHIFTS: [V; 3] = [[0.0; 3], [4.0, 0.0, 0.3], [50_000.0, 0.0, -50_000.0]];

/// The runs of every scene `build` gives, at each shift. Returns how many units the list left out.
fn same_runs(build: impl Fn() -> Vec<(String, Scene)>) -> usize {
    let config = CoverConfig::default();
    let mut left_out = 0;
    for shift in SHIFTS {
        for (name, scene) in shifted(shift, &build) {
            let (some, all) = (Offering::new(&scene, false), Offering::new(&scene, true));
            let (got, want) =
                par::with_threads(8, || (all_runs(&some, &config), all_runs(&all, &config)));
            assert!(!want.is_empty(), "{name} {shift:?}");
            assert_eq!(got.len(), want.len(), "{name} {shift:?}");
            for (got, want) in got.iter().zip(&want) {
                assert_eq!(got, want, "{name} {shift:?}");
            }
            left_out += all.units() - some.units();
        }
    }
    left_out
}

fn named(name: &str, scene: Scene) -> Vec<(String, Scene)> {
    vec![(name.to_owned(), scene)]
}

#[test]
fn fixtures_and_crowds_give_the_runs_of_every_cell() {
    let left_out = same_runs(|| {
        let mut all = every_scene();
        all.push(("terrain walls".into(), Scene::new(&walls_on_terrain())));
        let mut rng = DeterministicRng::new(0x51C1);
        all.extend((0..30).map(|case| {
            let things = crowd(&mut rng, case);
            let meshes = vec![("blocks", box_mesh(&blocks()))];
            (format!("crowd {case}"), Scene::with_meshes(&things, meshes))
        }));
        all
    });
    assert!(left_out > 1000, "{left_out}");
}

#[test]
fn the_props_and_the_long_walls_give_the_runs_of_every_cell() {
    let left_out = same_runs(|| {
        let mut all = named("props", Scene::new(&props()));
        all.extend(named("500 tiles", Scene::new(&long_wall(500))));
        all.extend(named("one box", Scene::new(&long_wall(1))));
        all
    });
    assert!(left_out > 50, "{left_out}");
}

fn mesh_scene(name: &'static str, mesh: TriangleMesh) -> Scene {
    Scene::with_meshes(&[Thing::mesh([0.0; 3], name)], vec![(name, mesh)])
}

#[test]
fn a_level_mesh_gives_the_runs_of_every_cell() {
    same_runs(|| named("level", mesh_scene("level", level())));
}

#[test]
fn a_dense_mesh_gives_the_runs_of_every_cell() {
    same_runs(|| {
        let things = [ground(60.0), Thing::mesh([0.0; 3], "dense")];
        named(
            "dense",
            Scene::with_meshes(&things, vec![("dense", dense())]),
        )
    });
}

/// Wide blocks on a floor: each face has cells no other face reaches.
#[test]
fn wide_platforms_give_the_runs_of_every_cell() {
    let left_out = same_runs(|| {
        let platform =
            |yaw: f32| Thing::cuboid([0.0, 1.0, 0.0], [30.0, 1.0, 30.0]).turned([0.0, yaw, 0.0]);
        let soup = box_mesh(&[([-30.0, 0.0, -30.0], [30.0, 2.0, 30.0])]);
        let mut all = named("square", Scene::new(&[ground(80.0), platform(0.0)]));
        all.extend(named("turned", Scene::new(&[ground(80.0), platform(31.0)])));
        let things = [ground(80.0), Thing::mesh([0.0; 3], "block")];
        all.extend(named(
            "mesh",
            Scene::with_meshes(&things, vec![("block", soup)]),
        ));
        all
    });
    assert!(left_out > 50, "{left_out}");
}

/// A mesh wall facing `+x` at `x + w`, a flat roof reaching 20 m back from it: no other face
/// lists the cells about the wall.
fn roofed_wall(x: f32, w: f32) -> Scene {
    let mesh = TriangleMesh {
        hash: 5,
        vertices: vec![
            [w, 0.0, -20.0],
            [w, 2.0, -20.0],
            [w, 0.0, 20.0],
            [w, 2.0, 20.0],
            [w - 20.0, 2.0, 0.0],
        ],
        triangles: vec![[0, 1, 2], [1, 3, 2], [1, 4, 3]],
        ..TriangleMesh::default()
    };
    let ground = Thing::cuboid([x + w, -0.5, 0.0], [40.0, 0.5, 30.0]).scenery();
    let things = [ground, Thing::mesh([x, 0.0, 0.0], "wall")];
    Scene::with_meshes(&things, vec![("wall", mesh)])
}

/// The wall is within rounding of a cell's border: posed about the list's origin it is on the
/// border, about a cell's own it is just short of it. Both cells are then worked from, as when
/// every cell is; without the view's margin the list has only one of them.
#[test]
fn a_face_within_rounding_of_a_border_is_worked_from_both_cells() {
    let config = CoverConfig::default();
    // `(x, w)` bits, with `x + w` at 48 and at 32.
    for (x, w) in [(0x4116_d5ee, 0x421a_4a84), (0x4124_215f, 0x41ad_ef50)] {
        let scene = roofed_wall(f32::from_bits(x), f32::from_bits(w));
        let runs = |every_cell| {
            let mut world = Offering::new(&scene, every_cell);
            world.solids[0].offers = false;
            all_runs(&world, &config)
        };
        let want = runs(true);
        assert!(want.iter().any(|r| r.outward[0] > 0.9), "{want:#?}");
        assert_eq!(runs(false), want, "{x:#x} {w:#x}");
    }
}

#[test]
fn a_100_km_ground_box_is_cut_along_its_rim_only() {
    // Its faces are 4 m from a cell's border, past any margin: cells -3126 to 3125.
    let scene = Scene::new(&[ground(50_004.0)]);
    let n = 3126 + 3125 + 1;
    assert_eq!(Offering::new(&scene, false).units(), 4 * n - 4);
}

#[test]
fn a_flat_mesh_has_no_cell_however_large() {
    let mut mesh = TriangleMesh {
        hash: 3,
        ..TriangleMesh::default()
    };
    mesh.vertices = [[-1.0, -1.0], [-1.0, 1.0], [1.0, -1.0], [1.0, 1.0]]
        .map(|[x, z]: [f32; 2]| [x * 5_000.0, 0.0, z * 5_000.0])
        .to_vec();
    mesh.triangles = vec![[0, 1, 2], [2, 1, 3]];
    let scene = mesh_scene("flat", mesh);
    assert_eq!(Offering::new(&scene, false).units(), 0);
}
