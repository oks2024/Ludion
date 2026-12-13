//! The walls of P1 to P3 and the uneven ground of P6, shared with the order test.

use ludion_core::math::sin_cos;
use ludion_core::rng::DeterministicRng;
use ludion_cover::{CoverConfig, Place, Run, all_runs};
use ludion_physics::TriangleMesh;
use ludion_spatial::{CompoundPart, Shape};

use super::{Scene, Thing, V, box_mesh, ground, ramp_along_wall, range, stairs_along_wall};

/// The thickness of every wall here; its front face is `z = 0` before it is turned.
pub const THICK: f32 = 0.3;

// --- P1: a window three ways --------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Boxes,
    Compound,
    Mesh,
}

pub const KINDS: [Kind; 3] = [Kind::Boxes, Kind::Compound, Kind::Mesh];

/// A wall 2.6 m high from `x = -half` to `half`, with a window from `x = -1` to `0.5` between
/// `y = 1` and `2`; turned by `yaw` about the origin and then moved by `shift`. It is 0.25 m
/// thick, so that unturned its pieces are on the 1/256 m grid a world 50 km out holds exactly.
pub fn window(kind: Kind, half: f32, yaw: f32, shift: V) -> Scene {
    window_with(kind, half, yaw, shift, [1.0, 2.0], &[])
}

/// [`window`] with its opening from `opening[0]` to `opening[1]`, and `extra` things with it,
/// given as they stand in the world.
pub fn window_with(
    kind: Kind,
    half: f32,
    yaw: f32,
    shift: V,
    opening: [f32; 2],
    extra: &[Thing],
) -> Scene {
    let [sill, head] = opening;
    let span = |x0: f32, x1: f32, y0: f32, y1: f32| ([x0, y0, -0.25], [x1, y1, 0.0]);
    let posts_between = [
        span(-half, -1.0, 0.0, 2.6),
        span(-1.0, 0.5, 0.0, sill),
        span(-1.0, 0.5, head, 2.6),
        span(0.5, half, 0.0, 2.6),
    ];
    let bands = [
        span(-half, half, 0.0, sill),
        span(-half, -1.0, sill, head),
        span(0.5, half, sill, head),
        span(-half, half, head, 2.6),
    ];
    let (sin, cos) = sin_cos(yaw.to_radians());
    let placed = |p: V| {
        [
            p[0] * cos + p[2] * sin + shift[0],
            p[1] + shift[1],
            -p[0] * sin + p[2] * cos + shift[2],
        ]
    };
    let centre = |(min, max): (V, V)| std::array::from_fn(|i| (min[i] + max[i]) * 0.5);
    let extents = |(min, max): (V, V)| std::array::from_fn(|i| (max[i] - min[i]) * 0.5);
    let mut things = vec![Thing::cuboid([shift[0], -0.5, shift[2]], [60.0, 0.5, 60.0]).scenery()];
    let mut meshes = Vec::new();
    match kind {
        Kind::Boxes => things.extend(posts_between.into_iter().map(|piece| {
            Thing::cuboid(placed(centre(piece)), extents(piece)).turned([0.0, yaw, 0.0])
        })),
        Kind::Compound => {
            let parts = posts_between
                .into_iter()
                .map(|piece| CompoundPart {
                    translation: centre(piece),
                    rotation: [0.0; 3],
                    shape: Shape::Box {
                        half_extents: extents(piece),
                    },
                })
                .collect();
            things.push(Thing::new(shift, Shape::Compound { parts }).turned([0.0, yaw, 0.0]));
        }
        Kind::Mesh => {
            meshes.push(("window", box_mesh(&bands)));
            things.push(Thing::mesh(shift, "window").turned([0.0, yaw, 0.0]));
        }
    }
    things.extend_from_slice(extra);
    Scene::with_meshes(&things, meshes)
}

// --- P2 and P3: walls of pieces -----------------------------------------------------------------

