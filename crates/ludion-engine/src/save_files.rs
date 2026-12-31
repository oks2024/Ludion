//! The files a saved world names, checked before a load from disk replaces the running one.
//!
//! A required file is one the world cannot stand without: its absence refuses every load. A drawn
//! file refuses only when it was there at the save. Sounds are neither: a missing one costs a
//! sound, a refusal costs the run. A load also refuses content that is there and does not read.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;

use ludion_assets::AssetRoot;
use ludion_camera::RigMode;
use ludion_ecs::{Registry, World};
use ludion_scene::KindSniff;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::sequences::{SEQUENCE_KIND, SequenceDoc};
use crate::{Engine, collider_mesh, terrain};

/// The paths of components whose schema marks none.
const UNMARKED: [(&str, &str); 3] = [
    ("UiRadial", "/items/*/atlas"),
    ("PairedAction", "/document"),
    ("PrefabInstance", "/source"),
];

/// Marked paths nothing reads after a load: `melee_step` reports a mesh shape (`L4394`), and a
/// rig's last applied config is only compared with the one in force.
const UNREAD: [(&str, &str); 2] = [
    ("MeleeSwing", "/shape/"),
    ("CameraRig", "/state/last_applied/"),
];

/// How many files a reason names.
const NAMED: usize = 5;

/// The paths a saved world names, normalized; no path is in both `required` and `drawn`.
#[derive(Debug, Default, PartialEq, Eq)]
struct Needed {
    required: BTreeSet<String>,
    drawn: BTreeSet<String>,
    /// The `required` paths a restore parses.
    meshes: BTreeSet<String>,
    terrains: BTreeSet<String>,
    /// The sequences playing, by path and by the text its world had reloaded for it, if any, each
    /// with the tick its players furthest behind have passed.
    sequences: BTreeMap<(String, Option<String>), Option<u32>>,
}

fn is_sound(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".wav") || lower.ends_with(".ogg")
}

/// `path` normalized, unless there is nothing to test: none, a sound, or a text held without a
/// file.
fn wanted(path: &str, held: &BTreeSet<String>) -> Option<String> {
    if path.is_empty() || is_sound(path) {
        return None;
    }
    let path = ludion_core::paths::normalize(path);
    (!held.contains(&path)).then_some(path)
}

/// Collects from `document`, a snapshot, and from each checkpoint it holds. `held` are the keys
/// of the builder's texts.
fn collect(registry: &Registry, document: &Value, held: &BTreeSet<String>) -> Needed {
    let mut needed = Needed::default();
    collect_world(registry, document, held, &mut needed);
    let slots = document
        .pointer("/checkpoints/slots")
        .and_then(Value::as_array);
    for slot in slots.into_iter().flatten() {
        if let Some(world) = slot.get("slot") {
            collect_world(registry, world, held, &mut needed);
        }
    }
    needed.drawn.retain(|path| !needed.required.contains(path));
    needed
}

fn collect_world(registry: &Registry, world: &Value, held: &BTreeSet<String>, needed: &mut Needed) {
    let mut held = held.clone();
    let reloads = world.get("doc_reloads").and_then(Value::as_array);
    held.extend(
        reloads
            .into_iter()
            .flatten()
            .filter_map(|reload| reload.get("key").and_then(Value::as_str))
            .map(ludion_core::paths::normalize),
    );
    // The sequences this world reloaded before the save.
    let reloaded: BTreeMap<String, &str> = reloads
        .into_iter()
        .flatten()
        .filter_map(|reload| {
            let text = |field| reload.get(field).and_then(Value::as_str);
            (text("kind")? == SEQUENCE_KIND).then_some(())?;
            let key = ludion_core::paths::normalize(text("key")?);
            Some((key, text("document")?))
        })
        .collect();
    // Without physics nothing reads a collider's mesh.
    let physics = world
        .get("scene_physics")
        .is_some_and(|physics| !physics.is_null());
    let entities = ["entities", "presentation"]
        .iter()
        .filter_map(|list| world.get(list).and_then(Value::as_array))
        .flatten();
    for entity in entities {
        let Some(components) = entity.get("components").and_then(Value::as_object) else {
            continue;
        };
        for (name, value) in components {
            match name.as_str() {
                "AudioEmitter" => {}
                // Every such entity is a playing sequence, and a span in flight goes on along
                // its path.
                "SequencePlayer" => {
                    let sequence = value.get("sequence").and_then(Value::as_str);
                    if let Some(sequence) = sequence {
                        let passed = value.get("applied_through").and_then(Value::as_u64);
                        let passed = passed.and_then(|tick| u32::try_from(tick).ok());
                        let path = ludion_core::paths::normalize(sequence);
                        let text = reloaded.get(&path).map(|text| (*text).to_string());
                        needed
                            .sequences
                            .entry((path, text))
                            .and_modify(|earliest| *earliest = (*earliest).min(passed))
                            .or_insert(passed);
                    }
                    let spans = value.get("spans").and_then(Value::as_array);
                    let paths = sequence.into_iter().chain(
                        spans
                            .into_iter()
                            .flatten()
                            .filter_map(|span| span.pointer("/motion/path/path")?.as_str()),
                    );
                    needed
                        .required
                        .extend(paths.filter_map(|path| wanted(path, &held)));
                }
                "Collider" if !physics => {}
                "PrefabInstance" if !plays_prefab(entity, components) => {}
                name => {
                    let mut paths = BTreeSet::new();
                    collect_component(registry, name, value, &held, &mut paths);
                    let parsed = match name {
                        "Collider" => Some(&mut needed.meshes),
                        "Terrain" => Some(&mut needed.terrains),
                        _ => None,
                    };
                    match parsed {
                        Some(parsed) => {
                            parsed.extend(paths.iter().cloned());
                            needed.required.extend(paths);
                        }
                        None => needed.drawn.extend(paths),
                    }
                }
            }
        }
    }
}

