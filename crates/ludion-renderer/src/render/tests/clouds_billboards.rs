//! Clouds on billboards: GPU tests over the cloud shadow on sprites, tilemaps, particles and rain.

use super::clouds::{PX, ray_at, size, small_clouds, sunlit_ground};
use super::*;
use crate::clouds::{CloudData, cloud_sun_share};
use crate::scene::SpriteInstance;

/// A lit white upright quad of `width` by `height`, facing +Z, standing on `base`.
fn standing(base: Vec3, width: f32, height: f32) -> SpriteInstance {
    SpriteInstance {
        center: base + Vec3::Y * (height * 0.5),
        right: Vec3::X * width,
        up: Vec3::Y * height,
        lit: true,
        ..layer_sprite(Vec3::ZERO, [1.0; 4], false)
    }
}

/// A lit white tilemap cell lying on the ground plane, `side` across.
fn floor_cell(side: f32) -> SpriteInstance {
    SpriteInstance {
        right: Vec3::X * side,
        up: Vec3::NEG_Z * side,
        lit: true,
        cloud_per_pixel: true,
        ..layer_sprite(Vec3::ZERO, [1.0; 4], false)
    }
}

/// [`sunlit_ground`] with the sun as the only light, bright enough for a quad facing +Z.
fn sun_only() -> RenderScene {
    let mut scene = sunlit_ground();
    scene.ambient = [0.0; 3];
    scene.sun = Some(test_sun(Vec3::new(0.3, -1.0, 0.2), Vec3::splat(2.0), 0.005));
    scene
}

fn unshadowed(data: CloudData) -> CloudData {
    CloudData {
        shadow: 0.0,
        ..data
    }
}

/// The pixel `world` lands in.
fn pixel_of(scene: &RenderScene, world: Vec3) -> (u32, u32) {
    let clip = scene.depth_view_proj() * world.extend(1.0);
    let at = |ndc: f32| ((ndc * 0.5 + 0.5) * PX as f32) as u32;
    (at(clip.x / clip.w), at(-clip.y / clip.w))
}

/// The linear red `shaded` keeps of `lit` at `at`.
fn kept(shaded: &RenderedImage, lit: &RenderedImage, (x, y): (u32, u32)) -> f64 {
    let lit = linear_from_srgb8(pixel(lit, x, y)[0]);
    assert!(lit > 0.02, "({x}, {y}) is lit without clouds: {lit}");
    linear_from_srgb8(pixel(shaded, x, y)[0]) / lit
}

#[test]
fn needs_gpu_a_sprite_shades_as_the_ground_under_it() {
    let Some(renderer) = skip_or_renderer("a_sprite_shades_as_the_ground_under_it") else {
        return;
    };
    const HEIGHT: f32 = 8.0;
    let data = small_clouds(0.5);
    let mut scene = sun_only();
    let to_sun = (-scene.sun.as_ref().expect("a sun").direction).to_array();
    let share = |p: Vec3| cloud_sun_share(p.to_array(), to_sun, &data, false);
    // An anchor whose whole footing reads `wanted`.
    let footing = |p: Vec3, wanted: &dyn Fn(f32) -> bool| {
        [-1.2, 0.0, 1.2].iter().all(|&x| {
            [0.0, 0.6, 1.2]
                .iter()
                .all(|&z| wanted(share(p + Vec3::new(x, 0.0, z))))
        })
    };
    let grid = || {
        (-20..=20)
            .flat_map(|z| (-24..=24).map(move |x| Vec3::new(x as f32 * 0.5, 0.0, z as f32 * 0.5)))
    };
    // The shaded anchor's quad reaches into light, which a per-pixel share would show.
    let dark_at = grid()
        .find(|&p| {
            footing(p, &|s| s <= 0.02)
                && [0.5, 0.85]
                    .iter()
                    .any(|&h| share(p + Vec3::Y * (HEIGHT * h)) > 0.5)
        })
        .expect("a shaded spot");
    let lit_at = grid()
        .find(|&p| (p.x - dark_at.x).abs() > 6.0 && footing(p, &|s| s >= 0.98))
        .expect("a lit spot");
    scene.sprites = vec![
        standing(dark_at, 3.0, HEIGHT),
        standing(lit_at, 3.0, HEIGHT),
    ];

    let lit = renderer.render(&scene, size()).expect("lit");
    scene.clouds = Some(data);
    let shaded = renderer.render(&scene, size()).expect("shaded");
    for base in [dark_at, lit_at] {
        let want = f64::from(share(base));
        let up = [0.15, 0.5, 0.85].map(|h| pixel_of(&scene, base + Vec3::Y * (HEIGHT * h)));
        for at in up {
            assert!(
                (kept(&shaded, &lit, at) - want).abs() < 0.03,
                "sprite at {base}, pixel {at:?}: kept {} for a share of {want}",
                kept(&shaded, &lit, at)
            );
            assert_eq!(
                pixel(&shaded, at.0, at.1),
                pixel(&shaded, up[0].0, up[0].1),
                "one share across the quad at {base}"
            );
        }
        let ground = pixel_of(&scene, base + Vec3::Z);
        assert!(
            (kept(&shaded, &lit, ground) - want).abs() < 0.03,
            "ground under {base}: kept {} for a share of {want}",
            kept(&shaded, &lit, ground)
        );
    }
}