/// One piece of a wall 2 m high (unless said): the left end of its front face, how wide, how far
/// it is turned.
#[derive(Clone, Copy, Debug)]
pub struct Piece {
    pub left: [f32; 2],
    pub width: f32,
    pub yaw: f32,
}

impl Piece {
    pub fn thing(&self) -> Thing {
        self.slab(0.0, 2.0)
    }

    pub fn slab(&self, bottom: f32, top: f32) -> Thing {
        let (sin, cos) = sin_cos(self.yaw.to_radians());
        let (along, out) = ([cos, -sin], [sin, cos]);
        let centre: [f32; 2] = std::array::from_fn(|i| {
            self.left[i] + along[i] * self.width * 0.5 - out[i] * THICK * 0.5
        });
        Thing::cuboid(
            [centre[0], (bottom + top) * 0.5, centre[1]],
            [self.width * 0.5, (top - bottom) * 0.5, THICK * 0.5],
        )
        .turned([0.0, self.yaw, 0.0])
    }
}

pub fn wall_of(pieces: &[Piece]) -> Scene {
    let mut things = vec![ground(30.0)];
    things.extend(pieces.iter().map(Piece::thing));
    Scene::new(&things)
}

pub const TILING_SEED: u64 = 0x7117;

/// The `case`th random tiling of the wall from `x = -4` to `4`: widths 0.3 to 3 m, turned up to
/// 1.5 degrees, gaps up to 0.18 m, and every face within 1.2 cm of `z = 0`, so that the whole
/// stays inside `join_offset` of any line across it.
pub fn tiling(case: usize) -> Vec<Piece> {
    let mut rng = DeterministicRng::new(TILING_SEED + case as u64);
    let mut pieces = Vec::new();
    let mut x = -4.0f32;
    loop {
        let gap = if pieces.is_empty() {
            0.0
        } else {
            range(&mut rng, 0.0, 0.18)
        };
        let left = x + gap;
        let mut width = range(&mut rng, 0.3, 3.0);
        // What would be left over is too narrow for a tile of its own.
        let last = left + width > 4.0 - 0.5;
        if last {
            width = 4.0 - left;
        }
        let most = (0.012 / (width * 0.5)).min(1.0).asin_deg().min(1.5);
        let yaw = range(&mut rng, -most, most);
        let (sin, cos) = sin_cos(yaw.to_radians());
        let slack = 0.012 - width * 0.5 * sin.abs();
        let middle = range(&mut rng, -slack, slack);
        // The left end of a face whose middle is at `middle`, its ends at the same `x`s.
        pieces.push(Piece {
            left: [left, middle + width * 0.5 * sin],
            width: width / cos,
            yaw,
        });
        if last {
            return pieces;
        }
        x = left + width;
    }
}

trait AsinDeg {
    fn asin_deg(self) -> f32;
}

impl AsinDeg for f32 {
    fn asin_deg(self) -> f32 {
        ludion_core::math::asin(self).to_degrees()
    }
}

/// Which limit a wall of P3 is put at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Limit {
    Gap,
    Offset,
    Angle,
}

/// A wall of `count` pieces (2 or 5) with `by` of `limit` at one joint: after the first piece of
/// two, after the second of five. A turned wall bends away from the front.
pub fn at_limit(limit: Limit, count: usize, by: f32) -> Vec<Piece> {
    let widths: &[f32] = match (limit, count) {
        (Limit::Angle, 2) => &[0.55, 0.55],
        (Limit::Angle, _) => &[0.275, 0.275, 0.2, 0.2, 0.2],
        (_, 2) => &[0.6; 2],
        _ => &[0.6; 5],
    };
    let joint = if count == 2 { 1 } else { 2 };
    let mut pieces = Vec::new();
    let mut at = [-1.5f32, 0.0];
    let mut yaw = 0.0f32;
    for (i, &width) in widths.iter().enumerate() {
        if i == joint {
            match limit {
                Limit::Gap => at[0] += by,
                Limit::Offset => at[1] += by,
                Limit::Angle => yaw = by,
            }
        }
        pieces.push(Piece {
            left: at,
            width,
            yaw,
        });
        let (sin, cos) = sin_cos(yaw.to_radians());
        at = [at[0] + cos * width, at[1] - sin * width];
    }
    pieces
}