fn collect_component(
    registry: &Registry,
    name: &str,
    value: &Value,
    held: &BTreeSet<String>,
    into: &mut BTreeSet<String>,
) {
    let Some(info) = registry.get(name) else {
        return;
    };
    let unmarked: Vec<String>;
    let patterns = if info.asset_paths().is_empty() {
        unmarked = UNMARKED
            .iter()
            .filter(|(component, _)| *component == name)
            .map(|(_, pattern)| (*pattern).to_string())
            .collect();
        &unmarked[..]
    } else {
        info.asset_paths()
    };
    if patterns.is_empty() {
        return;
    }
    let patterns: Vec<String> = patterns
        .iter()
        .filter(|pattern| {
            !UNREAD
                .iter()
                .any(|(component, prefix)| *component == name && pattern.starts_with(prefix))
        })
        .cloned()
        .collect();
    // The visitor rewrites in place, so it gets a copy.
    ludion_ecs::for_each_asset_path(&patterns, &mut value.clone(), &mut |_, path| {
        into.extend(wanted(path, held));
    });
}

/// Whether the entity is a prefab instance's root that its source is read again to pose: the
/// walk extraction makes.
fn plays_prefab(entity: &Value, components: &serde_json::Map<String, Value>) -> bool {
    let is_root = components
        .get("PrefabInstance")
        .and_then(|instance| instance.get("root"))
        .is_some_and(|root| {
            root.get("index") == entity.get("index")
                && root.get("generation") == entity.get("generation")
        });
    let posed = ["Animation", "AnimationLayers"]
        .iter()
        .any(|name| components.contains_key(*name));
    let assembly = components
        .get("Mesh")
        .is_some_and(|mesh| mesh.pointer("/shape/assembly").is_some());
    is_root && posed && !assembly
}

/// The paths the keys after `passed` of the sequence document `source` name: those its roles
/// move along and the tracks its camera rides. A document that does not parse names none.
fn named_by_sequence(source: &str, passed: Option<u32>) -> Vec<String> {
    let Ok(doc) = ludion_scene::parse_doc::<SequenceDoc>(source, SEQUENCE_KIND) else {
        return Vec::new();
    };
    let to_come = |at: u32| passed.is_none_or(|tick| at > tick);
    let moved = doc.tracks.transform.into_iter();
    let moved = moved
        .filter(|key| to_come(key.at))
        .filter_map(|key| key.path);
    let ridden = doc.tracks.camera.into_iter();
    let ridden = ridden
        .filter(|key| to_come(key.at))
        .filter_map(|key| match key.rig?.mode {
            RigMode::Track(track) => Some(track.path),
            _ => None,
        });
    moved.chain(ridden).collect()
}