#[test]
fn needs_gpu_a_tilemap_takes_the_cloud_shadow_per_pixel() {
    let Some(renderer) = skip_or_renderer("a_tilemap_takes_the_cloud_shadow_per_pixel") else {
        return;
    };
    const SIDE: f32 = 40.0;
    let data = small_clouds(0.5);
    let mut scene = sun_only();
    scene.meshes = Vec::new().into();
    scene.sprites = vec![floor_cell(SIDE)];
    let lit = renderer.render(&scene, size()).expect("lit");
    scene.clouds = Some(data);
    let shaded = renderer.render(&scene, size()).expect("shaded");

    let to_sun = (-scene.sun.as_ref().expect("a sun").direction).to_array();
    let hit = |x, y| {
        let dir = ray_at(&scene, x, y);
        scene.camera.position - dir * (scene.camera.position.y / dir.y)
    };
    let (mut clear, mut cloud) = (0, 0);
    for y in 1..PX - 1 {
        for x in 1..PX - 1 {
            let at = hit(x, y);
            if at.x.abs().max(at.z.abs()) > SIDE * 0.5 - 1.0 {
                continue;
            }
            let around: Vec<f32> = (y - 1..=y + 1)
                .flat_map(|j| (x - 1..=x + 1).map(move |i| (i, j)))
                .map(|(i, j)| cloud_sun_share(hit(i, j).to_array(), to_sun, &data, false))
                .collect();
            if around.iter().all(|&s| s > 0.98) {
                clear += 1;
                assert!(
                    kept(&shaded, &lit, (x, y)) > 0.95,
                    "({x}, {y}) is lit: {:?}",
                    pixel(&shaded, x, y)
                );
            } else if around.iter().all(|&s| s < 0.02) {
                cloud += 1;
                assert!(
                    kept(&shaded, &lit, (x, y)) < 0.05,
                    "({x}, {y}) is in cloud shadow: {:?}",
                    pixel(&shaded, x, y)
                );
            }
        }
    }
    assert!(clear > 300 && cloud > 300, "clear {clear}, cloud {cloud}");
}

/// The origin camera under a slanted sun, with nothing in frame but what a test adds.
fn billboards_only() -> RenderScene {
    let mut scene = RenderScene::empty((PX, PX));
    scene.camera = origin_camera(PX, PX);
    scene.ambient = [0.1; 3];
    scene.sun = Some(test_sun(
        Vec3::new(0.3, -1.0, -0.8),
        Vec3::splat(2.0),
        0.005,
    ));
    scene.post = Some(exact_post());
    scene
}

fn lit_disc(x: f32, shadowed: bool) -> ParticleInstance {
    let mut disc = particle(Vec3::new(x, 0.0, -6.0), 2.0, [1.0; 4], 0.0);
    disc.lit = true;
    disc.shadowed = shadowed;
    disc
}

fn light_sum(frame: &RenderedImage) -> u64 {
    frame
        .rgba
        .chunks_exact(4)
        .map(|p| p[..3].iter().map(|&c| u64::from(c)).sum::<u64>())
        .sum()
}

#[test]
fn needs_gpu_lit_particles_and_rain_take_the_cloud_shadow() {
    let Some(renderer) = skip_or_renderer("lit_particles_and_rain_take_the_cloud_shadow") else {
        return;
    };
    let data = small_clouds(1.0);
    for (name, shadowed, rains) in [
        ("particle", false, false),
        ("shadowed particle", true, false),
        ("rain", false, true),
        ("shadowed rain", true, true),
    ] {
        let frame = |clouds| {
            let mut scene = billboards_only();
            if rains {
                scene.rain = Some(crate::rain::RainData {
                    shadowed,
                    ..super::rain::rain(1.0)
                });
            } else {
                scene.particles = vec![lit_disc(0.0, shadowed)];
            }
            scene.clouds = clouds;
            renderer.render(&scene, size()).expect("frame")
        };
        let bare = frame(None);
        let overcast = frame(Some(data));
        assert!(
            light_sum(&overcast) < light_sum(&bare),
            "{name} is shaded by the layer"
        );
        assert_eq!(
            frame(Some(unshadowed(data))).rgba,
            bare.rgba,
            "{name} with shadow 0"
        );
    }
}

#[test]
fn needs_gpu_billboards_without_clouds_are_untouched() {
    let Some(renderer) = skip_or_renderer("billboards_without_clouds_are_untouched") else {
        return;
    };
    let render = |mut scene: RenderScene, clouds| {
        scene.clouds = clouds;
        renderer.render(&scene, size()).expect("frame").rgba
    };
    let lit = || {
        let mut scene = billboards_only();
        scene.sprites = vec![
            standing(Vec3::new(-2.0, -1.0, -6.0), 1.5, 2.0),
            SpriteInstance {
                cloud_per_pixel: true,
                ..standing(Vec3::new(2.0, -1.0, -6.0), 1.5, 2.0)
            },
        ];
        let mut unlit = lit_disc(1.0, false);
        unlit.lit = false;
        scene.particles = vec![lit_disc(-1.0, false), unlit];
        scene.rain = Some(super::rain::rain(1.0));
        scene
    };
    let bare = render(lit(), None);
    assert_eq!(render(lit(), Some(small_clouds(0.0))), bare, "no cover");
    assert_eq!(
        render(lit(), Some(unshadowed(small_clouds(1.0)))),
        bare,
        "no shadow"
    );
    assert_ne!(
        render(lit(), Some(small_clouds(1.0))),
        bare,
        "the layer reaches this frame"
    );

    let sprite = || {
        let mut scene = billboards_only();
        scene.sprites = vec![layer_sprite(Vec3::new(0.0, 0.0, -6.0), [1.0; 4], false)];
        scene
    };
    let text = || {
        let mut scene = billboards_only();
        scene.texts = vec![layer_text(-6.0)];
        scene
    };
    for (name, scene) in [("unlit sprite", sprite()), ("world text", text())] {
        let bare = render(scene.clone(), None);
        assert_ne!(bare, render(billboards_only(), None), "{name} is drawn");
        assert_eq!(render(scene, Some(small_clouds(1.0))), bare, "{name}");
    }
}