/// A wall 2 m high and 4 m long with a slit `slit` wide in the middle of its upper half.
pub fn slit(slit: f32) -> Scene {
    let side = |x0: f32, x1: f32| Thing::span([x0, 1.2, -THICK], [x1, 2.0, 0.0]);
    Scene::new(&[
        ground(30.0),
        Thing::span([-2.0, 0.0, -THICK], [2.0, 1.2, 0.0]),
        side(-2.0, -slit * 0.5),
        side(slit * 0.5, 2.0),
    ])
}

/// `count` pieces of 0.6 m, each turned `degrees` further than the last.
pub fn bending(count: usize, degrees: f32) -> Vec<Piece> {
    let mut at = [-9.0f32, 4.0];
    (0..count)
        .map(|i| {
            let yaw = degrees * i as f32;
            let piece = Piece {
                left: at,
                width: 0.6,
                yaw,
            };
            let (sin, cos) = sin_cos(yaw.to_radians());
            at = [at[0] + cos * 0.6, at[1] - sin * 0.6];
            piece
        })
        .collect()
}

/// A ring of 48 boxes, faces out, turned 7.5 degrees each: small enough that two share a line, so
/// that where the loop is entered shows.
pub fn ring() -> Vec<Piece> {
    let (sin, cos) = sin_cos(3.75f32.to_radians());
    let radius = 3.0;
    (0..48)
        .map(|i| {
            // Facing out at this yaw, the next piece is the one turned a step further.
            let yaw = 7.5 * i as f32;
            let (s, c) = sin_cos(yaw.to_radians());
            let (along, out) = ([c, -s], [s, c]);
            let width = 2.0 * radius * sin;
            Piece {
                left: std::array::from_fn(|k| out[k] * radius * cos - along[k] * width * 0.5),
                width,
                yaw,
            }
        })
        .collect()
}

// --- P6: uneven ground --------------------------------------------------------------------------

pub const BUMP_SEED: u64 = 0xB0_0B;

/// A mesh of ground from `x = -6` to `6` and `z = -4` to `4`, a vertex every half metre, each up
/// to 4 cm off `y = 0`.
pub fn bumps() -> ludion_physics::TriangleMesh {
    let mut rng = DeterministicRng::new(BUMP_SEED);
    let (nx, nz) = (25u32, 17u32);
    let mut mesh = ludion_physics::TriangleMesh {
        hash: 2,
        ..Default::default()
    };
    for i in 0..nx {
        for j in 0..nz {
            let y = range(&mut rng, -0.04, 0.04);
            mesh.vertices
                .push([-6.0 + 0.5 * i as f32, y, -4.0 + 0.5 * j as f32]);
        }
    }
    for i in 0..nx - 1 {
        for j in 0..nz - 1 {
            let at = i * nz + j;
            mesh.triangles.push([at, at + 1, at + nz]);
            mesh.triangles.push([at + nz, at + 1, at + nz + 1]);
        }
    }
    mesh
}

/// A wall from `x = -3` to `3` with its top at `top`, standing on [`bumps`].
pub fn wall_on_bumps(top: f32) -> Scene {
    Scene::with_meshes(
        &[
            Thing::mesh([0.0; 3], "bumps").scenery(),
            Thing::span([-3.0, -0.5, -THICK], [3.0, top, 0.0]),
        ],
        vec![("bumps", bumps())],
    )
}

