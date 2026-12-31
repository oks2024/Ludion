//! `merged_face` against the recursion it replaced, kept here as the reference.

use ludion_core::math::{cos, sin, sqrt};
use ludion_core::rng::DeterministicRng;
use rapier3d::parry::shape::SharedShape;

use super::{FLAT, Hull, cross, dot, from_vector, scale, sub, unit};
use crate::world::to_vector;

/// The recursive `merged_face`, and the depth of its deepest call (1 for a ring it does not split).
fn recursive(hull: &mut Hull, ring: &[u32], normal: [f32; 3]) -> usize {
    let at = |i: u32| hull.verts[i as usize];
    let (Some(&first), Some(&last)) = (ring.first(), ring.last()) else {
        return 1;
    };
    if ring.len() < 3 {
        return 1;
    }
    let flat = ring
        .iter()
        .all(|&i| dot(normal, sub(at(i), at(first))).abs() <= FLAT);
    if flat {
        hull.face(ring, normal, false);
        return 1;
    }
    let outward = |i: u32| {
        let n = unit(cross(sub(at(i), at(first)), sub(at(last), at(first))))?;
        Some(if dot(n, normal) < 0.0 {
            scale(n, -1.0)
        } else {
            n
        })
    };
    let mut apex = 1;
    for k in 2..ring.len() - 1 {
        if outward(ring[apex]).is_none_or(|n| dot(n, sub(at(ring[k]), at(first))) > 0.0) {
            apex = k;
        }
    }
    if let Some(n) = outward(ring[apex]) {
        hull.face(&[first, ring[apex], last], n, false);
    }
    let left = recursive(hull, &ring[..=apex], normal);
    let right = recursive(hull, &ring[apex..], normal);
    1 + left.max(right)
}

/// Every bit of a hull the face builder writes.
fn bits(hull: &Hull) -> impl PartialEq + std::fmt::Debug {
    let point = |v: [f32; 3]| v.map(f32::to_bits);
    let faces: Vec<_> = hull
        .faces
        .iter()
        .map(|f| (f.first, f.len, point(f.normal), f.offset.to_bits(), f.round))
        .collect();
    let verts: Vec<_> = hull.verts.iter().map(|&v| point(v)).collect();
    (verts, hull.index.clone(), faces, hull.axis.is_none())
}

#[derive(Default)]
struct Tally {
    hulls: usize,
    rings: usize,
    split: usize,
    deepest: usize,
}

impl Tally {
    /// Builds `rings` over `verts` both ways and compares the two hulls.
    fn compare(&mut self, verts: &[[f32; 3]], rings: &[(Vec<u32>, [f32; 3])]) {
        let empty = || Hull {
            verts: verts.to_vec(),
            ..Hull::default()
        };
        let (mut expected, mut built) = (empty(), empty());
        for (ring, normal) in rings {
            let depth = recursive(&mut expected, ring, *normal);
            built.merged_face(ring, *normal);
            self.rings += 1;
            self.split += usize::from(depth > 1);
            self.deepest = self.deepest.max(depth);
        }
        assert_eq!(bits(&built), bits(&expected), "hull {}", self.hulls);
        self.hulls += 1;
    }

    /// The faces parry merges for the hull of `points`, as [`super::hull`] reads them.
    fn convex(&mut self, points: &[[f32; 3]]) -> usize {
        let points: Vec<_> = points.iter().map(|&p| to_vector(p)).collect();
        let Some(shape) = SharedShape::convex_hull(&points) else {
            return 0;
        };
        let convex = shape.as_convex_polyhedron().expect("a convex hull");
        let verts: Vec<_> = convex.points().iter().map(|&p| from_vector(p)).collect();
        let rings: Vec<_> = convex
            .faces()
            .iter()
            .map(|face| {
                let first = face.first_vertex_or_edge as usize;
                let run = first..first + face.num_vertices_or_edges as usize;
                let ring = convex.vertices_adj_to_face()[run].to_vec();
                (ring, from_vector(face.normal))
            })
            .collect();
        self.compare(&verts, &rings);
        rings.len()
    }
}

/// `count` points spread evenly over a sphere of radius 1.
fn even_sphere(count: u16) -> Vec<[f32; 3]> {
    let golden = std::f32::consts::PI * (3.0 - sqrt(5.0));
    (0..count)
        .map(|i| {
            let y = 1.0 - 2.0 * (f32::from(i) + 0.5) / f32::from(count);
            let ring = sqrt(1.0 - y * y);
            let angle = golden * f32::from(i);
            [ring * cos(angle), y, ring * sin(angle)]
        })
        .collect()
}

