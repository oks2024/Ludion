//! Sky bodies at extract: each shown `SkyBody` becomes a [`SkyBodyData`], in the order the sky draws
//! them. The static half, [`scene_sky_body_diagnostics`], reports the cap, a second follower and a
//! follower beside the authored sun disc from scene text.

use ludion_components::SkyBodyShading;
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::glam::Vec3;
use ludion_ecs::World;
use ludion_renderer::{MAX_SKY_BODIES, SkyBodyData, SunData};
use ludion_scene::{Scene, SceneEntity};
use serde_json::Value;

use crate::components::SkyBody;
use crate::entity_list::EntityList;
use crate::hierarchy::FrameVisibility;

/// The widest a body is drawn, in degrees.
const MAX_SIZE_DEG: f32 = 90.0;
/// The widest a rim reaches, in body radii.
const MAX_RIM_WIDTH: f32 = 4.0;

/// The frame's sky bodies, the first [`MAX_SKY_BODIES`] shown ones by entity id: the one on the sun
/// first, under every other, then by size ascending so the larger draws over the smaller. An unusable
/// direction or size is `L1347`, each body past the cap `L1348`, a second follower `L1349`. A body
/// shrunk to nothing is dropped silently.
pub(crate) fn extract_sky_bodies(
    world: &World,
    ids: &EntityList,
    visibility: &FrameVisibility,
    sun: Option<&SunData>,
    degraded: &mut Vec<(String, Diagnostic)>,
) -> Vec<SkyBodyData> {
    if world.component_count::<SkyBody>() == 0 {
        return Vec::new();
    }
    let mut report = |id: EntityId, what: &str, diagnostic: Diagnostic| {
        let key = format!("{}/{what}", crate::diagnostics::offender_key(world, id));
        degraded.push((key, diagnostic));
    };
    let mut followed = false;
    let mut kept = 0;
    let mut bodies: Vec<(EntityId, SkyBodyData)> = Vec::new();
    for (_, id) in ids.with::<SkyBody>(world) {
        if visibility.hidden(id) {
            continue;
        }
        let Some(body) = world.get::<SkyBody>(id).ok().flatten() else {
            continue;
        };
        let Some(mut direction) = Vec3::from(body.direction)
            .try_normalize()
            .filter(|_| body.angular_size_deg.is_finite())
        else {
            report(id, "sky-body", invalid_diagnostic(id));
            continue;
        };
        if body.angular_size_deg <= 0.0 {
            continue;
        }
        if kept == MAX_SKY_BODIES {
            report(id, "sky-body-cap", cap_diagnostic(format!("{id}")));
            continue;
        }
        kept += 1;
        let mut on_sun = false;
        if body.follows_light {
            if followed {
                report(
                    id,
                    "sky-body-follows",
                    duplicate_diagnostic(format!("{id}")),
                );
            } else if let Some(sun) = sun {
                direction = -sun.direction;
                on_sun = true;
            }
            followed = true;
        }
        let (rim_color, rim_width) = body
            .rim
            .filter(|rim| rim.width.is_finite() && rim.width > 0.0)
            .map_or(([0.0; 3], 0.0), |rim| {
                (rim.color, rim.width.min(MAX_RIM_WIDTH))
            });
        bodies.push((
            id,
            SkyBodyData {
                direction,
                half_angle: body.angular_size_deg.min(MAX_SIZE_DEG).to_radians() * 0.5,
                lit: body.shading == SkyBodyShading::Lit,
                colors: body.colors,
                rim_color,
                rim_width,
                on_sun,
            },
        ));
    }
    bodies.sort_by(|(a_id, a), (b_id, b)| {
        b.on_sun
            .cmp(&a.on_sun)
            .then(a.half_angle.total_cmp(&b.half_angle))
            .then(a_id.cmp(b_id))
    });
    bodies.into_iter().map(|(_, body)| body).collect()
}

fn invalid_diagnostic(id: EntityId) -> Diagnostic {
    Diagnostic::new(
        code::SKY_BODY_INVALID,
        format!(
            "{id}: the `SkyBody` direction is zero or non-finite, or its size is non-finite; it is \
             not drawn"
        ),
    )
    .with_help("give `direction` a non-zero `[x, y, z]` and a finite `angular_size_deg`; `ludion explain L1347`")
}

fn cap_diagnostic(what: String) -> Diagnostic {
    Diagnostic::new(
        code::SKY_BODY_CAP,
        format!(
            "{what} is past the cap: at most {MAX_SKY_BODIES} `SkyBody`s are drawn, lowest entity id first"
        ),
    )
    .with_help("remove a body or hide it with `Visibility`; `ludion explain L1348`")
}

