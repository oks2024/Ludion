//! Scene validators over the registered components, needing no renderer or assets.

use std::ops::Range;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_scene::{BasedScene, Scene, SceneEntity};

/// Every `L1221`/`L1222` a checked scene's parented colliders report: a rigid body or a static
/// solver collider on an entity with a `Parent` gets no physics body at runtime. A kinematic body
/// and a collider the solver does not claim (an in-plane static or kinematic `circle`/`aabb`) are
/// accepted. The claim rule is [`ludion_physics::claims`], which is why this lives here and not in
/// `ludion-scene`.
pub fn scene_hierarchy_body_diagnostics(scene: &Scene) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (index, entity) in scene.entities.iter().enumerate() {
        let find = |wanted: &str| {
            entity
                .components
                .iter()
                .find(|(name, _)| name == wanted)
                .map(|(_, value)| value)
        };
        let Some(parent) = find("Parent")
            .and_then(|value| value.get("index"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|parent| usize::try_from(parent).ok())
        else {
            continue;
        };
        let Some(Ok(collider)) = find("Collider")
            .map(|value| serde_json::from_value::<ludion_spatial::Collider>(value.clone()))
        else {
            continue;
        };
        if !ludion_physics::claims(&collider) {
            continue;
        }
        let (diagnostic, kind, help) = match collider.body {
            ludion_spatial::Body::Rigid(_) => (
                code::HIERARCHY_RIGID_BODY,
                "a rigid body",
                "un-parent it, or join it to the parent with a `Joint`",
            ),
            ludion_spatial::Body::Static(_) => (
                code::HIERARCHY_STATIC_COLLIDER,
                "a static solver collider",
                "make it `body: kinematic`, or un-parent it",
            ),
            ludion_spatial::Body::Kinematic(_) => continue,
        };
        let parent_label = match scene.entities.get(parent).and_then(|p| p.name.as_ref()) {
            Some(name) => format!("entity {parent} (`{name}`)"),
            None => format!("entity {parent}"),
        };
        diagnostics.push(
            Diagnostic::new(
                diagnostic,
                format!("{kind} sits under {parent_label} and would get no physics body"),
            )
            .with_path(format!("/entities/{index}/components/Collider/body"))
            .with_help(help),
        );
    }
    diagnostics
}

/// The components a scene has one of: a prefab is spawned many times, so a part carrying one is
/// refused (`L1229`).
#[doc(hidden)]
pub const PREFAB_SINGLETONS: [&str; 5] = [
    "Camera",
    "DirectionalLight",
    "Environment",
    "PostProcess",
    "GiVolume",
];

/// Every `L1229` a prefab body reports: one per part component that is a scene-wide singleton
/// (`Camera`, `DirectionalLight`, `Environment`, `PostProcess`, `GiVolume`). Takes the body as a
/// [`Scene`] (`PrefabDocument::to_scene`) like its siblings; it names concrete components, which is
/// why it lives here and not in `ludion-scene`.
pub fn prefab_singleton_diagnostics(scene: &Scene) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (index, entity) in scene.entities.iter().enumerate() {
        for (name, _) in &entity.components {
            if !PREFAB_SINGLETONS.contains(&name.as_str()) {
                continue;
            }
            diagnostics.push(
                Diagnostic::new(
                    code::PREFAB_SINGLETON,
                    format!("a prefab part carries `{name}`, of which a scene has one"),
                )
                .with_path(format!("/entities/{index}/components/{name}"))
                .with_help("a prefab is spawned many times; put it in the scene instead"),
            );
        }
    }
    diagnostics
}

