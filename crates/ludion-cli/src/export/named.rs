//! Every file a shipped scene, prefab, voxel model or assembly names has to be in the export.
//!
//! The export does not judge a document: one that does not parse is passed over, as are components
//! the built-in registry does not know.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use ludion_core::diagnostics::{Diagnostic, pointer_token};
use ludion_core::paths::{normalize, sibling, slash, starts_with_ignore_case};
use ludion_ecs::Registry;
use ludion_scene::{AssemblyDocument, KindSniff, PrefabDocument, Scene, sniff_kind};
use serde_json::Value;

use super::content::Content;
use super::export_failed;

/// The documents a field may name a missing file in, because the engine never opens it there.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unread {
    Anywhere,
    SceneWithoutPhysics,
}

/// Component, start of the field's pointer, where. A field not listed is checked.
const UNREAD: &[(&str, &str, Unread)] = &[
    // A swing refuses a `mesh` shape.
    ("MeleeSwing", "/shape/", Unread::Anywhere),
    // Only the kind of its mode is compared.
    ("CameraRig", "/state/last_applied/", Unread::Anywhere),
    // No body is built. A prefab is still checked: it may spawn into a scene with physics.
    ("Collider", "/shape/mesh/path", Unread::SceneWithoutPhysics),
];

/// One path a document names.
struct Named {
    document: String,
    pointer: String,
    path: String,
    /// A scene's paths may also start at the default scene's folder.
    in_scene: bool,
}