/// A wall from `x = -2` to `2` whose front face leans 20 degrees back, over a floor climbing 8
/// degrees toward `+x`; opposite, a wall turned to leave just the room that is probed: a body
/// `2 * join_offset` out from where it touches the face, and 5 mm.
pub fn leaning_corridor() -> Scene {
    let config = CoverConfig::default();
    let (lean_sin, lean_cos) = sin_cos(20f32.to_radians());
    let lean = lean_sin / lean_cos;
    let (sin, cos) = sin_cos(8f32.to_radians());
    let mid = 0.35;
    // The face is at `z = -y * lean`.
    let wall = Thing::cuboid([0.0, 1.5, -0.5 / lean_cos - 1.5 * lean], [2.0, 2.0, 0.5])
        .turned([-20.0, 0.0, 0.0]);
    let ramp = Thing::cuboid([0.25 * sin, mid - 0.25 * cos, 0.5], [3.0, 0.25, 2.5])
        .turned([0.0, 0.0, 8.0])
        .scenery();
    // A body touching a face that leans back stands `clearance` out from it at the floor.
    let clearance = config.radius * (1.0 - lean_sin) / lean_cos;
    let face = -mid * lean + clearance + 2.0 * config.join_offset + config.radius + 0.005;
    let yaw = ludion_core::math::atan(sin / cos * lean);
    let (yaw_sin, yaw_cos) = sin_cos(yaw);
    let opposite = Thing::cuboid(
        [0.25 * yaw_sin, 2.0, face + 0.25 * yaw_cos],
        [2.5, 2.0, 0.25],
    )
    .turned([0.0, yaw.to_degrees(), 0.0])
    .scenery();
    Scene::new(&[ground(20.0), ramp, wall, opposite])
}

pub const TERRAIN_SEED: u64 = 0x7E44;

/// A heightfield 20 m square with a vertex every metre, climbing 4 degrees toward `+x` with bumps
/// of 8 cm, and on it walls 1 m and 2.4 m high, a crate and a barrel.
pub fn walls_on_terrain() -> Vec<Thing> {
    const N: u32 = 21;
    let mut rng = DeterministicRng::new(TERRAIN_SEED);
    let (sin, cos) = sin_cos(4f32.to_radians());
    let heights: Vec<f32> = (0..N * N)
        .map(|i| (i % N) as f32 * sin / cos - 10.0 * sin / cos + range(&mut rng, -0.08, 0.08))
        .collect();
    let terrain = Shape::Heightfield {
        rows: N,
        cols: N,
        heights,
        scale: [20.0, 1.0, 20.0],
    };
    let barrel = Shape::Cylinder {
        half_height: 0.6,
        radius: 0.5,
    };
    vec![
        Thing::new([0.0; 3], terrain).scenery(),
        Thing::span([-6.0, -1.0, -0.3], [-1.0, 0.8, 0.0]),
        Thing::span([1.0, -1.0, -0.3], [6.0, 2.8, 0.0]),
        Thing::cuboid([-2.0, 0.3, 4.0], [1.0, 0.8, 0.3]).turned([0.0, 25.0, 0.0]),
        Thing::new([3.0, 0.5, -4.0], barrel),
    ]
}

// --- every fixture ------------------------------------------------------------------------------

/// The runs of the scenes above and of P6's ramp and stairs, with a name each.
pub fn every_fixture(config: &CoverConfig) -> Vec<(String, Vec<Run>)> {
    every_scene()
        .into_iter()
        .map(|(name, scene)| (name, all_runs(&scene, config)))
        .collect()
}

