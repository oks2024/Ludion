//! The scene's top-level `cover:` block: the built-in hosts read it into a [`CoverConfig`] and
//! install [`Cover`](crate::Cover), so `ludion render --debug-draw cover` draws a scene's cover
//! places with no game. A game's engine configures cover with `.cover(..)` and ignores the block.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::suggest;
use ludion_ecs::World;
use ludion_scene::{COVER_KEY_ORDER, COVER_LEVEL_KEY_ORDER, Scene};
use serde_json::{Map, Value};

use crate::cover::Cover;
use crate::cover_source::{CoverConfig, CoverLevel};

/// The scene's cover config: `None` when it authors no `cover:` block. The authored mapping is
/// merged over [`CoverConfig::default`], so a scene writes only what differs; `levels` is replaced
/// as a whole. A layer name the scene does not declare is left to `check-scene` (`L4151`): the
/// other layers still give places.
///
/// # Errors
/// `L4150` for an unknown key, a wrong type or a value [`CoverConfig::validate`] refuses (at
/// `/cover/...`), and at `/cover` when the scene has no `physics:` block.
///
/// # Example
/// ```
/// use ludion_engine::scene_cover_config;
///
/// let text = "format: 1\nphysics:\n  space: free\ncover:\n  radius: 0.3\nentities: []\n";
/// let scene = ludion_scene::parse(text).unwrap();
/// assert_eq!(scene_cover_config(&scene).unwrap().unwrap().radius, 0.3);
/// ```
pub fn scene_cover_config(scene: &Scene) -> Result<Option<CoverConfig>, Vec<Diagnostic>> {
    let Some(authored) = &scene.cover else {
        return Ok(None);
    };
    let Some(authored) = authored.as_object() else {
        return Err(vec![invalid(
            "/cover",
            "`cover` must be a mapping".into(),
            None,
        )]);
    };
    let mut diagnostics = Vec::new();
    let mut merged = match serde_json::to_value(CoverConfig::default()) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    for (key, value) in authored {
        let path = format!("/cover/{key}");
        if !COVER_KEY_ORDER.contains(&key.as_str()) {
            diagnostics.push(unknown_key(&path, "cover", key, &COVER_KEY_ORDER));
            continue;
        }
        if key == "levels" {
            level_diagnostics(value, &mut diagnostics);
        } else {
            let mut probe = merged.clone();
            probe.insert(key.clone(), value.clone());
            if let Err(error) = serde_json::from_value::<CoverConfig>(Value::Object(probe)) {
                diagnostics.push(invalid(
                    &path,
                    format!("`cover.{key}` is the wrong type: {error}"),
                    None,
                ));
                continue;
            }
        }
        merged.insert(key.clone(), value.clone());
    }
    let config = if diagnostics.is_empty() {
        match serde_json::from_value::<CoverConfig>(Value::Object(merged)) {
            Ok(config) => {
                if let Err(d) = config.validate() {
                    let path = format!("/cover{}", d.path.as_deref().unwrap_or(""));
                    diagnostics.push(d.with_path(path));
                }
                Some(config)
            }
            Err(error) => {
                diagnostics.push(invalid("/cover", error.to_string(), None));
                None
            }
        }
    } else {
        None
    };
    if scene.physics.is_none() {
        diagnostics.push(invalid(
            "/cover",
            "the scene authors a `cover:` block but no `physics:` block, so it has no static \
             colliders to offer cover"
                .into(),
            Some(
                "add `physics: {space: free}` (or the space the scene uses) beside `cover:`".into(),
            ),
        ));
    }
    if diagnostics.is_empty() {
        Ok(config)
    } else {
        Err(diagnostics)
    }
}

/// [`scene_cover_config`]'s diagnostics and `L4151` for each layer the scene does not declare, for
/// `check-scene`.
pub(crate) fn scene_cover_diagnostics(scene: &Scene) -> Vec<Diagnostic> {
    let config = match scene_cover_config(scene) {
        Ok(Some(config)) => config,
        Ok(None) => return Vec::new(),
        Err(diagnostics) => return diagnostics,
    };
    let matrix = scene.physics.as_ref().map(|physics| physics.layer_matrix());
    let declared: Vec<&str> = match &matrix {
        Some(matrix) => matrix.names().iter().map(String::as_str).collect(),
        None => vec![ludion_scene::DEFAULT_LAYER],
    };
    config
        .layers
        .iter()
        .enumerate()
        .filter(|(_, name)| !declared.contains(name))
        .map(|(i, name)| {
            let near = match suggest::nearest(name, declared.iter().copied()) {
                Some(near) => format!("did you mean `{near}`? "),
                None => String::new(),
            };
            Diagnostic::new(
                code::COVER_LAYER_UNKNOWN,
                format!("the cover layer `{name}` offers nothing: the scene has no such layer"),
            )
            .with_path(format!("/cover/layers/{i}"))
            .with_help(format!(
                "{near}the scene's layers are {}; declare it under `physics.layers`",
                declared.join(", ")
            ))
        })
        .collect()
}

