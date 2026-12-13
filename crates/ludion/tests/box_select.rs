//! Acceptance tests for `ludion::box_select`: over 2,000 items, `select_in_screen_rect` equals a
//! `world_to_pixel` check of every centre (plus, for an orthographic camera, the in-front test)
//! for a perspective and an orthographic camera, exact edges included.

use ludion::box_select::{ScreenCamera, ScreenRect, select_in_screen_rect};
use ludion::math::glam::{Mat4, Quat, Vec3};
use ludion::math::{Projection, euler_xyz_degrees_to_quat, mat4_inverse, world_to_pixel};
use ludion::prelude::spatial3d::{Filter, Handle, Index3d, Item, Volume};
use ludion_core::rng::DeterministicRng;

const ITEMS: u32 = 2_000;
const BEHIND: u32 = 50;
const VIEWPORT: (u32, u32) = (1920, 1080);
const EYE: [f32; 3] = [100.0, 80.0, 260.0];

fn perspective() -> ScreenCamera {
    ScreenCamera {
        translation: EYE,
        rotation_deg: [-30.0, 4.0, 0.0],
        projection: Projection::Perspective { fov_y_deg: 50.0 },
        near: 0.1,
        far: 1_000.0,
        viewport: VIEWPORT,
    }
}

fn orthographic() -> ScreenCamera {
    ScreenCamera {
        rotation_deg: [-35.0, -3.0, 0.0],
        projection: Projection::Orthographic { height: 220.0 },
        ..perspective()
    }
}