pub fn every_scene() -> Vec<(String, Scene)> {
    let mut all: Vec<(String, Scene)> = Vec::new();
    for kind in KINDS {
        for (half, yaw) in [(3.0, 0.0), (3.0, 17.0), (25.0, 0.0)] {
            let name = format!("window {kind:?} {half} {yaw}");
            all.push((name, window(kind, half, yaw, [0.0; 3])));
        }
    }
    for case in 0..30 {
        all.push((format!("tiling {case}"), wall_of(&tiling(case))));
    }
    for (limit, values) in [
        (Limit::Gap, [0.19, 0.21]),
        (Limit::Offset, [0.049, 0.051]),
        (Limit::Angle, [9.9, 10.1]),
    ] {
        for count in [2, 5] {
            for by in values {
                let name = format!("{limit:?} {count} {by}");
                all.push((name, wall_of(&at_limit(limit, count, by))));
            }
        }
    }
    for width in [0.19, 0.21, 0.55] {
        all.push((format!("slit {width}"), slit(width)));
    }
    all.push(("ramp".into(), Scene::new(&ramp_along_wall(3.2))));
    all.push(("stairs".into(), Scene::new(&stairs_along_wall(2.25))));
    for top in [1.1, 1.7, 1.9] {
        all.push((format!("bumps {top}"), wall_on_bumps(top)));
    }
    all.push(("leaning".into(), leaning_corridor()));
    all.push(("ring".into(), wall_of(&ring())));
    all.push(("bending".into(), wall_of(&bending(30, 1.0))));
    all
}

// --- the bench scenes ---------------------------------------------------------------------------

pub const BENCH_SEED: u64 = 0xBE_4C;

/// A: 500 props on a flat floor 100 x 100 m, one in each cell of a 25 x 20 grid so that none
/// overlap: 350 boxes 0.5 to 3 m (half of them yawed), 50 barrels, 50 L-shaped compounds and 50
/// six-sided convex frustums.
pub fn props() -> Vec<Thing> {
    let mut rng = DeterministicRng::new(BENCH_SEED);
    let mut things = vec![ground(50.0)];
    for i in 0..500 {
        let x = -48.0 + 4.0 * (i % 25) as f32 + range(&mut rng, -0.05, 0.05);
        let z = -47.5 + 5.0 * (i / 25) as f32 + range(&mut rng, -0.3, 0.3);
        let yaw = range(&mut rng, -180.0, 180.0);
        things.push(match i % 10 {
            0..=6 => {
                let half = [
                    range(&mut rng, 0.25, 1.5),
                    range(&mut rng, 0.25, 1.5),
                    range(&mut rng, 0.25, 0.75),
                ];
                let turn = if i % 2 == 0 { yaw } else { 0.0 };
                Thing::cuboid([x, half[1], z], half).turned([0.0, turn, 0.0])
            }
            7 => {
                let (half_height, radius) = (range(&mut rng, 0.4, 0.7), range(&mut rng, 0.3, 0.6));
                let shape = Shape::Cylinder {
                    half_height,
                    radius,
                };
                Thing::new([x, half_height, z], shape)
            }
            8 => {
                let h = range(&mut rng, 0.4, 1.2);
                let part = |translation, half_extents| CompoundPart {
                    translation,
                    rotation: [0.0; 3],
                    shape: Shape::Box { half_extents },
                };
                let parts = vec![
                    part([0.0, 0.0, -0.6], [1.2, h, 0.3]),
                    part([0.9, 0.0, 0.3], [0.3, h, 0.6]),
                ];
                Thing::new([x, h, z], Shape::Compound { parts }).turned([0.0, yaw, 0.0])
            }
            _ => {
                let (h, r) = (range(&mut rng, 0.3, 1.0), range(&mut rng, 0.5, 1.3));
                let points = (0..12)
                    .map(|k| {
                        let (sin, cos) = sin_cos((60.0 * (k % 6) as f32).to_radians());
                        let (y, r) = if k < 6 { (-h, r) } else { (h, r * 0.85) };
                        [r * cos, y, r * sin]
                    })
                    .collect();
                Thing::new([x, h, z], Shape::Convex { points }).turned([0.0, yaw, 0.0])
            }
        });
    }
    things
}