/// Refuses when a scene, prefab or voxel model of `content` names a file `content` does not hold.
///
/// `default_scene` and `folders` are project-relative: the manifest's scene and what ships.
pub(super) fn check(
    project: &Path,
    content: &Content,
    default_scene: &Path,
    folders: &[String],
) -> Result<(), Diagnostic> {
    let Documents {
        scenes,
        prefabs,
        models,
    } = documents(content)?;
    let registry = ludion_engine::builtin_registry();
    let physics = with_physics(&scenes);
    let mut named = Vec::new();
    for (key, scene) in &scenes {
        let mut walk = Walk {
            registry: &registry,
            document: key,
            in_scene: true,
            without_physics: !physics.contains(key),
            named: &mut named,
        };
        if let Some(base) = &scene.base {
            walk.push("/base".to_string(), base);
        }
        for (index, path) in scene.preload.iter().enumerate() {
            walk.push(format!("/preload/{index}"), path);
        }
        walk.entities(&scene.entities);
    }
    for (key, prefab) in &prefabs {
        let mut walk = Walk {
            registry: &registry,
            document: key,
            in_scene: false,
            without_physics: false,
            named: &mut named,
        };
        for clip in &prefab.clips {
            walk.push(format!("/clips/{}", pointer_token(&clip.name)), &clip.file);
        }
        walk.entities(&prefab.entities);
    }

    for (document, pointer, path) in models {
        Walk {
            registry: &registry,
            document: &document,
            in_scene: false,
            without_physics: false,
            named: &mut named,
        }
        .push(pointer, &path);
    }

    let by_case: BTreeMap<String, &String> = content
        .files
        .keys()
        .map(|key| (key.to_lowercase(), key))
        .collect();
    let default_scene = slash(default_scene);
    let (mut missing, mut other_faults) = (Vec::new(), false);
    for named in &named {
        if let Some(fault) = fault(project, content, &by_case, &default_scene, named) {
            other_faults |= !fault.left_out;
            missing.push(fault.line);
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let folders: Vec<String> = folders
        .iter()
        .map(|folder| format!("`{folder}/`"))
        .collect();
    let help = if other_faults {
        format!(
            "the export holds {}; move each file into one of these folders or add its folder to \
             `[cook] roots` in `ludion.toml`, and correct a path that is misspelled",
            folders.join(", ")
        )
    } else {
        format!(
            "dot entries and `save/` are left out of an export; move each file elsewhere in {}",
            folders.join(", ")
        )
    };
    Err(export_failed(
        format!(
            "the export would not hold every file its scenes and prefabs name, so the exported \
             game cannot load them:\n  {}",
            missing.join("\n  ")
        ),
        &help,
    ))
}

/// One named file the export does not hold.
struct Fault {
    line: String,
    /// The file is in a folder an export leaves out.
    left_out: bool,
}

#[derive(Default)]
struct Documents {
    scenes: BTreeMap<String, Scene>,
    prefabs: BTreeMap<String, PrefabDocument>,
    /// The files voxel models and assemblies name, as (document, pointer, path).
    models: Vec<(String, String, String)>,
}

/// The documents of `content` that name files, by their path below `content/`.
fn documents(content: &Content) -> Result<Documents, Diagnostic> {
    let mut found = Documents::default();
    for (key, file) in &content.files {
        let yaml = Path::new(key).extension().is_some_and(|ending| {
            ending.eq_ignore_ascii_case("yaml") || ending.eq_ignore_ascii_case("yml")
        });
        if !yaml {
            continue;
        }
        let bytes = std::fs::read(&file.source).map_err(|err| {
            export_failed(
                format!("could not read `{key}`: {err}"),
                "check the file's permissions",
            )
        })?;
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        // The cheap scan first: a full parse of every mesh document would take most of the export.
        let kind = match sniff_kind(&text) {
            KindSniff::Absent => None,
            KindSniff::Kind(kind) => Some(kind.to_string()),
            KindSniff::Undecided => ludion_scene::peek_kind(&text),
        };
        match kind.as_deref() {
            None => {
                if let Ok(scene) = ludion_scene::parse(&text) {
                    found.scenes.insert(key.clone(), scene);
                }
            }
            Some("prefab") => {
                if let Ok(prefab) = ludion_scene::parse_prefab(&text) {
                    found.prefabs.insert(key.clone(), prefab);
                }
            }
            Some("voxel") => {
                if let Ok(voxel) = ludion_scene::parse_voxel(&text)
                    && let Some(include) = voxel.palette_include
                {
                    let named = (key.clone(), "/palette/from".to_string(), include.from);
                    found.models.push(named);
                }
            }
            Some("assembly") => {
                if let Ok(assembly) = ludion_scene::parse_assembly(&text) {
                    let named = assembly_files(assembly)
                        .map(|(pointer, path)| (key.clone(), pointer, path));
                    found.models.extend(named);
                }
            }
            Some(_) => {}
        }
    }
    Ok(found)
}

/// The files an assembly names, each with its pointer.
fn assembly_files(assembly: AssemblyDocument) -> impl Iterator<Item = (String, String)> {
    let palette = assembly
        .palette_include
        .map(|include| ("/palette/from".to_string(), include.from));
    let mesh = assembly.mesh.map(|mesh| ("/mesh".to_string(), mesh));
    let parts = assembly
        .parts
        .into_iter()
        .enumerate()
        .map(|(index, part)| (format!("/parts/{index}/file"), part.file));
    let clips = assembly
        .clips
        .into_iter()
        .map(|clip| (format!("/clips/{}", pointer_token(&clip.name)), clip.file));
    palette.into_iter().chain(mesh).chain(parts).chain(clips)
}

/// The scenes that are loaded with physics somewhere: by their own block or a base's, and every
/// base of such a scene. A base that cannot be found counts as having one.
fn with_physics(scenes: &BTreeMap<String, Scene>) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for key in scenes.keys() {
        let mut chain = vec![key.clone()];
        let mut physics = false;
        let mut current = &scenes[key];
        loop {
            physics |= current.physics.is_some();
            let Some(base) = &current.base else {
                break;
            };
            let base = sibling(chain.last().expect("starts with the scene"), base);
            if chain.contains(&base) {
                break;
            }
            let Some(next) = scenes.get(&base) else {
                physics = true;
                break;
            };
            current = next;
            chain.push(base);
        }
        if physics {
            found.extend(chain);
        }
    }
    found
}

/// Collects the paths one document names.
struct Walk<'a> {
    registry: &'a Registry,
    document: &'a str,
    in_scene: bool,
    without_physics: bool,
    named: &'a mut Vec<Named>,
}