fn cameras() -> [(&'static str, ScreenCamera); 2] {
    [
        ("perspective", perspective()),
        ("orthographic", orthographic()),
    ]
}

/// The camera's view matrix, built as `ludion::math` builds it.
fn view(camera: &ScreenCamera) -> Mat4 {
    let quat = Quat::from_array(euler_xyz_degrees_to_quat(camera.rotation_deg));
    mat4_inverse(Mat4::from_rotation_translation(
        quat,
        Vec3::from_array(camera.translation),
    ))
}

fn in_front(camera: &ScreenCamera, c: [f32; 3]) -> bool {
    (view(camera) * Vec3::from_array(c).extend(1.0)).z < 0.0
}

/// The pixel the reference sees for `c`: `world_to_pixel`, and in front for an orthographic camera.
fn pixel(camera: &ScreenCamera, c: [f32; 3]) -> Option<[f32; 2]> {
    let ortho = matches!(camera.projection, Projection::Orthographic { .. });
    if ortho && !in_front(camera, c) {
        return None;
    }
    world_to_pixel(
        camera.translation,
        camera.rotation_deg,
        camera.projection,
        camera.near,
        camera.far,
        c,
        camera.viewport,
    )
}

fn reference(index: &Index3d, camera: &ScreenCamera, rect: ScreenRect, layers: u32) -> Vec<Handle> {
    let r = ScreenRect::from_drag(rect.min, rect.max);
    let mut out: Vec<Handle> = index
        .items()
        .iter()
        .filter(|item| item.layers & layers != 0)
        .filter(|item| {
            pixel(camera, item.volume.center()).is_some_and(|p| {
                r.min[0] <= p[0] && p[0] <= r.max[0] && r.min[1] <= p[1] && p[1] <= r.max[1]
            })
        })
        .map(|item| item.handle)
        .collect();
    out.sort_unstable();
    out
}

fn select(index: &Index3d, camera: &ScreenCamera, rect: ScreenRect, layers: u32) -> Vec<Handle> {
    let mut out = vec![Handle::slot(9_999, 0)];
    select_in_screen_rect(index, camera, rect, &Filter::new(layers), &mut out);
    out
}

fn rf(rng: &mut DeterministicRng, lo: f32, hi: f32) -> f32 {
    lo + rng.next_f32() * (hi - lo)
}

/// The camera's forward axis (−Z rotated), for placing items behind it.
fn forward(camera: &ScreenCamera) -> [f32; 3] {
    let quat = Quat::from_array(euler_xyz_degrees_to_quat(camera.rotation_deg));
    (quat * Vec3::new(0.0, 0.0, -1.0)).to_array()
}

/// 2,000 items, spheres and boxes on layers 1 and 2: most on a 200×200 field, `BEHIND` of them
/// behind both cameras.
fn items() -> Vec<Item> {
    let mut rng = DeterministicRng::new(0x0018);
    let f = forward(&perspective());
    (0..ITEMS)
        .map(|i| {
            let center = if i.is_multiple_of(ITEMS / BEHIND) {
                let d = rf(&mut rng, 5.0, 60.0);
                [
                    EYE[0] - f[0] * d + rf(&mut rng, -20.0, 20.0),
                    EYE[1] - f[1] * d + rf(&mut rng, -2.0, 2.0),
                    EYE[2] - f[2] * d,
                ]
            } else {
                [
                    rf(&mut rng, 0.0, 200.0),
                    rf(&mut rng, 0.0, 4.0),
                    rf(&mut rng, 0.0, 200.0),
                ]
            };
            let volume = if i.is_multiple_of(3) {
                let h = [0.3, 0.9, 0.3];
                Volume::Aabb {
                    min: [center[0] - h[0], center[1] - h[1], center[2] - h[2]],
                    max: [center[0] + h[0], center[1] + h[1], center[2] + h[2]],
                }
            } else {
                Volume::Sphere {
                    center,
                    radius: 0.4,
                }
            };
            Item {
                handle: Handle::slot(i, 0),
                volume,
                layers: 1 << (i % 2),
            }
        })
        .collect()
}

fn index_of(items: impl IntoIterator<Item = Item>) -> Index3d {
    let mut index = Index3d::new();
    for item in items {
        index.push(item);
    }
    index.build();
    index
}

/// 200 rects: full screen, off screen, tiny and random, some hand-built inverted.
fn rects() -> Vec<ScreenRect> {
    let mut rng = DeterministicRng::new(7);
    let (w, h) = (VIEWPORT.0 as f32, VIEWPORT.1 as f32);
    let mut rects = vec![
        ScreenRect {
            min: [0.0, 0.0],
            max: [w, h],
        },
        ScreenRect {
            min: [-1e5, -1e5],
            max: [1e5, 1e5],
        },
        ScreenRect {
            min: [-500.0, -500.0],
            max: [-10.0, -10.0],
        },
        ScreenRect {
            min: [w + 10.0, 0.0],
            max: [w + 900.0, h],
        },
    ];
    while rects.len() < 200 {
        let a = [
            rf(&mut rng, -200.0, w + 200.0),
            rf(&mut rng, -200.0, h + 200.0),
        ];
        let size = if rects.len().is_multiple_of(4) {
            rf(&mut rng, 0.0, 6.0)
        } else {
            rf(&mut rng, 10.0, 900.0)
        };
        let b = [
            a[0] + size * rf(&mut rng, -1.0, 1.0),
            a[1] + size * rf(&mut rng, -1.0, 1.0),
        ];
        // Every third rect is hand-built from the raw corners, possibly inverted.
        rects.push(if rects.len().is_multiple_of(3) {
            ScreenRect { min: a, max: b }
        } else {
            ScreenRect::from_drag(a, b)
        });
    }
    rects
}

fn matches_world_to_pixel(camera: ScreenCamera) {
    let index = index_of(items());
    let mut selected_any = false;
    for rect in rects() {
        let got = select(&index, &camera, rect, 3);
        assert_eq!(got, reference(&index, &camera, rect, 3), "rect {rect:?}");
        selected_any |= !got.is_empty();
    }
    assert!(selected_any);
    let full = ScreenRect {
        min: [0.0, 0.0],
        max: [VIEWPORT.0 as f32, VIEWPORT.1 as f32],
    };
    assert!(select(&index, &camera, full, 3).len() > 1_000);
}

#[test]
fn matches_world_to_pixel_perspective() {
    matches_world_to_pixel(perspective());
}

#[test]
fn matches_world_to_pixel_orthographic() {
    matches_world_to_pixel(orthographic());
}

#[test]
fn edge_touching_rects_match() {
    let index = index_of(items());
    for (name, camera) in cameras() {
        let mut checked = 0;
        for item in index.items() {
            let Some(p) = pixel(&camera, item.volume.center()) else {
                continue;
            };
            let rects = [
                ScreenRect::from_drag([p[0], p[1] - 10.0], [p[0] + 10.0, p[1] + 10.0]),
                ScreenRect::from_drag([p[0] - 10.0, p[1] - 10.0], [p[0], p[1] + 10.0]),
                ScreenRect::from_drag([p[0] - 10.0, p[1]], [p[0] + 10.0, p[1] + 10.0]),
                ScreenRect::from_drag([p[0] - 10.0, p[1] - 10.0], [p[0] + 10.0, p[1]]),
                ScreenRect::from_drag(p, p),
            ];
            for rect in rects {
                let got = select(&index, &camera, rect, 3);
                assert!(got.contains(&item.handle), "{name}: edge rect {rect:?}");
                assert_eq!(got, reference(&index, &camera, rect, 3), "{name}: {rect:?}");
            }
            checked += 1;
            if checked == 200 {
                break;
            }
        }
        assert_eq!(checked, 200, "{name}");
    }
}

#[test]
fn backward_drag_is_the_same_rect() {
    let index = index_of(items());
    for (name, camera) in cameras() {
        let (a, b) = ([1_200.0, 800.0], [300.0, 150.0]);
        let forward = select(&index, &camera, ScreenRect::from_drag(b, a), 3);
        assert!(!forward.is_empty(), "{name}");
        for rect in [
            ScreenRect::from_drag(a, b),
            ScreenRect { min: a, max: b },
            ScreenRect::from_drag([a[0], b[1]], [b[0], a[1]]),
        ] {
            assert_eq!(
                select(&index, &camera, rect, 3),
                forward,
                "{name}: {rect:?}"
            );
        }
    }
}

#[test]
fn behind_the_camera_is_out() {
    let items = items();
    let index = index_of(items.clone());
    let behind: Vec<&Item> = items
        .iter()
        .filter(|item| !in_front(&perspective(), item.volume.center()))
        .collect();
    assert!(behind.len() >= BEHIND as usize);
    let everything = ScreenRect {
        min: [-1e7, -1e7],
        max: [1e7, 1e7],
    };
    for (name, camera) in cameras() {
        let got = select(&index, &camera, everything, 3);
        for item in &behind {
            assert!(
                !in_front(&camera, item.volume.center()),
                "{name}: item placed behind is in front"
            );
            assert!(!got.contains(&item.handle), "{name}: {:?}", item.handle);
        }
    }
    // The orthographic rule matters: `world_to_pixel` alone projects points behind the eye.
    let ortho = orthographic();
    assert!(behind.iter().any(|item| {
        world_to_pixel(
            ortho.translation,
            ortho.rotation_deg,
            ortho.projection,
            ortho.near,
            ortho.far,
            item.volume.center(),
            ortho.viewport,
        )
        .is_some()
    }));
}

#[test]
fn layer_filter() {
    let index = index_of(items());
    let full = ScreenRect {
        min: [0.0, 0.0],
        max: [VIEWPORT.0 as f32, VIEWPORT.1 as f32],
    };
    for (name, camera) in cameras() {
        let one = select(&index, &camera, full, 1);
        let two = select(&index, &camera, full, 2);
        assert_eq!(one, reference(&index, &camera, full, 1), "{name}");
        assert_eq!(two, reference(&index, &camera, full, 2), "{name}");
        assert!(one.iter().all(|h| h.index % 2 == 0), "{name}");
        assert!(two.iter().all(|h| h.index % 2 == 1), "{name}");
        assert!(select(&index, &camera, full, 4).is_empty(), "{name}");
        let mut both: Vec<Handle> = one.into_iter().chain(two).collect();
        both.sort_unstable();
        assert_eq!(both, select(&index, &camera, full, 3), "{name}");
    }
}

#[test]
fn degenerate_camera_selects_nothing() {
    let index = index_of(items());
    let full = ScreenRect {
        min: [0.0, 0.0],
        max: [VIEWPORT.0 as f32, VIEWPORT.1 as f32],
    };
    let degenerate = [
        ScreenCamera {
            viewport: (0, 1080),
            ..perspective()
        },
        ScreenCamera {
            viewport: (1920, 0),
            ..orthographic()
        },
        ScreenCamera {
            projection: Projection::Perspective { fov_y_deg: 0.0 },
            ..perspective()
        },
        ScreenCamera {
            projection: Projection::Orthographic { height: 0.0 },
            ..orthographic()
        },
        ScreenCamera {
            translation: [f32::NAN, 0.0, 0.0],
            ..perspective()
        },
    ];
    for camera in degenerate {
        assert!(select(&index, &camera, full, 3).is_empty(), "{camera:?}");
    }
    for (name, camera) in cameras() {
        for rect in [
            ScreenRect {
                min: [f32::NAN, 0.0],
                max: [100.0, 100.0],
            },
            ScreenRect {
                min: [0.0, 0.0],
                max: [f32::INFINITY, 100.0],
            },
        ] {
            assert!(select(&index, &camera, rect, 3).is_empty(), "{name}");
        }
    }
}

#[test]
fn push_order_does_not_matter() {
    let forward = index_of(items());
    let backward = index_of(items().into_iter().rev());
    for (name, camera) in cameras() {
        for rect in rects().into_iter().take(40) {
            assert_eq!(
                select(&forward, &camera, rect, 3),
                select(&backward, &camera, rect, 3),
                "{name}: {rect:?}"
            );
        }
    }
}

#[test]
fn centre_pixel_edges_match_world_to_pixel() {
    let perspective = ScreenCamera {
        translation: [0.0, 0.0, 10.0],
        rotation_deg: [0.0; 3],
        projection: Projection::Perspective { fov_y_deg: 60.0 },
        near: 0.1,
        far: 100.0,
        viewport: (800, 600),
    };
    let orthographic = ScreenCamera {
        projection: Projection::Orthographic { height: 10.0 },
        ..perspective
    };
    let offsets = [-1e-5, -1e-7, 0.0, 1e-7, 1e-5];
    let centers = offsets
        .iter()
        .map(|&v| [v, 0.0, 0.0])
        .chain(offsets.iter().map(|&v| [0.0, v, 0.0]));
    let index = index_of(centers.enumerate().map(|(i, center)| Item {
        handle: Handle::slot(i as u32, 0),
        volume: Volume::Sphere {
            center,
            radius: 0.1,
        },
        layers: 1,
    }));
    let rects = [
        ScreenRect::from_drag([400.0, 250.0], [450.0, 350.0]),
        ScreenRect::from_drag([350.0, 250.0], [400.0, 350.0]),
        ScreenRect::from_drag([350.0, 300.0], [450.0, 350.0]),
        ScreenRect::from_drag([350.0, 250.0], [450.0, 300.0]),
    ];
    for (name, camera) in [("perspective", perspective), ("orthographic", orthographic)] {
        for rect in rects {
            assert_eq!(
                select(&index, &camera, rect, 1),
                reference(&index, &camera, rect, 1),
                "{name}: {rect:?}"
            );
        }
    }
    // The reviewer's scenario: `world_to_pixel` puts the item at x = 400, on the rect's left edge.
    let scenario = index_of([Item {
        handle: Handle::slot(0, 0),
        volume: Volume::Sphere {
            center: [-1e-7, 0.0, 0.0],
            radius: 0.1,
        },
        layers: 1,
    }]);
    assert_eq!(
        pixel(&perspective, [-1e-7, 0.0, 0.0]).map(|p| p[0]),
        Some(400.0)
    );
    assert_eq!(
        select(&scenario, &perspective, rects[0], 1),
        [Handle::slot(0, 0)]
    );
}

#[test]
fn a_finite_huge_rect_selects_like_world_to_pixel() {
    let index = index_of(items());
    let rect = ScreenRect::from_drag([-1e37, -1e37], [1e37, 1e37]);
    for (name, camera) in cameras() {
        let got = select(&index, &camera, rect, 3);
        assert!(!got.is_empty(), "{name}");
        assert_eq!(got, reference(&index, &camera, rect, 3), "{name}");
    }
}

/// A 0.5 m body at `(x, 1, z)` with neighbours 0.3 to 2 m away, seen from 10 m at `yaw` degrees:
/// what a drag box of half size 0.5 px around the body's pixel selects, and what `world_to_pixel`
/// says it should.
fn pick_one_of_a_cluster(
    projection: Projection,
    x: f32,
    z: f32,
    yaw: f32,
) -> (Vec<Handle>, Vec<Handle>) {
    let body = [x, 1.0, z];
    let offsets = [
        [0.0, 0.0, 0.0],
        [0.3, 0.0, 0.0],
        [-0.5, 0.0, 0.0],
        [0.0, 0.4, 0.0],
        [0.0, 0.0, 0.8],
        [2.0, 0.0, 0.0],
        [-1.2, 0.6, 0.0],
    ];
    let index = index_of(offsets.iter().enumerate().map(|(i, o)| Item {
        handle: Handle::slot(i as u32, 0),
        volume: Volume::Sphere {
            center: [body[0] + o[0], body[1] + o[1], body[2] + o[2]],
            radius: 0.25,
        },
        layers: 1,
    }));
    let radians = yaw * (std::f32::consts::PI / 180.0);
    let camera = ScreenCamera {
        translation: [
            body[0] + 10.0 * ludion::math::sin(radians),
            body[1] + 2.0,
            body[2] + 10.0 * ludion::math::cos(radians),
        ],
        rotation_deg: [-11.31, yaw, 0.0],
        projection,
        ..perspective()
    };
    let p = pixel(&camera, body).expect("the body is in front");
    let rect = ScreenRect::from_drag([p[0] - 0.5, p[1] - 0.5], [p[0] + 0.5, p[1] + 0.5]);
    (
        select(&index, &camera, rect, 1),
        reference(&index, &camera, rect, 1),
    )
}

#[test]
fn a_tight_box_picks_the_body_50_km_out() {
    let far = 49_999.713;
    for projection in [
        Projection::Perspective { fov_y_deg: 50.0 },
        Projection::Orthographic { height: 10.0 },
    ] {
        for (x, z) in [(far, -far), (-far, far), (far, far), (-far, -far)] {
            let (mut missed, mut wrong) = (0, 0);
            for yaw in 0..360 {
                let (got, expected) = pick_one_of_a_cluster(projection, x, z, yaw as f32);
                missed += usize::from(!got.contains(&Handle::slot(0, 0)));
                wrong += usize::from(got != expected);
            }
            assert_eq!(
                (missed, wrong),
                (0, 0),
                "{projection:?} at ({x}, {z}), of 360 yaws"
            );
        }
    }
}