/// Inserts [`Cover`] into `world` when the scene authors a `cover:` block.
pub(crate) fn install(world: &mut World, scene: &Scene) -> Result<(), Vec<Diagnostic>> {
    if let Some(config) = scene_cover_config(scene)? {
        world.insert_resource(Cover::new(config).map_err(|d| vec![d])?);
    }
    Ok(())
}

fn level_diagnostics(value: &Value, diagnostics: &mut Vec<Diagnostic>) {
    let Some(items) = value.as_array() else {
        diagnostics.push(invalid(
            "/cover/levels",
            "`cover.levels` must be a list of levels".into(),
            None,
        ));
        return;
    };
    for (index, item) in items.iter().enumerate() {
        let path = format!("/cover/levels/{index}");
        let Some(map) = item.as_object() else {
            diagnostics.push(invalid(
                &path,
                format!("cover level {index} must be a mapping"),
                None,
            ));
            continue;
        };
        let mut known = true;
        for key in map
            .keys()
            .filter(|key| !COVER_LEVEL_KEY_ORDER.contains(&key.as_str()))
        {
            diagnostics.push(unknown_key(
                &format!("{path}/{key}"),
                "cover level",
                key,
                &COVER_LEVEL_KEY_ORDER,
            ));
            known = false;
        }
        if known && let Err(error) = serde_json::from_value::<CoverLevel>(item.clone()) {
            diagnostics.push(invalid(
                &path,
                format!("cover level {index} is invalid: {error}"),
                Some("a level sets `name` and `height`".into()),
            ));
        }
    }
}

fn unknown_key(path: &str, what: &str, key: &str, known: &[&str]) -> Diagnostic {
    let help = match suggest::nearest(key, known.iter().copied()) {
        Some(near) => format!("did you mean `{near}`? the keys are {}", known.join(", ")),
        None => format!("the keys are {}", known.join(", ")),
    };
    invalid(path, format!("`{key}` is not a {what} key"), Some(help))
}