/// Whether a failed `metadata` says there is no such file. Anything else may pass.
fn says_absent(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// Whether there is no file at `path`. A path the root refuses, or one that cannot be asked about,
/// is not known to be absent.
fn is_absent(root: AssetRoot<'_>, path: &str) -> bool {
    let Ok(full) = ludion_assets::resolve(root, path) else {
        return false;
    };
    match std::fs::metadata(full) {
        Ok(found) => !found.is_file(),
        Err(error) => says_absent(error.kind()),
    }
}

/// The files an atlas, assembly or voxel document at `path` names, one step down. A document that
/// does not read or parse names none, and no other kind is read past its head.
fn named_by_document(root: AssetRoot<'_>, path: &str) -> Vec<String> {
    use std::io::Read;

    if !path.ends_with(".yaml") && !path.ends_with(".yml") {
        return Vec::new();
    }
    let Ok(full) = ludion_assets::resolve(root, path) else {
        return Vec::new();
    };
    // A mesh document is as large as its geometry: the head tells the kind.
    let mut head = Vec::new();
    let read = ludion_assets::check_links(root.dir(), &full)
        .and_then(|()| std::fs::File::open(&full))
        .and_then(|file| file.take(4096).read_to_end(&mut head));
    if read.is_err() {
        return Vec::new();
    }
    let head = String::from_utf8_lossy(&head);
    let kind = match ludion_scene::sniff_kind(&head) {
        KindSniff::Kind(kind @ ("atlas" | "assembly" | "voxel")) => kind,
        _ => return Vec::new(),
    };
    let Ok(source) = ludion_assets::read_to_string(root.dir(), &full) else {
        return Vec::new();
    };
    let files: Vec<String> = match kind {
        "atlas" => ludion_scene::check_atlas(&source)
            .map(|doc| vec![doc.color_map])
            .unwrap_or_default(),
        "assembly" => ludion_scene::parse_assembly(&source)
            .map(|doc| {
                doc.mesh
                    .into_iter()
                    .chain(doc.palette_include.map(|include| include.from))
                    .chain(doc.parts.into_iter().map(|part| part.file))
                    .chain(doc.clips.into_iter().map(|clip| clip.file))
                    .collect()
            })
            .unwrap_or_default(),
        // A save walks every drawn model, and only one with an include names a file.
        _ if source.contains("from:") => ludion_scene::parse_voxel(&source)
            .map(|doc| {
                doc.palette_include
                    .map(|include| include.from)
                    .into_iter()
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    files
        .iter()
        .filter(|file| !file.is_empty())
        .map(|file| ludion_core::paths::sibling(path, file))
        .collect()
}

/// A save's list of files already absent when it was written. Anything else there is `None`,
/// which says nothing about any file.
pub(crate) fn lenient_list<'de, D: Deserializer<'de>>(
    from: D,
) -> Result<Option<Vec<String>>, D::Error> {
    let value = Value::deserialize(from)?;
    Ok(Vec::<String>::deserialize(value).ok())
}

/// The first [`NAMED`] of `clauses`, and how many more there are.
fn named(clauses: &[String], separator: &str) -> String {
    let named = clauses[..clauses.len().min(NAMED)].join(separator);
    match clauses.len().saturating_sub(NAMED) {
        0 => named,
        more => format!("{named}{separator}and {more} more"),
    }
}

/// The reason a load gives for content that does not read, `None` without a fault.
fn unreadable(faults: &[String]) -> Option<String> {
    (!faults.is_empty()).then(|| format!("the game's files do not read: {}", named(faults, "; ")))
}

/// The reason a load gives for `misses`, one clause per file.
fn reason(misses: &[String]) -> String {
    let named = named(misses, ", ");
    format!("files the saved world needs are not there: {named}")
}

impl Engine {
    /// The files `document` names, with the drawn ones its atlas and assembly documents name.
    fn needed_files(&self, document: &Value) -> Needed {
        let held: BTreeSet<String> = self.doc_texts.keys().cloned().collect();
        let mut needed = collect(self.registry(), document, &held);
        let root = AssetRoot::content(self.project_root());
        let played: Vec<String> = needed
            .sequences
            .iter()
            .filter_map(|((path, reloaded), &passed)| {
                let text = reloaded.clone();
                let text = text.or_else(|| self.doc_texts.get(path).map(|doc| doc.text.clone()));
                let text = text.or_else(|| {
                    let file = ludion_assets::resolve(root, path).ok()?;
                    ludion_assets::read_to_string(root.dir(), &file).ok()
                })?;
                Some(named_by_sequence(&text, passed))
            })
            .flatten()
            .collect();
        let below: Vec<String> = needed
            .drawn
            .iter()
            .flat_map(|path| named_by_document(root, path))
            .chain(played)
            .filter_map(|path| wanted(&path, &held))
            .filter(|path| !needed.required.contains(path))
            .collect();
        needed.drawn.extend(below);
        needed
    }

    /// The drawn files of `document` that are not there now, sorted: a save lists them so that a
    /// load does not ask for them.
    pub(crate) fn absent_drawn_files(&self, document: &Value) -> Vec<String> {
        let root = AssetRoot::content(self.project_root());
        self.needed_files(document)
            .drawn
            .into_iter()
            .filter(|path| is_absent(root, path))
            .collect()
    }

    /// Why `document` cannot be loaded for want of files, `None` when it can. `listed` are the
    /// drawn files that were already absent when it was saved; `None`, from a save that does not
    /// say, lets every drawn file be absent.
    pub(crate) fn missing_files(
        &self,
        document: &Value,
        listed: Option<&[String]>,
    ) -> Option<String> {
        let root = AssetRoot::content(self.project_root());
        let needed = self.needed_files(document);
        let required = needed.required.iter().filter_map(|path| {
            let error = ludion_assets::check_readable(root, path).err()?;
            Some(if is_absent(root, path) {
                format!("`{path}` is missing")
            } else {
                format!("`{path}` cannot be opened: {}", error.message)
            })
        });
        let drawn = listed
            .into_iter()
            .flat_map(|listed| needed.drawn.iter().filter(|path| !listed.contains(path)))
            .filter(|path| is_absent(root, path))
            .map(|path| format!("`{path}` is missing"));
        let misses: Vec<String> = required.chain(drawn).collect();
        (!misses.is_empty()).then(|| reason(&misses))
    }

    /// Why the registered documents do not read, `None` when they do. A restore reads them itself
    /// and fails on a broken one, so this is asked only after a failed one, to tell the content's
    /// fault from the save's. Nothing of the save is parsed.
    pub(crate) fn broken_documents(&self) -> Option<String> {
        // A world of its own, as at the build: a validator sees the documents and nothing else.
        let errors = self.prepare_docs_for(&mut World::new(), &Default::default());
        let faults: Vec<String> = errors
            .err()
            .into_iter()
            .flatten()
            .map(|diagnostic| match diagnostic.path {
                Some(path) if !diagnostic.message.contains(&path) => {
                    format!("`{path}`: {}", diagnostic.message)
                }
                _ => diagnostic.message,
            })
            .collect();
        unreadable(&faults)
    }

    /// Why the meshes and terrains `document` stands on do not read, `None` when they do. A restore
    /// does not fail on them: the ground is gone a tick later. So a load asks first.
    pub(crate) fn broken_ground(&self, document: &Value) -> Option<String> {
        let mut faults = Vec::new();
        let needed = self.needed_files(document);
        let root = AssetRoot::content(self.project_root());
        faults.extend(needed.meshes.iter().filter_map(|path| {
            let fault = collider_mesh::load(root, path).err()?;
            Some(format!("`{path}`: {}", fault.message))
        }));
        faults.extend(needed.terrains.iter().filter_map(|path| {
            let fault = terrain::recipe(self.project_root(), path).err()?;
            Some(format!("`{path}`: {}", fault.message))
        }));
        unreadable(&faults)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ludion_testkit::ScratchDir;
    use serde_json::json;

    fn engine(dir: &ScratchDir) -> Engine {
        Engine::builder()
            .project_root(dir.path())
            .sequences()
            .build()
            .expect("boots")
    }

    fn world(components: Value) -> Value {
        json!({ "scene_physics": {}, "entities": [{ "components": components }] })
    }

    fn names(paths: &[&str]) -> BTreeSet<String> {
        paths.iter().map(|path| (*path).to_string()).collect()
    }

    fn write(dir: &ScratchDir, path: &str, text: &str) {
        let full = dir.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }

    #[test]
    fn each_path_lands_in_its_class_once() {
        let dir = ScratchDir::new("save-files-classes");
        let document = json!({
            "scene_physics": {},
            "entities": [
                { "components": {
                    "Collider": { "shape": { "mesh": { "path": "m.mesh.yaml" } } },
                    "Sprite": { "texture": "a.png", "atlas": "" },
                } },
                { "components": {
                    "Terrain": { "source": "hills.yaml" },
                    "SequencePlayer": { "sequence": "cut.yaml" },
                    "Sprite": { "texture": "./a.png" },
                    "UiRadial": { "items": [{ "atlas": "r.atlas.yaml" }] },
                } },
            ],
            "presentation": [{ "components": { "Sprite": { "texture": "p.png" } } }],
        });
        let engine = engine(&dir);
        let needed = collect(engine.registry(), &document, &BTreeSet::new());
        assert_eq!(
            needed.required,
            names(&["cut.yaml", "hills.yaml", "m.mesh.yaml"])
        );
        assert_eq!(needed.drawn, names(&["a.png", "p.png", "r.atlas.yaml"]));
    }

    #[test]
    fn a_world_without_physics_reads_no_collider_mesh_but_still_wants_its_terrain() {
        let dir = ScratchDir::new("save-files-no-physics");
        let document = json!({ "entities": [{ "components": {
            "Collider": { "shape": { "mesh": { "path": "m.mesh.yaml" } } },
            "Terrain": { "source": "hills.yaml" },
        } }] });
        let engine = engine(&dir);
        let needed = collect(engine.registry(), &document, &BTreeSet::new());
        assert_eq!(needed.required, names(&["hills.yaml"]));
        assert!(needed.drawn.is_empty());
    }

    #[test]
    fn a_missing_sound_neither_refuses_nor_is_listed() {
        #[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema, Clone)]
        struct Horn {
            #[schemars(with = "ludion_ecs::AssetPathSchema")]
            blast: String,
        }
        let dir = ScratchDir::new("save-files-sounds");
        let engine = Engine::builder()
            .project_root(dir.path())
            .components(|registry| registry.register::<Horn>("Horn"))
            .build()
            .expect("boots");
        let document = world(json!({
            "AudioEmitter": { "sound": "boom.bin" },
            "AudioZone": { "sound": "wind.wav" },
            "Horn": { "blast": "horn.OGG" },
        }));
        assert_eq!(engine.missing_files(&document, Some(&[])), None);
        assert!(engine.absent_drawn_files(&document).is_empty());
    }

    #[test]
    fn a_text_held_inline_or_reloaded_counts_as_present() {
        let dir = ScratchDir::new("save-files-held");
        let engine = Engine::builder()
            .project_root(dir.path())
            .sequences()
            .doc_text(
                "inline.yaml",
                "format: 1\nkind: sequence\nlength_ticks: 4\ntracks: {}\n",
            )
            .build()
            .expect("boots");
        let mut document = world(json!({
            "SequencePlayer": { "sequence": "inline.yaml" },
            "Sprite": { "texture": "edited.png" },
        }));
        document["doc_reloads"] = json!([{ "key": "edited.png" }]);
        assert_eq!(engine.missing_files(&document, Some(&[])), None);
    }

    #[test]
    fn a_held_checkpoint_is_checked_like_the_world() {
        let dir = ScratchDir::new("save-files-slot");
        let document = json!({ "checkpoints": { "slots": [
            { "slot": world(json!({ "Sprite": { "texture": "old.png" } })) },
        ] } });
        let engine = engine(&dir);
        assert_eq!(engine.absent_drawn_files(&document), ["old.png"]);
    }

    #[test]
    fn a_folder_at_the_path_is_no_file() {
        let dir = ScratchDir::new("save-files-folder");
        std::fs::create_dir(dir.join("a.png")).unwrap();
        let document = world(json!({ "Sprite": { "texture": "a.png" } }));
        assert_eq!(engine(&dir).absent_drawn_files(&document), ["a.png"]);
    }

    #[test]
    fn only_a_missing_file_is_absent() {
        assert!(says_absent(ErrorKind::NotFound));
        assert!(says_absent(ErrorKind::NotADirectory));
        assert!(!says_absent(ErrorKind::PermissionDenied));
        assert!(!says_absent(ErrorKind::Other));
    }

    #[test]
    fn an_atlas_names_its_image_and_an_assembly_its_parts() {
        let dir = ScratchDir::new("save-files-documents");
        write(
            &dir,
            "art/hero.atlas.yaml",
            "format: 1\nkind: atlas\ngenerated_from: hero.atlas-source.yaml\n\
             pixels_per_unit: 16.0\nmaps:\n  color: hero.png\nregions:\n  idle:\n    rect:\n      \
             - 0\n      - 0\n      - 8\n      - 8\n    pivot:\n      - 4.0\n      - 4.0\n",
        );
        write(
            &dir,
            "rig/walker.assembly.yaml",
            "format: 1\nkind: assembly\nmesh: skin.mesh.yaml\nclips:\n  idle: idle.anim.yaml\n",
        );
        let document = world(json!({
            "Sprite": { "atlas": "art/hero.atlas.yaml" },
            "Mesh": { "shape": { "assembly": "rig/walker.assembly.yaml" } },
        }));
        assert_eq!(
            engine(&dir).absent_drawn_files(&document),
            ["art/hero.png", "rig/idle.anim.yaml", "rig/skin.mesh.yaml"]
        );
    }

    #[test]
    fn a_voxel_model_and_an_assembly_name_their_shared_palette() {
        let dir = ScratchDir::new("save-files-palettes");
        write(
            &dir,
            "models/crate.voxel.yaml",
            "format: 1\nkind: voxel\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  from: \
             ../shared/crate.palette.yaml\nslices:\n  -\n    - \"A\"\n",
        );
        write(
            &dir,
            "models/stone.voxel.yaml",
            "format: 1\nkind: voxel\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  A:\n    color: \
             \"#808080\"\nslices:\n  -\n    - \"A\"\n",
        );
        write(
            &dir,
            "rig/walker.assembly.yaml",
            "format: 1\nkind: assembly\nsize:\n  - 1\n  - 1\n  - 1\npalette:\n  from: \
             walker.palette.yaml\nparts:\n  - name: body\n    file: body.part.yaml\n    \
             place:\n      - 0\n      - 0\n      - 0\n",
        );
        let document = json!({ "scene_physics": {}, "entities": [
            { "components": { "Mesh": { "shape": { "voxel": "models/crate.voxel.yaml" } } } },
            { "components": { "Mesh": { "shape": { "voxel": "models/stone.voxel.yaml" } } } },
            { "components": { "Mesh": { "shape": { "assembly": "rig/walker.assembly.yaml" } } } },
        ] });
        assert_eq!(
            engine(&dir).absent_drawn_files(&document),
            [
                "rig/body.part.yaml",
                "rig/walker.palette.yaml",
                "shared/crate.palette.yaml"
            ]
        );
    }

    #[test]
    fn a_prefab_is_wanted_only_by_the_root_that_plays_it() {
        let engine = engine(&ScratchDir::new("save-files-prefab"));
        let collected = |root: u32, extra: Value| {
            let mut components = json!({
                "PrefabInstance": {
                    "source": "p.yaml",
                    "root": { "index": root, "generation": 0 },
                },
            });
            for (name, value) in extra.as_object().unwrap() {
                components[name] = value.clone();
            }
            let document = json!({ "entities": [
                { "index": 1, "generation": 0, "components": components },
            ] });
            collect(engine.registry(), &document, &BTreeSet::new()).drawn
        };
        for animation in ["Animation", "AnimationLayers"] {
            assert_eq!(collected(1, json!({ animation: {} })), names(&["p.yaml"]));
        }
        assert!(collected(1, json!({})).is_empty(), "nothing poses it");
        assert!(
            collected(0, json!({ "Animation": {} })).is_empty(),
            "a part"
        );
        let assembly = json!({
            "Animation": {},
            "Mesh": { "shape": { "assembly": "a.yaml" } },
        });
        assert_eq!(
            collected(1, assembly),
            names(&["a.yaml"]),
            "plays the assembly"
        );
    }

    #[test]
    fn a_path_nothing_reads_after_a_load_is_not_wanted() {
        let engine = engine(&ScratchDir::new("save-files-unread"));
        let track = |path: &str| json!({ "mode": { "track": { "path": path } } });
        let document = world(json!({
            "MeleeSwing": { "shape": { "mesh": { "path": "blade.yaml" } } },
            "CameraRig": {
                "rig": track("now.yaml"),
                "state": { "base": track("base.yaml"), "last_applied": track("was.yaml") },
            },
        }));
        let needed = collect(engine.registry(), &document, &BTreeSet::new());
        assert_eq!(needed.drawn, names(&["base.yaml", "now.yaml"]));
        assert!(needed.required.is_empty());
    }

    /// A sequence moving `hero` along `walk.yaml` at tick 2 and `run.yaml` at tick 20, its camera
    /// riding `dolly.yaml` at tick 1.
    const CUT: &str = "format: 1\nkind: sequence\nroles:\n  - hero\n  - cam\nlength_ticks: 40\n\
        tracks:\n  camera:\n    - at: 1\n      role: cam\n      rig:\n        mode:\n          \
        track:\n            path: dolly.yaml\n  transform:\n    - at: 2\n      role: hero\n      \
        path: walk.yaml\n      over: 4\n    - at: 20\n      role: hero\n      path: run.yaml\n      \
        over: 4\n  audio:\n    - at: 3\n      play: boom.wav\n";

    fn player(applied_through: Option<u32>) -> Value {
        let mut player = json!({ "sequence": "cut.yaml" });
        if let Some(tick) = applied_through {
            player["applied_through"] = tick.into();
        }
        json!({ "SequencePlayer": player })
    }

    #[test]
    fn a_path_in_flight_is_required_and_a_later_keys_path_is_drawn() {
        let dir = ScratchDir::new("save-files-sequence");
        write(&dir, "cut.yaml", CUT);
        let mut playing = player(Some(2));
        playing["SequencePlayer"]["spans"] = json!([
            { "role": "hero", "at": 0, "over": 9, "motion": { "path": { "path": "flying.yaml" } } },
        ]);
        let document = world(playing);
        let engine = engine(&dir);
        let needed = engine.needed_files(&document);
        assert_eq!(needed.required, names(&["cut.yaml", "flying.yaml"]));
        assert_eq!(needed.drawn, names(&["run.yaml"]));
        let reason = engine.missing_files(&document, None).expect("refused");
        assert!(reason.contains("flying.yaml"), "{reason}");
        assert!(!reason.contains("run.yaml"), "{reason}");
    }

    #[test]
    fn players_of_one_sequence_want_what_either_has_still_to_pass() {
        let dir = ScratchDir::new("save-files-two-players");
        write(&dir, "cut.yaml", CUT);
        let engine = engine(&dir);
        let drawn = |applied: &[Option<u32>]| {
            let entities: Vec<Value> = applied
                .iter()
                .map(|&tick| json!({ "components": player(tick) }))
                .collect();
            engine.needed_files(&json!({ "entities": entities })).drawn
        };
        assert_eq!(drawn(&[Some(20)]), names(&[]));
        assert_eq!(
            drawn(&[Some(20), Some(1)]),
            names(&["run.yaml", "walk.yaml"])
        );
        let all = names(&["dolly.yaml", "run.yaml", "walk.yaml"]);
        assert_eq!(drawn(&[Some(20), None]), all);
    }

    #[test]
    fn a_sequence_held_as_text_names_its_paths() {
        let dir = ScratchDir::new("save-files-held");
        let inline = Engine::builder()
            .project_root(dir.path())
            .sequences()
            .doc_text("cut.yaml", CUT)
            .build()
            .expect("boots");
        let all = names(&["dolly.yaml", "run.yaml", "walk.yaml"]);
        assert_eq!(inline.needed_files(&world(player(None))).drawn, all);

        let mut reloaded = world(player(None));
        reloaded["doc_reloads"] = json!([
            { "kind": "sequence", "key": "cut.yaml", "document": CUT, "applied": 1 },
        ]);
        let needed = engine(&dir).needed_files(&reloaded);
        assert!(needed.required.is_empty(), "held");
        assert_eq!(needed.drawn, all);
    }

    /// A sequence of one transform key along `path`.
    fn cut_along(path: &str) -> String {
        format!(
            "format: 1\nkind: sequence\nroles:\n  - hero\nlength_ticks: 40\ntracks:\n  \
             transform:\n    - at: 2\n      role: hero\n      path: {path}\n      over: 4\n"
        )
    }

    /// A world playing `cut.yaml`, reloaded to a text along `path` if one is given.
    fn playing(path: Option<&str>) -> Value {
        let mut world = world(player(None));
        if let Some(path) = path {
            world["doc_reloads"] = json!([{
                "kind": "sequence", "key": "cut.yaml", "document": cut_along(path), "applied": 1,
            }]);
        }
        world
    }

    #[test]
    fn a_reload_is_read_before_the_inline_text() {
        let dir = ScratchDir::new("save-files-reload-first");
        let engine = Engine::builder()
            .project_root(dir.path())
            .sequences()
            .doc_text("cut.yaml", &cut_along("inline.yaml"))
            .build()
            .expect("boots");
        let needed = engine.needed_files(&playing(Some("new.yaml")));
        assert_eq!(needed.drawn, names(&["new.yaml"]));
    }

    #[test]
    fn each_world_reads_its_own_reload_of_a_sequence() {
        let dir = ScratchDir::new("save-files-reload-per-world");
        write(&dir, "cut.yaml", &cut_along("file.yaml"));
        let engine = engine(&dir);
        for (run, slot, expected) in [
            (Some("new.yaml"), Some("old.yaml"), ["new.yaml", "old.yaml"]),
            (None, Some("old.yaml"), ["file.yaml", "old.yaml"]),
            (Some("new.yaml"), None, ["file.yaml", "new.yaml"]),
        ] {
            let mut document = playing(run);
            document["checkpoints"] = json!({ "slots": [{ "slot": playing(slot) }] });
            let needed = engine.needed_files(&document);
            assert_eq!(needed.drawn, names(&expected), "{run:?} {slot:?}");
        }
    }

    #[test]
    fn a_mesh_or_a_terrain_is_not_read_as_a_sequence() {
        let dir = ScratchDir::new("save-files-not-a-sequence");
        // A sequence where a mesh belongs: only reading it as one would find its paths.
        write(&dir, "floor.yaml", CUT);
        write(&dir, "ground.yaml", CUT);
        let mut document = world(json!({
            "Collider": { "shape": { "mesh": { "path": "floor.yaml" } } },
            "Terrain": { "source": "ground.yaml" },
        }));
        document["scene_physics"] = json!({});
        let needed = engine(&dir).needed_files(&document);
        assert_eq!(needed.required, names(&["floor.yaml", "ground.yaml"]));
        assert!(needed.drawn.is_empty(), "{:?}", needed.drawn);
    }

    #[test]
    fn a_save_that_does_not_say_asks_for_no_drawn_file() {
        let dir = ScratchDir::new("save-files-unknown");
        let document = world(json!({
            "Sprite": { "texture": "a.png" },
            "SequencePlayer": { "sequence": "cut.yaml" },
        }));
        let reason = engine(&dir).missing_files(&document, None).unwrap();
        assert!(reason.contains("cut.yaml"), "{reason}");
        assert!(!reason.contains("a.png"), "{reason}");
    }

    #[test]
    fn a_reason_names_five_files_and_counts_the_rest() {
        let dir = ScratchDir::new("save-files-reason");
        let entities: Vec<Value> = (0..7)
            .map(|i| json!({ "components": { "Sprite": { "texture": format!("{i}.png") } } }))
            .collect();
        let reason = engine(&dir)
            .missing_files(&json!({ "entities": entities }), Some(&[]))
            .unwrap();
        assert!(
            reason.contains("`4.png` is missing, and 2 more"),
            "{reason}"
        );
        assert!(!reason.contains("5.png"), "{reason}");
    }

    #[test]
    fn a_broken_mesh_is_read_only_where_physics_stands_on_it() {
        let dir = ScratchDir::new("save-files-broken-mesh");
        write(&dir, "floor.yaml", "no mesh");
        let mut document = world(json!({ "Collider": { "shape": { "mesh": {
            "path": "floor.yaml" } } } }));
        let fault = engine(&dir).broken_ground(&document).unwrap();
        assert!(
            fault.starts_with("the game's files do not read: `floor.yaml`: "),
            "{fault}"
        );
        document["scene_physics"] = Value::Null;
        assert_eq!(engine(&dir).broken_ground(&document), None);
    }

    #[test]
    fn a_broken_terrain_is_named() {
        let dir = ScratchDir::new("save-files-broken-terrain");
        write(&dir, "hills.yaml", "no terrain");
        let document = world(json!({ "Terrain": { "source": "hills.yaml" } }));
        let fault = engine(&dir).broken_ground(&document).unwrap();
        assert!(fault.contains("`hills.yaml`: "), "{fault}");
    }

    #[test]
    fn broken_content_names_five_files_and_counts_the_rest() {
        let dir = ScratchDir::new("save-files-broken-many");
        let entities: Vec<Value> = (0..7)
            .map(|i| {
                write(&dir, &format!("{i}.yaml"), "no mesh");
                json!({ "components": { "Collider": { "shape": { "mesh": {
                    "path": format!("{i}.yaml") } } } } })
            })
            .collect();
        let fault = engine(&dir)
            .broken_ground(&json!({ "scene_physics": {}, "entities": entities }))
            .unwrap();
        assert!(fault.contains("`4.yaml`: "), "{fault}");
        assert!(fault.ends_with("; and 2 more"), "{fault}");
        assert!(!fault.contains("`5.yaml`"), "{fault}");
    }
}