#[test]
fn convex_hulls_split_as_the_recursion_did() {
    let mut tally = Tally::default();
    let mut rng = DeterministicRng::new(1);
    let mut unit_range = move || rng.next_f32() * 2.0 - 1.0;
    for case in 0..3000 {
        let count = 4 + case % 197;
        // Round, flat, long, and round with the points pushed onto a coarse grid.
        let stretch = [
            [1.0, 1.0, 1.0],
            [2.0, 1e-3, 2.0],
            [50.0, 0.2, 0.2],
            [1.0, 1.0, 1.0],
        ][case % 4];
        let points: Vec<[f32; 3]> = (0..count)
            .map(|_| {
                let p: [f32; 3] = std::array::from_fn(|_| unit_range());
                let length = sqrt(dot(p, p)).max(1e-3);
                std::array::from_fn(|i| {
                    let v = p[i] / length * stretch[i];
                    if case % 4 == 3 {
                        (v * 4.0).round() / 4.0 + p[(i + 1) % 3] * 1e-4
                    } else {
                        v
                    }
                })
            })
            .collect();
        tally.convex(&points);
    }
    for count in [1000, 4000, 16_000] {
        assert!(tally.convex(&even_sphere(count)) > 0, "{count} points");
    }
    assert_eq!(tally.convex(&even_sphere(18_500)), 0);
    println!(
        "{} hulls, {} rings, {} split, depth {}",
        tally.hulls, tally.rings, tally.split, tally.deepest
    );
    assert!(tally.hulls > 2900, "{} hulls", tally.hulls);
    assert!(tally.split > 100, "{} rings split", tally.split);
}

#[test]
fn hand_made_rings_split_as_the_recursion_did() {
    let mut tally = Tally::default();
    let z = [0.0, 0.0, 1.0];
    let bent = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.1],
        [2.0, 1.0, 0.3],
        [1.0, 2.0, 0.2],
        [0.0, 1.0, -0.1],
    ];
    let line = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [3.0, 0.0, 0.2],
        [1.0, 1.0, 0.1],
    ];
    let nan = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.1],
        [f32::NAN, 1.0, 0.3],
        [1.0, 2.0, f32::NAN],
        [0.0, 1.0, -0.1],
    ];
    for verts in [bent, line, nan] {
        for normal in [z, [0.0; 3], [f32::NAN, 0.0, 1.0]] {
            for ring in [
                vec![0, 1, 2, 3, 4],
                vec![0, 0, 1, 2, 2, 3, 4, 4],
                vec![2, 3, 4, 0, 1],
                vec![0, 1, 2, 3, 2, 1, 4],
                vec![0, 1],
                vec![],
            ] {
                tally.compare(&verts, &[(ring, normal)]);
            }
        }
        // Several rings into one hull.
        tally.compare(&verts, &[(vec![0, 1, 2, 3], z), (vec![0, 3, 4], z)]);
    }
    let mut rng = DeterministicRng::new(2);
    for case in 0..2000 {
        let verts: Vec<[f32; 3]> = (0..3 + case % 40)
            .map(|_| std::array::from_fn(|_| (rng.next_f32() * 8.0).floor() * 0.25))
            .collect();
        let ring: Vec<u32> = (0..verts.len() as u32).collect();
        tally.compare(&verts, &[(ring, z)]);
    }
    println!(
        "{} hulls, {} rings, {} split, depth {}",
        tally.hulls, tally.rings, tally.split, tally.deepest
    );
    assert!(tally.split > 1000, "{} rings split", tally.split);
}

/// A ring rising steadily off its plane, which splits one corner at a time.
fn rising(corners: u32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let verts = (0..corners)
        .map(|i| {
            let angle = std::f32::consts::PI * i as f32 / corners as f32;
            [cos(angle), sin(angle), i as f32 * 1e-3]
        })
        .collect();
    (verts, (0..corners).collect())
}

#[test]
#[allow(clippy::disallowed_methods)] // a thread for its small stack, not for parallel work
fn a_deep_split_runs_on_a_small_stack() {
    const CORNERS: u32 = 1500;
    const STACK: usize = 64 << 10;
    let (verts, ring) = rising(CORNERS);
    let z = [0.0, 0.0, 1.0];
    // The reference recursion needs a stack this test's thread has.
    let mut expected = Hull {
        verts: verts.clone(),
        ..Hull::default()
    };
    let depth = recursive(&mut expected, &ring, z);
    println!("depth {depth} on a stack of {STACK} bytes");
    assert!(depth >= 1000, "depth {depth}");
    let built = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            let mut hull = Hull {
                verts,
                ..Hull::default()
            };
            hull.merged_face(&ring, z);
            hull
        })
        .expect("a thread")
        .join()
        .expect("the split ends");
    assert_eq!(bits(&built), bits(&expected));
}