fn invalid(path: &str, message: String, help: Option<String>) -> Diagnostic {
    let d = Diagnostic::new(code::COVER_CONFIG_INVALID, message).with_path(path);
    d.with_help(help.unwrap_or_else(|| "see `ludion docs cover-places` for the cover keys".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_draw::DebugCategories;
    use ludion_renderer::{FrameSize, QualityParams};

    const ENTITIES: &str = "entities:
  - name: floor
    components:
      Transform:
        translation:
          - 0.0
          - -0.5
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 6.0
              - 0.5
              - 6.0
        body: static
  - name: wall
    components:
      Transform:
        translation:
          - 0.0
          - 0.75
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 2.0
              - 0.75
              - 0.25
        body: static
";

    const COVER: &str = "cover:\n  radius: 0.3\n";

    fn scene(cover: &str, physics: bool) -> String {
        let physics = if physics {
            "physics:\n  space: free\n"
        } else {
            ""
        };
        format!("format: 1\nseed: 1\n{physics}{cover}{ENTITIES}")
    }

    fn diagnostics(text: &str) -> Vec<Diagnostic> {
        scene_cover_diagnostics(&ludion_scene::parse(text).unwrap())
    }

    fn extract(text: &str, frames: u64) -> (ludion_renderer::RenderScene, Vec<&'static str>) {
        let dir = std::env::temp_dir().join(format!(
            "ludion-scene-cover-{}-{frames}-{}",
            std::process::id(),
            text.len()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("scene.yaml");
        std::fs::write(&path, text).unwrap();
        let (render_scene, _, drawn) = crate::render::extract_scene_file(
            &crate::builtin_registry(),
            &path,
            FrameSize::native(64, 64),
            &[],
            frames,
            &QualityParams::default(),
            &DebugCategories::parse("cover"),
            None,
        )
        .unwrap_or_else(|d| panic!("{d:?}"));
        let _ = std::fs::remove_dir_all(dir);
        (render_scene, drawn)
    }

    #[test]
    fn a_cover_block_draws_its_places_before_and_after_ticking() {
        for frames in [0, 2] {
            let (render_scene, drawn) = extract(&scene(COVER, true), frames);
            assert!(!render_scene.debug_lines.is_empty(), "frames {frames}");
            for category in ["cover", "cover:places", "cover:moves"] {
                assert!(drawn.contains(&category), "frames {frames}: {drawn:?}");
            }
        }
    }

    #[test]
    fn no_cover_block_draws_no_places() {
        let (render_scene, drawn) = extract(&scene("", true), 0);
        assert!(render_scene.debug_lines.is_empty());
        assert!(!drawn.contains(&"cover"), "{drawn:?}");
    }

    #[test]
    fn install_inserts_cover_only_when_authored() {
        let mut world = World::new();
        let parsed = ludion_scene::parse(&scene(COVER, true)).unwrap();
        install(&mut world, &parsed).unwrap();
        assert_eq!(world.resource::<Cover>().unwrap().config().radius, 0.3);
        let mut bare = World::new();
        install(&mut bare, &ludion_scene::parse(&scene("", true)).unwrap()).unwrap();
        assert!(bare.resource::<Cover>().is_none());
    }

    #[test]
    fn diagnostics_are_located_and_coded() {
        let hit = |text: &str, code: &str, path: &str| {
            let found = diagnostics(text);
            assert!(
                found
                    .iter()
                    .any(|d| d.code.as_str() == code && d.path.as_deref() == Some(path)),
                "{text}: {found:?}"
            );
            found
        };
        let found = hit(
            &scene("cover:\n  radis: 0.3\n", true),
            "L4150",
            "/cover/radis",
        );
        assert!(
            found[0].help.as_deref().unwrap().contains("`radius`"),
            "{found:?}"
        );
        hit(
            &scene("cover:\n  radius: a\n", true),
            "L4150",
            "/cover/radius",
        );
        hit(
            &scene("cover:\n  radius: -1.0\n", true),
            "L4150",
            "/cover/radius",
        );
        hit(
            &scene("cover:\n  levels:\n    - name: a\n", true),
            "L4150",
            "/cover/levels/0",
        );
        hit(
            &scene(
                "cover:\n  levels:\n    - name: a\n      height: 1.0\n      tall: 2\n",
                true,
            ),
            "L4150",
            "/cover/levels/0/tall",
        );
        hit(&scene(COVER, false), "L4150", "/cover");
        hit(
            &scene("cover:\n  layers:\n    - default\n    - wals\n", true),
            "L4151",
            "/cover/layers/1",
        );
        assert!(diagnostics(&scene(COVER, true)).is_empty());
        assert!(diagnostics(&scene("", false)).is_empty());
        // An undeclared layer is the check's to report: the block itself still installs.
        let parsed = ludion_scene::parse(&scene("cover:\n  layers:\n    - wals\n", true)).unwrap();
        assert!(scene_cover_config(&parsed).unwrap().is_some());
        let surfaced =
            crate::scene_check::scene_engine_diagnostics(std::path::Path::new("."), &parsed);
        assert!(
            surfaced.iter().any(|d| d.code.as_str() == "L4151"),
            "{surfaced:?}"
        );
    }

    #[test]
    fn levels_replace_the_defaults_as_a_whole() {
        let text = scene(
            "cover:\n  levels:\n    - name: waist\n      height: 1.0\n",
            true,
        );
        let config = scene_cover_config(&ludion_scene::parse(&text).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(config.levels.len(), 1);
        assert_eq!(config.levels[0].name, "waist");
    }

    #[test]
    fn key_order_lists_match_the_config_structs() {
        let order = |schema: schemars::Schema| -> Vec<String> {
            let value = serde_json::to_value(schema).unwrap();
            value["properties"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect()
        };
        assert_eq!(order(schemars::schema_for!(CoverConfig)), COVER_KEY_ORDER);
        assert_eq!(
            order(schemars::schema_for!(CoverLevel)),
            COVER_LEVEL_KEY_ORDER
        );
    }

    #[test]
    fn scene_text_keeps_the_cover_block() {
        let mut engine = crate::Engine::new();
        engine.load_inline_scene(&scene(COVER, true)).unwrap();
        let text = engine.scene_text().unwrap();
        assert!(text.contains("cover:\n  radius: 0.3\n"), "{text}");
    }
}