/// Adds the surface of an axis box to `mesh`, wound outward, each face cut into quads no wider
/// than `cell`, and every vertex then passed through `place`.
fn fine_box(mesh: &mut TriangleMesh, min: V, max: V, cell: f32, place: impl Fn(V) -> V) {
    let corner =
        |i: u32| -> V { std::array::from_fn(|k| if i >> k & 1 == 1 { max[k] } else { min[k] }) };
    for q in [
        [0u32, 4, 6, 2],
        [1, 3, 7, 5],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 2, 3, 1],
        [4, 5, 7, 6],
    ] {
        let [a, b, _, d] = q.map(corner);
        let count = |to: V| {
            let long: f32 = (0..3).map(|k| (to[k] - a[k]).abs()).sum();
            (long / cell).ceil().max(1.0) as u32
        };
        let (nu, nv) = (count(b), count(d));
        let at = |i: u32, j: u32| -> V {
            std::array::from_fn(|k| {
                let (to, i, n) = if b[k] != a[k] {
                    (b[k], i, nu)
                } else if d[k] != a[k] {
                    (d[k], j, nv)
                } else {
                    return a[k];
                };
                if i == n {
                    to
                } else {
                    a[k] + (to - a[k]) * (i as f32 / n as f32)
                }
            })
        };
        let base = mesh.vertices.len() as u32;
        for i in 0..=nu {
            for j in 0..=nv {
                mesh.vertices.push(place(at(i, j)));
            }
        }
        for i in 0..nu {
            for j in 0..nv {
                let p = base + i * (nv + 1) + j;
                let across = p + nv + 1;
                mesh.triangles.push([p, across, across + 1]);
                mesh.triangles.push([p, across + 1, p + 1]);
            }
        }
    }
}

/// B: one mesh for a whole level 96 x 96 m: a floor, four outer walls, a 5 x 5 grid of rooms'
/// walls of which every other one has a window, 64 pillars and 8 ramps.
pub fn level() -> TriangleMesh {
    const CELL_SIZE: f32 = 0.28;
    let mut mesh = TriangleMesh {
        hash: 3,
        ..TriangleMesh::default()
    };
    let same = |p: V| p;
    let mut add = |min: V, max: V| fine_box(&mut mesh, min, max, CELL_SIZE, same);
    for (min, max) in [
        ([-48.0, -0.5, -48.5], [48.0, 2.5, -48.0]),
        ([-48.0, -0.5, 48.0], [48.0, 2.5, 48.5]),
        ([-48.5, -0.5, -48.0], [-48.0, 2.5, 48.0]),
        ([48.0, -0.5, -48.0], [48.5, 2.5, 48.0]),
    ] {
        add(min, max);
    }
    // Walls 8 m long between the rooms, a doorway's width left at each end.
    for i in 0..4 {
        for j in 0..5 {
            let line = -28.8 + 19.2 * i as f32;
            let start = -44.0 + 19.2 * j as f32;
            for turned in [false, true] {
                let mut span = |from: f32, to: f32, low: f32, high: f32| {
                    if turned {
                        add([line, low, from], [line + 0.3, high, to]);
                    } else {
                        add([from, low, line], [to, high, line + 0.3]);
                    }
                };
                if (i + j) % 2 == 0 {
                    span(start, start + 3.0, 0.0, 2.6);
                    span(start + 3.0, start + 5.0, 0.0, 1.0);
                    span(start + 3.0, start + 5.0, 2.0, 2.6);
                    span(start + 5.0, start + 8.0, 0.0, 2.6);
                } else {
                    span(start, start + 8.0, 0.0, 1.1);
                }
            }
        }
    }
    for i in 0..8 {
        for j in 0..8 {
            let [x, z] = [-40.0 + 11.4 * i as f32, -40.0 + 11.4 * j as f32];
            add([x, 0.0, z], [x + 0.6, 3.0, z + 0.6]);
        }
    }
    let (sin, cos) = sin_cos(15f32.to_radians());
    for i in 0..8 {
        let at = [
            -38.0 + 19.2 * (i % 4) as f32,
            0.0,
            -36.0 + 38.4 * (i / 4) as f32,
        ];
        let ramp = |p: V| {
            [
                at[0] + p[0] * cos - p[1] * sin,
                at[1] + p[0] * sin + p[1] * cos,
                at[2] + p[2],
            ]
        };
        fine_box(
            &mut mesh,
            [0.0, -0.3, 0.0],
            [5.0, 0.0, 2.0],
            CELL_SIZE,
            ramp,
        );
    }
    fine_box(
        &mut mesh,
        [-48.0, -0.5, -48.0],
        [48.0, 0.0, 48.0],
        0.75,
        same,
    );
    mesh
}