fn duplicate_diagnostic(what: String) -> Diagnostic {
    Diagnostic::new(
        code::SKY_BODY_FOLLOWS_LIGHT_DUPLICATE,
        format!(
            "{what} is a second `SkyBody` with `follows_light`; it is drawn at its own direction"
        ),
    )
    .with_help("keep `follows_light` on one body; `ludion explain L1349`")
}

/// The authored value of `entity`'s `name` component.
fn authored<'a>(entity: &'a SceneEntity, name: &str) -> Option<&'a Value> {
    entity
        .components
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, value)| value)
}

/// `L1348` at each `SkyBody` past the cap, `L1349` at each follower after the first and `L1350` at the
/// `Environment.sun_disc_size` a follower replaces, from scene text. A body whose own `Visibility`
/// authors `visible: false` or whose direction is unusable (`L1347`, raised by component validation)
/// is not counted.
pub fn scene_sky_body_diagnostics(scene: &Scene) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut kept = 0;
    let mut followed = false;
    for (index, entity) in scene.entities.iter().enumerate() {
        let hidden = authored(entity, "Visibility")
            .and_then(|v| v.get("visible"))
            .and_then(Value::as_bool)
            == Some(false);
        let Some(body) = authored(entity, "SkyBody")
            .filter(|_| !hidden)
            .and_then(|v| serde_json::from_value::<SkyBody>(v.clone()).ok())
        else {
            continue;
        };
        if Vec3::from(body.direction).try_normalize().is_none() {
            continue;
        }
        let at = format!("/entities/{index}/components/SkyBody");
        if kept == MAX_SKY_BODIES {
            out.push(cap_diagnostic("this `SkyBody`".into()).with_path(at));
            continue;
        }
        kept += 1;
        if body.follows_light {
            if followed {
                out.push(
                    duplicate_diagnostic("this".into()).with_path(format!("{at}/follows_light")),
                );
            }
            followed = true;
        }
    }
    let environment = scene
        .entities
        .iter()
        .enumerate()
        .find_map(|(index, e)| Some((index, authored(e, "Environment")?)));
    if followed
        && let Some((index, environment)) = environment
        && environment
            .get("sun_disc_size")
            .and_then(crate::components::as_stored_f32)
            .is_some_and(|size| size > 0.0)
    {
        out.push(
            Diagnostic::new(
                code::SKY_BODY_REPLACES_SUN_DISC,
                "a `SkyBody` with `follows_light` replaces the authored sun disc, so \
                 `sun_disc_size` draws nothing",
            )
            .with_path(format!(
                "/entities/{index}/components/Environment/sun_disc_size"
            ))
            .with_help("drop `sun_disc_size`; `ludion explain L1350`"),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::Visibility;
    use ludion_core::diagnostics::Severity;

    fn sized(size: f32) -> SkyBody {
        SkyBody {
            angular_size_deg: size,
            ..SkyBody::default()
        }
    }

    fn follower(size: f32) -> SkyBody {
        SkyBody {
            follows_light: true,
            ..sized(size)
        }
    }

    fn sun() -> SunData {
        let light = crate::components::DirectionalLight::default();
        crate::extract::build_sun(&light, Vec3::ZERO)
    }

    fn extract(world: &World, sun: Option<&SunData>) -> (Vec<SkyBodyData>, Vec<Diagnostic>) {
        let ids = EntityList::of(world);
        let visibility = FrameVisibility::of(world, &ids);
        let mut degraded = Vec::new();
        let bodies = extract_sky_bodies(world, &ids, &visibility, sun, &mut degraded);
        (bodies, degraded.into_iter().map(|(_, d)| d).collect())
    }

    fn world_of(bodies: &[SkyBody]) -> (World, Vec<EntityId>) {
        let mut world = World::new();
        let ids = bodies
            .iter()
            .map(|body| {
                let id = world.spawn();
                world.insert(id, *body).unwrap();
                id
            })
            .collect();
        (world, ids)
    }

    fn sizes(bodies: &[SkyBodyData]) -> Vec<f32> {
        bodies
            .iter()
            .map(|b| (b.half_angle * 2.0).to_degrees().round())
            .collect()
    }

    fn codes(found: &[Diagnostic]) -> Vec<&str> {
        found.iter().map(|d| d.code.as_str()).collect()
    }

    #[test]
    fn nine_bodies_keep_the_eight_lowest_ids() {
        let nine: Vec<SkyBody> = (1..=9).map(|i| sized(i as f32)).collect();
        let (world, ids) = world_of(&nine);
        let (bodies, found) = extract(&world, None);
        assert_eq!(sizes(&bodies), [1., 2., 3., 4., 5., 6., 7., 8.]);
        assert_eq!(codes(&found), ["L1348"]);
        assert!(found[0].message.starts_with(&ids[8].to_string()));
    }

    #[test]
    fn a_follower_takes_the_sun_when_there_is_one() {
        let (world, _) = world_of(&[follower(2.0)]);
        let sun = sun();
        let (with, _) = extract(&world, Some(&sun));
        assert!(with[0].on_sun);
        assert_eq!(with[0].direction, -sun.direction);
        let (without, found) = extract(&world, None);
        assert!(!without[0].on_sun);
        assert_eq!(
            without[0].direction,
            Vec3::from(SkyBody::default().direction).normalize()
        );
        assert!(found.is_empty());
    }

    #[test]
    fn a_second_follower_keeps_its_own_direction() {
        let (world, _) = world_of(&[follower(2.0), follower(5.0)]);
        let sun = sun();
        let (bodies, found) = extract(&world, Some(&sun));
        assert!(bodies[0].on_sun && !bodies[1].on_sun);
        assert_eq!(
            bodies[1].direction,
            Vec3::from(SkyBody::default().direction).normalize()
        );
        assert_eq!(codes(&found), ["L1349"]);
    }

    #[test]
    fn a_hidden_body_neither_draws_nor_counts() {
        let nine: Vec<SkyBody> = (1..=9).map(|i| sized(i as f32)).collect();
        let (mut world, ids) = world_of(&nine);
        let hidden = Visibility {
            visible: false,
            ..Visibility::default()
        };
        world.insert(ids[0], hidden).unwrap();
        let (bodies, found) = extract(&world, None);
        assert_eq!(sizes(&bodies), [2., 3., 4., 5., 6., 7., 8., 9.]);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn the_order_is_by_size_whatever_the_authoring_order() {
        for authored in [[9.0, 1.0, 4.0], [4.0, 9.0, 1.0]] {
            let (world, _) = world_of(&authored.map(sized));
            assert_eq!(sizes(&extract(&world, None).0), [1., 4., 9.]);
        }
    }

    #[test]
    fn a_follower_comes_first_even_when_it_is_the_largest() {
        let (world, _) = world_of(&[sized(1.0), follower(40.0), sized(4.0)]);
        let sun = sun();
        assert_eq!(sizes(&extract(&world, Some(&sun)).0), [40., 1., 4.]);
    }

    #[test]
    fn unusable_sizes_and_directions_are_dropped() {
        let zero = SkyBody {
            direction: [0.0; 3],
            ..SkyBody::default()
        };
        let (world, _) = world_of(&[zero, sized(f32::NAN), sized(0.0), sized(-1.0), sized(400.0)]);
        let (bodies, found) = extract(&world, None);
        assert_eq!(sizes(&bodies), [90.]);
        assert_eq!(codes(&found), ["L1347", "L1347"]);
    }

    fn scene(entities: &str) -> Scene {
        let source = format!("format: 1\nentities:\n{entities}");
        ludion_scene::check(&source, &crate::builtin_registry())
            .unwrap_or_else(|errors| panic!("fixture scene invalid: {errors:?}"))
    }

    fn paths(found: &[Diagnostic]) -> Vec<(&str, &str)> {
        found
            .iter()
            .map(|d| (d.code.as_str(), d.path.as_deref().unwrap()))
            .collect()
    }

    #[test]
    fn scene_text_reports_the_cap_past_the_eighth_shown_body() {
        let shown = "  - components:\n      SkyBody: {}\n";
        let hidden =
            "  - components:\n      SkyBody: {}\n      Visibility:\n        visible: false\n";
        let text = format!("{hidden}{}", shown.repeat(9));
        assert_eq!(
            paths(&scene_sky_body_diagnostics(&scene(&text))),
            [("L1348", "/entities/9/components/SkyBody")]
        );
    }

    #[test]
    fn scene_text_reports_a_second_follower_and_the_replaced_disc() {
        let follower = "  - components:\n      SkyBody:\n        follows_light: true\n";
        let disc = "  - components:\n      Environment:\n        sun_disc_size: 4\n";
        let found = scene_sky_body_diagnostics(&scene(&format!("{follower}{follower}{disc}")));
        assert_eq!(
            paths(&found),
            [
                ("L1349", "/entities/1/components/SkyBody/follows_light"),
                ("L1350", "/entities/2/components/Environment/sun_disc_size"),
            ]
        );
        assert_eq!(found[1].severity, Severity::Warning);
        let plain = format!("  - components:\n      SkyBody: {{}}\n{disc}");
        assert!(scene_sky_body_diagnostics(&scene(&plain)).is_empty());
    }
}