/// Every `L1855` a scene flattened through its `base:` reports: a plain entity carrying a
/// scene-wide singleton ([`PREFAB_SINGLETONS`]) that an entity of a deeper file of the chain already
/// carries, one per component and conflict. A conflict is located in the nearer file: the derived
/// scene, or a base that reached the deeper one through its own `base:`. A `Camera` is exempt when
/// either entity also carries `RenderView` (a secondary view may add cameras). Instance parts are
/// `L1229`'s concern. It names concrete components, which is why it lives here and not in
/// `ludion-scene`.
pub fn base_singleton_diagnostics(based: &BasedScene) -> Vec<Diagnostic> {
    let carries = |entity: &SceneEntity, wanted: &str| {
        entity.components.iter().any(|(name, _)| name == wanted)
    };
    let mut diagnostics = Vec::new();
    // Nearest first: the derived scene's own entries, then each base file.
    let levels: Vec<(Option<&str>, Range<usize>)> = std::iter::once((None, based.own.clone()))
        .chain(
            based
                .layers
                .iter()
                .map(|layer| (Some(layer.path.as_str()), layer.entries.clone())),
        )
        .collect();
    for (depth, (file, entries)) in levels.iter().enumerate() {
        for index in entries.clone() {
            let entity = &based.scene.entities[index];
            if entity.instance.is_some() {
                continue;
            }
            for (name, _) in &entity.components {
                if !PREFAB_SINGLETONS.contains(&name.as_str()) {
                    continue;
                }
                let held = levels[depth + 1..].iter().find_map(|(holder_file, range)| {
                    let found = range.clone().find(|&at| {
                        let other = &based.scene.entities[at];
                        other.instance.is_none()
                            && carries(other, name)
                            && !(name == "Camera"
                                && (carries(entity, "RenderView") || carries(other, "RenderView")))
                    });
                    found.map(|at| (*holder_file, range.start, at))
                });
                let Some((holder_file, holder_start, at)) = held else {
                    continue;
                };
                let holder = based.scene.entities[at]
                    .name
                    .as_deref()
                    .unwrap_or("(unnamed)");
                let in_file = holder_file.unwrap_or_default();
                let related = Diagnostic::new(
                    code::SCENE_BASE_SINGLETON,
                    format!("in `{in_file}`: `{holder}` carries `{name}`"),
                )
                .with_path(format!("/entities/{}", at - holder_start));
                let message =
                    format!("the base scene already carries `{name}`, of which a scene has one");
                let mut diagnostic = Diagnostic::new(
                    code::SCENE_BASE_SINGLETON,
                    match file {
                        Some(path) => format!("in `{path}`: {message}"),
                        None => message,
                    },
                )
                .with_path(format!(
                    "/entities/{}/components/{name}",
                    index - entries.start
                ))
                .with_help("edit it in the base scene, or drop the base's");
                diagnostic.related.push(related);
                if file.is_some() {
                    diagnostic.related.push(
                        Diagnostic::new(code::SCENE_BASE_SINGLETON, "inherited through `base:`")
                            .with_path("/base"),
                    );
                }
                diagnostics.push(diagnostic);
            }
        }
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_scene::BaseLayer;
    use serde_json::json;

    fn entity(name: &str, components: &[&str]) -> SceneEntity {
        SceneEntity {
            name: Some(name.to_owned()),
            components: components
                .iter()
                .map(|c| ((*c).to_owned(), json!({})))
                .collect(),
            ..SceneEntity::default()
        }
    }

    /// A base file of `base` entities followed by an own file of `own` entities.
    fn based(base: &[SceneEntity], own: &[SceneEntity]) -> BasedScene {
        let mut scene = Scene::default();
        scene.entities.extend(base.iter().cloned());
        scene.entities.extend(own.iter().cloned());
        BasedScene {
            scene,
            layers: vec![BaseLayer {
                path: "world/common.yaml".into(),
                entries: 0..base.len(),
            }],
            own: base.len()..base.len() + own.len(),
            header: Scene::default(),
        }
    }

    #[test]
    fn a_singleton_the_base_carries_is_refused_at_the_derived_entity() {
        let found = base_singleton_diagnostics(&based(
            &[entity("plain", &[]), entity("sun", &["DirectionalLight"])],
            &[entity("lamp", &["DirectionalLight", "Transform"])],
        ));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, code::SCENE_BASE_SINGLETON);
        assert_eq!(
            found[0].path.as_deref(),
            Some("/entities/0/components/DirectionalLight")
        );
        assert_eq!(found[0].related[0].path.as_deref(), Some("/entities/1"));
        assert!(found[0].related[0].message.contains("`sun` carries"));
    }

    #[test]
    fn a_singleton_only_the_derived_scene_carries_is_accepted() {
        assert!(
            base_singleton_diagnostics(&based(
                &[entity("rock", &["Transform"])],
                &[entity("sun", &["DirectionalLight", "Camera"])],
            ))
            .is_empty()
        );
    }

    #[test]
    fn a_camera_is_refused_unless_either_side_is_a_render_view() {
        let plain = |extra: &[&str]| {
            let mut components = vec!["Camera"];
            components.extend(extra);
            entity("cam", &components)
        };
        let count = |base: SceneEntity, own: SceneEntity| {
            base_singleton_diagnostics(&based(&[base], &[own])).len()
        };
        assert_eq!(count(plain(&[]), plain(&[])), 1);
        assert_eq!(count(plain(&[]), plain(&["RenderView"])), 0);
        assert_eq!(count(plain(&["RenderView"]), plain(&[])), 0);
    }

    #[test]
    fn a_conflict_between_two_bases_is_located_in_the_nearer_file() {
        let mut scene = Scene::default();
        scene.entities.push(entity("sun", &["DirectionalLight"]));
        scene.entities.push(entity("floor", &["Transform"]));
        scene
            .entities
            .push(entity("mid-sun", &["DirectionalLight"]));
        scene.entities.push(entity("leaf", &["Transform"]));
        let found = base_singleton_diagnostics(&BasedScene {
            scene,
            layers: vec![
                BaseLayer {
                    path: "mid.yaml".into(),
                    entries: 2..3,
                },
                BaseLayer {
                    path: "common.yaml".into(),
                    entries: 0..2,
                },
            ],
            own: 3..4,
            header: Scene::default(),
        });
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].path.as_deref(),
            Some("/entities/0/components/DirectionalLight")
        );
        assert!(found[0].message.starts_with("in `mid.yaml`: "));
        assert!(
            found[0].related[0]
                .message
                .contains("in `common.yaml`: `sun`")
        );
        assert_eq!(found[0].related[0].path.as_deref(), Some("/entities/0"));
        assert_eq!(found[0].related[1].path.as_deref(), Some("/base"));
    }
}