/// C: a heightfield 1 km square with a vertex every metre, hills up to some 20 m, 120 banks 1.5
/// to 3 m high that rise within one cell, and 100 props on it.
pub fn country(terrain_offers: bool) -> Vec<Thing> {
    const N: usize = 1001;
    let mut rng = DeterministicRng::new(BENCH_SEED);
    let mut heights = vec![0.0f32; N * N];
    for (i, h) in heights.iter_mut().enumerate() {
        let [x, z] = [(i % N) as f32 - 500.0, (i / N) as f32 - 500.0];
        *h = 8.0 * sin_cos(x / 47.0).0 * sin_cos(z / 61.0).1
            + 6.0 * sin_cos((x + z) / 97.0).0
            + 3.0 * sin_cos((x - 2.0 * z) / 41.0).1;
    }
    for _ in 0..120 {
        let centre = [
            range(&mut rng, -450.0, 450.0),
            range(&mut rng, -450.0, 450.0),
        ];
        let (sin, cos) = sin_cos(range(
            &mut rng,
            -core::f32::consts::PI,
            core::f32::consts::PI,
        ));
        let (half, high) = (range(&mut rng, 10.0, 30.0), range(&mut rng, 1.5, 3.0));
        let [cx, cz] = centre.map(|c| (c + 500.0) as usize);
        for row in cz.saturating_sub(40)..(cz + 40).min(N) {
            for col in cx.saturating_sub(40)..(cx + 40).min(N) {
                let p = [
                    col as f32 - 500.0 - centre[0],
                    row as f32 - 500.0 - centre[1],
                ];
                let along = p[0] * cos + p[1] * sin;
                let across = p[1] * cos - p[0] * sin;
                let ends = ((half - along.abs()) / 4.0).clamp(0.0, 1.0);
                // Up in a metre, flat for two, down over six.
                let profile = across.clamp(0.0, 1.0).min(((9.0 - across) / 6.0).max(0.0));
                heights[row * N + col] += high * ends * profile;
            }
        }
    }
    let at = |x: f32, z: f32| heights[(z + 500.0) as usize * N + (x + 500.0) as usize];
    let mut props = Vec::new();
    for i in 0..100 {
        let x = -450.0 + 100.0 * (i % 10) as f32 + range(&mut rng, -20.0, 20.0).round();
        let z = -450.0 + 100.0 * (i / 10) as f32 + range(&mut rng, -20.0, 20.0).round();
        let half = [
            range(&mut rng, 0.5, 2.0),
            range(&mut rng, 0.8, 1.3),
            range(&mut rng, 0.3, 1.0),
        ];
        let yaw = range(&mut rng, -180.0, 180.0);
        props.push(Thing::cuboid([x, at(x, z) + half[1] - 0.4, z], half).turned([0.0, yaw, 0.0]));
    }
    let terrain = Shape::Heightfield {
        rows: N as u32,
        cols: N as u32,
        heights,
        scale: [1000.0, 1.0, 1000.0],
    };
    let mut ground = Thing::new([0.0; 3], terrain);
    ground.offers = terrain_offers;
    let mut things = vec![ground];
    things.extend(props);
    things
}

/// D: a wall 250 m long and 2 m high, as `tiles` abutting boxes, on a flat floor.
pub fn long_wall(tiles: usize) -> Vec<Thing> {
    let width = 250.0 / tiles as f32;
    let mut things = vec![ground(130.0)];
    things.extend((0..tiles).map(|i| {
        let x = -125.0 + width * i as f32;
        Thing::span([x, 0.0, -THICK], [x + width, 2.0, 0.0])
    }));
    things
}