impl Walk<'_> {
    fn push(&mut self, pointer: String, path: &str) {
        if !path.is_empty() {
            self.named.push(Named {
                document: self.document.to_string(),
                pointer,
                path: path.to_string(),
                in_scene: self.in_scene,
            });
        }
    }

    fn entities(&mut self, entities: &[ludion_scene::SceneEntity]) {
        for (index, entity) in entities.iter().enumerate() {
            let at = format!("/entities/{index}");
            self.components(&format!("{at}/components"), &entity.components);
            let Some(instance) = &entity.instance else {
                continue;
            };
            self.push(format!("{at}/prefab"), &instance.prefab);
            for (part, components) in &instance.overrides {
                self.components(
                    &format!("{at}/overrides/{}", pointer_token(part)),
                    components,
                );
            }
        }
    }

    fn components(&mut self, at: &str, components: &[(String, Value)]) {
        for (name, value) in components {
            let Some(info) = self.registry.get(name) else {
                continue;
            };
            let without_physics = self.without_physics;
            let used = used_glyphs(name, value);
            let mut found = Vec::new();
            info.for_each_asset_path(&mut value.clone(), &mut |pointer, path| {
                let unread = UNREAD.iter().any(|(component, field, unread)| {
                    component == name
                        && pointer.starts_with(field)
                        && (*unread == Unread::Anywhere || without_physics)
                });
                let unused = used.as_ref().is_some_and(|used| {
                    pointer
                        .strip_prefix("/legend/")
                        .and_then(|rest| rest.split('/').next())
                        .is_some_and(|glyph| !used.contains(&unescaped(glyph)))
                });
                if !unread && !unused {
                    found.push((
                        format!("{at}/{}{pointer}", pointer_token(name)),
                        path.clone(),
                    ));
                }
            });
            for (pointer, path) in found {
                self.push(pointer, &path);
            }
        }
    }
}

/// The legend glyphs the rows of a grid use: the engine opens no other entry. `None` for a value
/// with no rows, such as an override of the legend alone, where any entry may be used.
fn used_glyphs(component: &str, value: &Value) -> Option<BTreeSet<String>> {
    if component != "MeshGrid" && component != "Tilemap" {
        return None;
    }
    let rows = value.get("rows")?.as_array()?;
    Some(
        rows.iter()
            .filter_map(Value::as_str)
            .flat_map(str::chars)
            .map(String::from)
            .collect(),
    )
}

/// The key a JSON Pointer reference token spells.
fn unescaped(token: &str) -> String {
    token.replace("~1", "/").replace("~0", "~")
}

/// What keeps `named` out of the export, or `None` when the export holds the file.
fn fault(
    project: &Path,
    content: &Content,
    by_case: &BTreeMap<String, &String>,
    default_scene: &str,
    named: &Named,
) -> Option<Fault> {
    let Named {
        document,
        pointer,
        path,
        ..
    } = named;
    let rooted = path.starts_with(['/', '\\']) || path.as_bytes().get(1) == Some(&b':');
    let mut candidates = Vec::new();
    if rooted {
        candidates.push(normalize(path));
    } else {
        candidates.push(sibling(document, path));
        if named.in_scene {
            candidates.push(sibling(default_scene, path));
        }
    }
    if !rooted && candidates.iter().any(|c| content.files.contains_key(c)) {
        return None;
    }
    let at = format!("named at {document} {pointer}");
    let kept = |line: String| Fault {
        line,
        left_out: false,
    };
    let climbs = |c: &String| c == ".." || c.starts_with("../");
    if !rooted
        && let Some((candidate, on_disk)) = candidates
            .iter()
            .find_map(|c| Some((c, by_case.get(&c.to_lowercase())?)))
    {
        return Some(kept(format!(
            "`{candidate}` differs in letter case from `{on_disk}`, {at}"
        )));
    }
    let elsewhere = candidates
        .iter()
        .find(|c| !climbs(c) && project.join(c).is_file());
    // The folder of the default scene's player profile.
    let save = sibling(default_scene, "save");
    Some(match elsewhere {
        Some(file)
            if file.split('/').any(|part| part.starts_with('.'))
                || starts_with_ignore_case(Path::new(file), Path::new(&save)) =>
        {
            Fault {
                line: format!("`{file}` is left out of an export, {at}"),
                left_out: true,
            }
        }
        Some(file) => kept(format!("`{file}` is outside the exported folders, {at}")),
        None if rooted || candidates.iter().all(climbs) => {
            kept(format!("`{path}` is outside the exported folders, {at}"))
        }
        None => kept(format!("`{}` is not there, {at}", candidates[0])),
    })
}