/// E: one mesh of 20 columns of 500 sides each and a curved wall of 5 000 facets on each face.
pub fn dense() -> TriangleMesh {
    let mut mesh = TriangleMesh {
        hash: 4,
        ..TriangleMesh::default()
    };
    // `quads` joins two rows of vertices, facing `(b - a) x` the way the rows run.
    let quads = |mesh: &mut TriangleMesh, a: u32, b: u32, steps: u32, wrap: bool| {
        for i in 0..steps {
            let j = if wrap { (i + 1) % steps } else { i + 1 };
            mesh.triangles.push([a + i, b + i, b + j]);
            mesh.triangles.push([a + i, b + j, a + j]);
        }
    };
    let row = |mesh: &mut TriangleMesh, count: u32, at: &dyn Fn(u32) -> V| {
        let base = mesh.vertices.len() as u32;
        mesh.vertices.extend((0..count).map(at));
        base
    };
    for c in 0..20 {
        let centre = [-18.0 + 9.0 * (c % 5) as f32, -12.0 + 8.0 * (c / 5) as f32];
        let ring = |y: f32| {
            move |i: u32| {
                let (sin, cos) = sin_cos((0.72 * i as f32).to_radians());
                [centre[0] + cos, y, centre[1] + sin]
            }
        };
        let low = row(&mut mesh, 500, &ring(0.0));
        let high = row(&mut mesh, 500, &ring(2.5));
        let middle = row(&mut mesh, 1, &|_| [centre[0], 2.5, centre[1]]);
        quads(&mut mesh, low, high, 500, true);
        for i in 0..500 {
            mesh.triangles
                .push([high + i, middle, high + (i + 1) % 500]);
        }
    }
    // An arc of 150 degrees, 40 m out from `[0, -15]`, 0.3 m thick.
    let arc = |radius: f32, y: f32| {
        move |i: u32| {
            let (sin, cos) = sin_cos((15.0 + 0.03 * i as f32).to_radians());
            [radius * cos, y, -15.0 + radius * sin]
        }
    };
    let [inner_low, inner_high, outer_low, outer_high] =
        [(40.0, 0.0), (40.0, 2.0), (40.3, 0.0), (40.3, 2.0)]
            .map(|(radius, y)| row(&mut mesh, 5001, &arc(radius, y)));
    quads(&mut mesh, inner_high, inner_low, 5000, false);
    quads(&mut mesh, outer_low, outer_high, 5000, false);
    quads(&mut mesh, outer_high, inner_high, 5000, false);
    for (i, turned) in [(0, true), (5000, false)] {
        let [a, b, c, d] = [inner_low, outer_low, outer_high, inner_high].map(|r| r + i);
        let cap = if turned { [a, d, c, b] } else { [a, b, c, d] };
        mesh.triangles.push([cap[0], cap[1], cap[2]]);
        mesh.triangles.push([cap[0], cap[2], cap[3]]);
    }
    mesh
}

// --- reading places -----------------------------------------------------------------------------

/// The places whose side faces `outward`, that is whose `facing` is its opposite.
pub fn front(places: &[Place], outward: [f32; 2]) -> Vec<&Place> {
    places
        .iter()
        .filter(|p| p.facing[0] * outward[0] + p.facing[1] * outward[1] < -0.95)
        .collect()
}

/// The same, by ascending `a` along the side.
pub fn in_order(places: &[Place], outward: [f32; 2]) -> Vec<&Place> {
    let mut found = front(places, outward);
    let along = [outward[1], -outward[0]];
    found.sort_by(|p, q| {
        let t = |p: &Place| p.a[0] * along[0] + p.a[2] * along[1];
        t(p).total_cmp(&t(q))
    });
    found
}
