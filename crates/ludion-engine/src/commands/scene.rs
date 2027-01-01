//! `scene.load` / `scene.save` / `scene.check` handlers.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::paths::relative_refusal;
use ludion_protocol::ResponseBody;
use ludion_protocol::command::{SceneCheckParams, SceneLoadParams, SceneSaveParams};
use ludion_protocol::event::{Event, SceneChangeKind, SceneChangedData};
use ludion_sim::RunState;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::commands::collapse;
use crate::engine::{Engine, FaultSource, WouldNotLoad, base_key};
use crate::save_set::{NumberFind, Unsaveable};

/// Joins a client-supplied `path` onto the content root, refusing anything that is not a plain path
/// below it, or that a link takes out of the project (`L3040`). Every scene command that reads
/// resolves through here, so every client gets the rule; a write resolves through
/// [`resolve_for_write`].
pub(crate) fn resolve_in_root(engine: &Engine, path: &str) -> Result<PathBuf, Diagnostic> {
    // A load or a check starts here: a folder since replaced by a link is looked at again.
    ludion_assets::forget_checked_folders();
    if let Some(file) = engine.host_scenes.as_ref().and_then(|host| host.file(path)) {
        return file.map_err(|error| link_refusal(path, &error));
    }
    let resolved = join_in_root(engine, path)?;
    ludion_assets::check_links(engine.project_root(), &resolved)
        .map_err(|error| link_refusal(path, &error))?;
    Ok(resolved)
}

/// [`resolve_in_root`] for a destination: a path that is itself a link, or that a link takes out of
/// the project, is not written.
fn resolve_for_write(engine: &Engine, path: &str) -> Result<PathBuf, Diagnostic> {
    ludion_assets::forget_checked_folders();
    if engine
        .host_scenes
        .as_ref()
        .is_some_and(|host| host.holds(path))
    {
        return Err(Diagnostic::new(
            code::WIRE_PATH_OUTSIDE_ROOT,
            format!("scene path `{path}` is not written: that scene belongs to the host, not to the project"),
        )
        .with_help("save under another name"));
    }
    let resolved = join_in_root(engine, path)?;
    ludion_assets::check_destination(engine.project_root(), &resolved)
        .map_err(|error| link_refusal(path, &error))?;
    Ok(resolved)
}

fn link_refusal(path: &str, error: &std::io::Error) -> Diagnostic {
    Diagnostic::new(
        code::WIRE_PATH_OUTSIDE_ROOT,
        format!("scene path `{path}` is not used: {error}"),
    )
    .with_help(ludion_assets::link_help(
        error,
        "check the file and its folders",
    ))
}

fn join_in_root(engine: &Engine, path: &str) -> Result<PathBuf, Diagnostic> {
    match relative_refusal(path) {
        None => Ok(engine.project_root().join(path)),
        Some(refusal) => Err(Diagnostic::new(
            code::WIRE_PATH_OUTSIDE_ROOT,
            format!("scene path `{path}` {}", refusal.describe()),
        )
        .with_help(
            "pass a path relative to the content root (the directory of the scene the engine was \
             started with), e.g. `levels/arena.yaml`",
        )),
    }
}

/// `scene.load` — read the file at `path` (relative to the content root — the directory of the scene
/// the engine was started with), then check → instantiate →
/// replace the world (the session's world-reset point; see
/// [`Engine::load_scene_document`](crate::engine::Engine)).
///
/// The engine's stored scene reference is the scene's **text**, inline
/// ([`SceneRef::Inline`]), not the path it was read from. Holding the canonical text (Pillar 2) is
/// what makes a recording self-contained: the replay header embeds the scene (flattened through its
/// `base:`, when it has one), so
/// `ludion replay` reproduces the identical world — and `WorldHash` sequence — from any directory or
/// machine, with no dependency on the recording host's paths. (A `SceneRef::Path` header is still
/// *accepted* on replay for hand-authored sessions; the engine simply never *writes* one.)
pub(crate) fn load(
    engine: &mut Engine,
    params: SceneLoadParams,
) -> Result<ResponseBody, Diagnostic> {
    let entity_count = load_path(engine, params.path)?;
    Ok(ResponseBody::SceneLoaded { entity_count })
}

/// The body of [`load`]: reads the scene at content-root `path`, loads it and tells the
/// `scene.changed` subscribers. Returns the entity count.
///
/// The host keeps its pause and its speed. The one pause that ends here is one no client asked for:
/// a panic's in a running game, or the one left by a replay whose return failed.
pub(crate) fn load_path(engine: &mut Engine, path: String) -> Result<u32, Diagnostic> {
    let resolved = resolve_in_root(engine, &path)?;
    let document = std::fs::read_to_string(&resolved).map_err(|error| {
        Diagnostic::new(
            code::SCENE_IO,
            format!("could not read scene `{}`: {error}", resolved.display()),
        )
        .with_help(
            "check the path (resolved relative to the content root — the directory of the scene \
             the engine was started with) and permissions",
        )
    })?;
    let base = document.clone();
    let (mut run_state, speed) = engine.host_pacing();
    if engine.unasked_pause() {
        run_state = RunState::Running;
    }
    let count = engine
        .load_scene_document(document, &path)
        .map_err(collapse)?;
    engine.set_host_pacing((run_state, speed));
    engine.set_full_copy(&resolved, false);
    engine.set_scene_base(resolved, base);
    engine.set_current_scene_path(Some(path.clone()));
    // The world was replaced — notify `scene.changed` subscribers (dropped if none are open).
    engine.push_event(Event::SceneChanged(SceneChangedData {
        kind: SceneChangeKind::Load,
        path: Some(path),
        request_id: engine.current_request(),
    }));
    Ok(count)
}

/// A load fault over the text emitted from `scene`, naming its entity.
fn in_words(
    engine: &Engine,
    finds: &[NumberFind],
    scene: &ludion_scene::Scene,
    first: &Diagnostic,
) -> String {
    let mut tokens = first.path.as_deref().unwrap_or("").split('/').skip(1);
    // A fault inherited through `base:` counts its entity in the base's file, not this one.
    let position = (tokens.next() == Some("entities") && !first.message.starts_with("in `"))
        .then(|| tokens.next()?.parse::<usize>().ok())
        .flatten();
    let mut what = first.message.clone();
    if let Some(position) = position {
        let name = scene.entities.get(position).and_then(|e| e.name.as_deref());
        // Only the fault an infinity or a NaN leaves in the text: another one has its own words.
        if tokens.next() == Some("components")
            && let Some(component) = tokens.next()
        {
            let find = finds
                .iter()
                .find(|find| find.component == component && find.name.as_deref() == name);
            if let Some(find) = find {
                if first.code == code::SCENE_COMPONENT_MISMATCH
                    && first.message.contains("found null")
                {
                    what = format!("`{component}` holds a number that is not finite");
                } else if name.is_some() {
                    // The load's words speak of what the number's absence leaves behind.
                    if !what.contains(component) {
                        what = format!("`{component}`: {what}");
                    }
                    let lost = if find.fields.is_empty() {
                        "it holds a number that is not finite".to_owned()
                    } else {
                        let fields = crate::save_set::field_names(&find.fields);
                        format!("its {fields} is not a finite number")
                    };
                    what = format!("{what}: {lost}");
                }
            }
            if let Some(lost) =
                crate::save_set::lost_reference(engine.world(), engine.registry(), component, name)
            {
                what = format!("{what}: {lost}");
            }
        }
        let who = name.map_or_else(|| position.to_string(), |name| format!("`{name}`"));
        what = format!("Entity {who}: {what}");
    }
    what
}

/// What a load would fail on, when that is not the saved text by itself.
fn culprit(unloadable: &WouldNotLoad) -> Option<String> {
    match unloadable.source {
        FaultSource::Text => None,
        FaultSource::Document => {
            let document = unloadable.document.as_ref().map_or_else(
                || "a document".to_owned(),
                |d| format!("the document `{d}`"),
            );
            Some(format!(
                "{document} of the project is broken, so no scene opens. The scene itself was not \
                 judged"
            ))
        }
        FaultSource::DocumentChecks => {
            Some("with this scene, the project's document checks fail".to_owned())
        }
    }
}

/// One fault of the load of the text emitted from `scene`, as a sentence.
fn fault_in_words(
    engine: &Engine,
    finds: &[NumberFind],
    scene: &ludion_scene::Scene,
    source: FaultSource,
    fault: &Diagnostic,
) -> String {
    match (source, fault.path.as_deref()) {
        (FaultSource::Text, _) => in_words(engine, finds, scene, fault),
        (FaultSource::DocumentChecks, Some(path)) => format!("{path}: {}", fault.message),
        _ => fault.message.clone(),
    }
}

/// The refusal of a save that would replace a scene with text that will not load. `unloadable` holds
/// the load's findings over the text emitted from `scene`; `held` are the refusals the save would
/// otherwise have made, each with its sentence, so that `force` is not given blind.
fn unloadable_refusal(
    engine: &Engine,
    finds: &[NumberFind],
    path: &str,
    scene: &ludion_scene::Scene,
    unloadable: &WouldNotLoad,
    held: Vec<(String, Diagnostic)>,
) -> Diagnostic {
    let faults = &unloadable.faults;
    let at = crate::commands::primary(faults);
    let why = culprit(unloadable).unwrap_or_else(|| "the new text will not load".to_owned());
    let mut message = format!("`{path}` was not saved: {why}");
    let mut help = String::new();
    if let Some(first) = faults.get(at) {
        let what = fault_in_words(engine, finds, scene, unloadable.source, first);
        message = format!("{message}. {what}");
        help = first
            .help
            .as_ref()
            .map_or_else(String::new, |h| format!("{h}; "));
    }
    help.push_str(match unloadable.source {
        FaultSource::Text => "repair it",
        FaultSource::Document => "repair that document",
        FaultSource::DocumentChecks => "repair what it names, in the scene or in the document,",
    });
    help.push_str(
        " and save again; to keep the work now, save under a new name, or pass `force: true` to \
         replace the file anyway (also skips the changed-on-disk check)",
    );
    if !held.is_empty() {
        help.push_str("; `force: true` also overwrites that");
    }
    for (sentence, _) in &held {
        message = format!("{message}. {sentence}");
    }
    let mut refusal = Diagnostic::new(code::SCENE_SAVE_UNLOADABLE, message)
        .with_path("/params/path")
        .with_help(help);
    refusal
        .related
        .extend(held.into_iter().map(|(_, held)| held));
    let rest = faults.iter().enumerate().filter(|&(i, _)| i != at);
    refusal.related.extend(
        faults
            .get(at)
            .into_iter()
            .chain(rest.map(|(_, fault)| fault))
            .take(8)
            .cloned(),
    );
    refusal
}

/// `scene.save` — write the current world to `path` through the canonical YAML writer. Every
/// refusal comes before any write, in this order: the path must stay below the content root
/// (`L3040`); the world must convert to a scene; a loaded scene bearing `generated_from:` is
/// write-only generator output (`L1267`). Then the destination is read: a `kind:` document there is
/// `L3059`, and a scene there bearing `generated_from:` is `L1267` — both even with `force`. Unless
/// `force`, a destination whose text differs from both the output and the text this session last
/// loaded or saved there is `L3058`, and so is one that changed between that read and the write. A
/// world whose base record is gone (after `engine.restore`, a checkpoint of another scene or a
/// restart) is never written over a file of the current scene's base chain (`L1852`, even with
/// `force`), and without `force` is `L3060` where writing it would
/// flatten a derived scene or replace a base, except over an unchanged full copy this process
/// wrote that no known chain names. A plain scene saved onto a derived one is `L3060` too. A
/// session loaded through `base:` saves the derived scene: its
/// `base:` and its own entities only, refusing a save onto a file of the base chain (`L1852`), an
/// edited or destroyed inherited entity (`L1856`) and an own entity referencing an inherited one
/// (`L1857`); the session's own text stays the flattened scene.
///
/// Unless `force`, a save onto a scene is refused (`L3061`) with nothing changed when the new text
/// will not load. That refusal is made ahead of `L3058`, `L3060` and the `L1015` of a base chain,
/// naming whichever of them also applies. A destination that does not parse as a scene keeps its
/// `L3058`, which then says the new text will not load and carries the `L3061`. Checker findings over
/// the written text ride the response and never block the write: refusing would strand live work.
/// A load also fails on a broken data document of the project and on a document pass that refuses the
/// scene; both refuse the save the same way, and say which of them it is. When a load would refuse text
/// that is written all the same (a new path, or `force`), the first finding says it will not load.
pub(crate) fn save(
    engine: &mut Engine,
    params: SceneSaveParams,
) -> Result<ResponseBody, Diagnostic> {
    let resolved = resolve_for_write(engine, &params.path)?;
    let (scene, chain, unsaveable) = prepare_save(engine, &params.path)?;
    let existing = read_destination(&resolved)?;
    let mut destination_based = false;
    let mut scene_stands = false;
    if let Some(Ok(text)) = existing.as_deref().map(std::str::from_utf8) {
        if let Some(kind) = ludion_scene::peek_kind(text) {
            let mut refusal = Diagnostic::new(
                code::SCENE_SAVE_WRONG_KIND,
                format!(
                    "`{}` is a `kind: {kind}` document, not a scene, and cannot be overwritten \
                     with the world",
                    params.path
                ),
            )
            .with_path("/params/path");
            refusal = refusal.with_help(if kind == "prefab" {
                "save the scene elsewhere; to change the prefab from the world use `prefab.apply`"
                    .to_string()
            } else {
                "save the scene to a different path".to_string()
            });
            return Err(refusal);
        }
        if let Ok(scene) = ludion_scene::parse(text) {
            if let Some(generator) = scene.generated_from {
                return Err(generated_refusal(&params.path, &generator));
            }
            destination_based = scene.base.is_some();
            scene_stands = true;
        }
    }
    // What the session knows of a file counts too: it may since have gone or lost its `base:`.
    destination_based |= engine
        .scene_base(&resolved)
        .is_some_and(|text| base_of(text).is_some());
    // Held, not returned: a text that will not load is refused first and names them.
    let lost = if !params.force && engine.base_provenance().is_none() {
        let destination = Destination {
            path: &params.path,
            resolved: &resolved,
            exists: existing.is_some(),
            based: destination_based,
        };
        refuse_lost_base(engine, &destination, chain).err()
    } else {
        None
    };
    let yaml = ludion_scene::emit(&scene, engine.registry());
    let mut conflict = None;
    if !params.force
        && let Some(bytes) = &existing
        && bytes.as_slice() != yaml.as_bytes()
    {
        match engine.scene_base(&resolved) {
            Some(base) if base.as_bytes() == bytes.as_slice() => {}
            base => {
                let why = if base.is_some() {
                    "changed on disk since this session loaded or saved it"
                } else {
                    "was never loaded by this session"
                };
                let refusal = save_conflict(&params.path, why);
                conflict = Some((format!("The file also {why}"), refusal));
            }
        }
    }
    let mut unloadable = engine.would_load(&yaml, &params.path).err();
    if !params.force
        && scene_stands
        && let Some(unloadable) = &unloadable
    {
        let held = lost
            .map(|refusal| (refusal.message.clone(), refusal))
            .into_iter()
            .chain(conflict);
        return Err(unloadable_refusal(
            engine,
            &unsaveable.finds,
            &params.path,
            &scene,
            unloadable,
            held.collect(),
        ));
    }
    if let Some(refusal) = lost {
        return Err(refusal);
    }
    if let Some((_, mut refusal)) = conflict {
        // A destination that does not parse is no scene to protect, so this is the answer; the
        // caller who goes on to force it still has to hear what would be written.
        if let Some(unloadable) = &unloadable
            && let Some(first) = unloadable
                .faults
                .get(crate::commands::primary(&unloadable.faults))
        {
            let what = fault_in_words(engine, &unsaveable.finds, &scene, unloadable.source, first);
            let why = culprit(unloadable).map_or_else(
                || "The new text will not load either".to_owned(),
                |why| format!("A load would fail too: {why}"),
            );
            refusal.message = format!("{}. {why}. {what}", refusal.message);
            refusal.related.push(unloadable_refusal(
                engine,
                &unsaveable.finds,
                &params.path,
                &scene,
                unloadable,
                Vec::new(),
            ));
        }
        return Err(refusal);
    }
    let (_, mut diagnostics) = check_document(engine, &yaml, &params.path);
    if !params.force {
        let now = read_destination(&resolved)?;
        if changed_under_save(existing.as_deref(), now.as_deref(), yaml.as_bytes()) {
            return Err(save_conflict(
                &params.path,
                "changed on disk while it was being saved",
            ));
        }
    }
    // Looked at again: files have been read since the destination was judged.
    ludion_assets::check_destination(engine.project_root(), &resolved)
        .map_err(|error| link_refusal(&params.path, &error))?;
    ludion_core::atomic::write_atomic(&resolved, &yaml)
        .map_err(|error| write_failure(&resolved, &error))?;
    // A broken document that was this very file is replaced: the text is judged again.
    if unloadable
        .as_ref()
        .and_then(|u| u.document.as_ref())
        .is_some_and(|d| base_key(&engine.project_root().join(d)) == base_key(&resolved))
    {
        unloadable = engine.would_load(&yaml, &params.path).err();
    }
    if let Some(unloadable) = &unloadable
        && let Some(first) = unloadable.faults.iter().find(|d| d.severity.is_error())
    {
        let mut first = first.clone();
        diagnostics.retain(|d| (d.code, &d.path) != (first.code, &first.path));
        let what = fault_in_words(engine, &unsaveable.finds, &scene, unloadable.source, &first);
        first.message = match culprit(unloadable) {
            Some(why) => format!("`{}` will not load: {why}. {what}", params.path),
            None => format!(
                "`{}` will not load until this is repaired: {what}",
                params.path
            ),
        };
        diagnostics.insert(0, first);
    }
    diagnostics.extend(crate::save_set::lost_numbers(&scene, &unsaveable.finds));
    diagnostics.extend(crate::save_set::unsaveable_instances(
        engine.world(),
        &unsaveable.broken,
    ));
    diagnostics.extend(crate::save_set::lost_skins(
        engine.world(),
        &unsaveable.broken,
    ));
    if engine.base_provenance().is_some() {
        engine.set_full_copy(&resolved, false);
    } else if params.force {
        engine.set_full_copy(&resolved, true);
    }
    engine.set_scene_saved(resolved, yaml);
    engine.clear_base_edits();
    engine.refresh_scene_session();
    engine.asset_cache_prune_requested();
    // The scene on disk changed — notify `scene.changed` subscribers (dropped if none are open).
    engine.push_event(Event::SceneChanged(SceneChangedData {
        kind: SceneChangeKind::Save,
        path: Some(params.path.clone()),
        request_id: engine.current_request(),
    }));
    Ok(ResponseBody::SceneSaved {
        path: params.path,
        diagnostics,
    })
}

/// The destination's bytes; `None` where there is no file.
fn read_destination(resolved: &std::path::Path) -> Result<Option<Vec<u8>>, Diagnostic> {
    match std::fs::read(resolved) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(write_failure(resolved, &error)),
    }
}

/// Whether writing `text` over what the destination holds `now` would lose a change made since the
/// save `first` read it. A file that has gone is written as a new one.
fn changed_under_save(first: Option<&[u8]>, now: Option<&[u8]>, text: &[u8]) -> bool {
    now.is_some_and(|bytes| now != first && bytes != text)
}

/// The `L3058` of a destination holding text this session has not seen.
fn save_conflict(path: &str, why: &str) -> Diagnostic {
    Diagnostic::new(
        code::SCENE_SAVE_CONFLICT,
        format!("`{path}` {why}; saving would overwrite text this session has not seen"),
    )
    .with_path("/params/path")
    .with_help("`scene.load` the file to see it, or pass `force: true` to overwrite it")
}

/// The scene a save to `path` writes, with every refusal that precedes the destination read.
pub(crate) fn save_scene(engine: &Engine, path: &str) -> Result<ludion_scene::Scene, Diagnostic> {
    Ok(prepare_save(engine, path)?.0)
}

/// [`save_scene`], with the current scene's chain where it had to be walked.
fn prepare_save(
    engine: &Engine,
    path: &str,
) -> Result<(ludion_scene::Scene, Option<BaseChain>, Unsaveable), Diagnostic> {
    let (scene, unsaveable) = engine.world_to_scene_unsaveable()?;
    if let Some(generator) = &scene.generated_from {
        return Err(generated_refusal(path, generator));
    }
    let resolved = engine.project_root().join(path);
    if engine.base_provenance().is_some() {
        let derived = derive_for_save(engine, scene, path, &unsaveable.broken)?;
        return Ok((derived, None, unsaveable));
    }
    let chain = refuse_replacing_lost_base(engine, path, &resolved)?;
    Ok((scene, chain, unsaveable))
}

/// The scene a save writes: `scene` itself, or for a based session the derived file.
fn derive_for_save(
    engine: &Engine,
    scene: ludion_scene::Scene,
    path: &str,
    broken: &crate::save_set::Broken,
) -> Result<ludion_scene::Scene, Diagnostic> {
    let Some(held) = engine.base_provenance() else {
        return Ok(scene);
    };
    let key = ludion_scene::normalize_prefab_path(path);
    let file = base_key(&engine.project_root().join(path));
    let is_layer = |layer: &String| base_key(&engine.project_root().join(layer)) == file;
    if held.layers.contains(&key) || held.layers.iter().any(is_layer) {
        return Err(Diagnostic::new(
            code::SCENE_BASE_CYCLE,
            format!("`{path}` is a base of this scene; saving there would make it its own base"),
        )
        .with_path("/params/path")
        .with_help(format!(
            "save the scene under another name, or edit the base file directly; if `{path}` is \
             the scene meant, `scene.load` it by its path (unsaved edits are lost)"
        )));
    }
    let changed = held.changed(engine.world(), engine.registry(), broken);
    if !changed.is_empty() {
        return Err(collapse(changed));
    }
    let same_directory =
        |a: &str, b: &str| a.rsplit_once('/').map(|d| d.0) == b.rsplit_once('/').map(|d| d.0);
    let base = if same_directory(&key, &held.key) {
        held.base.clone()
    } else {
        ludion_core::paths::relative_to(&key, &held.layers[0]).ok_or_else(|| {
            Diagnostic::new(
                code::SCENE_BASE_UNRESOLVED,
                format!(
                    "cannot write a `base:` path from `{path}` to `{}`",
                    held.layers[0]
                ),
            )
            .with_path("/params/path")
            .with_help("save the scene in a directory whose path is plain, without `..` segments")
        })?
    };
    ludion_scene::derive_scene(
        &scene,
        &held.inherited_mask(&scene),
        &held.own_header,
        &held.base_header,
        &base,
        engine.registry(),
    )
    .map_err(collapse)
}

/// The files named by walking `base:`, for a world whose base record is gone.
#[derive(Default)]
struct BaseChain {
    /// Each named file's [`base_key`].
    files: Vec<PathBuf>,
    /// The first file of the chain that is there but could not be read.
    unread: Option<(String, std::io::Error)>,
}

impl BaseChain {
    /// The chain under the current scene, content-root path `key`.
    fn of_current(engine: &Engine, key: &str) -> Self {
        let mut chain = Self::default();
        chain.walk(engine, vec![key.to_owned()]);
        chain
    }

    /// Adds the chain under every scene the session knows.
    fn add_known(&mut self, engine: &Engine) {
        let root = engine.project_root();
        let keys = engine
            .scene_texts()
            .filter_map(|(file, _)| crate::docs::doc_key(root, file))
            .collect();
        self.walk(engine, keys);
    }

    /// Adds the files under the scenes at content-root paths `pending`. Both the text the session
    /// knows and the one on disk are followed: either may name a base the other does not.
    fn walk(&mut self, engine: &Engine, mut pending: Vec<String>) {
        while let Some(key) = pending.pop() {
            let resolved = engine.project_root().join(&key);
            let known = engine.scene_base(&resolved);
            let read = ludion_assets::read_to_string(engine.project_root(), &resolved);
            let disk = match read {
                Ok(text) => Some(text),
                Err(error) => {
                    self.note_unread(&key, error);
                    None
                }
            };
            let changed = disk.as_deref().filter(|text| Some(*text) != known);
            for base in known.into_iter().chain(changed).filter_map(base_of) {
                let next = ludion_core::paths::sibling(&key, &base);
                let file = base_key(&engine.project_root().join(&next));
                if !self.files.contains(&file) {
                    self.files.push(file);
                    pending.push(next);
                }
            }
        }
    }

    /// A missing file or one that is not text ends a walk; any other failure may pass.
    fn note_unread(&mut self, key: &str, error: std::io::Error) {
        if !matches!(error.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) {
            self.unread.get_or_insert_with(|| (key.to_owned(), error));
        }
    }

    /// Whether the chain names `resolved`, there or gone.
    fn names(&self, resolved: &Path) -> bool {
        self.files.contains(&base_key(resolved))
    }
}

/// The `base:` of a scene text. A text without the word is not parsed.
fn base_of(text: &str) -> Option<String> {
    if !text.contains("base") {
        return None;
    }
    ludion_scene::parse(text).ok()?.base
}

/// The text of the scene at content-root path `key`: as last loaded or saved, else the file.
fn scene_text_at(engine: &Engine, key: &str) -> std::io::Result<String> {
    let resolved = engine.project_root().join(key);
    match engine.scene_base(&resolved) {
        Some(text) => Ok(text.to_owned()),
        None => ludion_assets::read_to_string(engine.project_root(), &resolved),
    }
}

/// Without a record the world is flat, so it never replaces a base of the current scene. Returns
/// that scene's chain.
fn refuse_replacing_lost_base(
    engine: &Engine,
    path: &str,
    resolved: &Path,
) -> Result<Option<BaseChain>, Diagnostic> {
    let Some(current) = engine.current_scene_path() else {
        return Ok(None);
    };
    let chain = BaseChain::of_current(engine, current);
    if !chain.names(resolved) {
        return Ok(Some(chain));
    }
    Err(Diagnostic::new(
        code::SCENE_BASE_CYCLE,
        format!(
            "`{path}` is a base of `{current}`; saving there would replace it with the whole world"
        ),
    )
    .with_path("/params/path")
    .with_help(
        "save under another name with `force: true` to keep the edits (a full copy without \
         `base:`); `scene.load` the derived scene again drops every unsaved edit, including those \
         made before a restart; `force` does not overwrite a base",
    ))
}

struct Destination<'a> {
    path: &'a str,
    resolved: &'a Path,
    exists: bool,
    /// Whether its text, on disk or as the session knows it, has a `base:`.
    based: bool,
}

/// Whether the world is the plain scene at `resolved`, which may then be written though another
/// scene is built on it.
fn is_plain_scene(engine: &Engine, resolved: &Path) -> bool {
    engine
        .plain_scene()
        .is_some_and(|key| base_key(&engine.project_root().join(key)) == base_key(resolved))
}

/// The refusals of an unforced save whose world has no base record: `L3060` where writing would
/// flatten a derived scene or replace a base, `L1015` while a file that could tell is unreadable.
/// `chain` is the current scene's, when there is a current scene.
fn refuse_lost_base(
    engine: &Engine,
    destination: &Destination,
    chain: Option<BaseChain>,
) -> Result<(), Diagnostic> {
    let Destination {
        path,
        resolved,
        exists,
        based,
    } = *destination;
    let current = engine.current_scene_path();
    let current_based = current.is_some_and(|current| {
        scene_text_at(engine, current).is_ok_and(|text| base_of(&text).is_some())
    });
    let mut chain = chain.unwrap_or_else(|| {
        let mut chain = BaseChain::default();
        chain.add_known(engine);
        chain
    });
    // A copy this process wrote may be written again while nothing is built on it.
    let own_copy = current_based && engine.holds_full_copy(resolved) && {
        chain.add_known(engine);
        !chain.names(resolved)
    };
    let lost = "and this session holds no record of which entities are inherited";
    let (why, help) = match current {
        Some(current) if based && !current_based => (
            format!(
                "`{path}` is a derived scene; saving `{current}` there would replace it and drop \
                 its `base:`"
            ),
            "save under another name, or pass `force: true` to replace it (also skips the \
             changed-on-disk check); to edit that scene, `scene.load` it by its path (unsaved \
             edits are lost)",
        ),
        _ if based => (
            format!(
                "`{path}` is a derived scene {lost}; saving would write every entity into it and \
                 drop its `base:`"
            ),
            "to keep the edits, save under another name with `force: true` (a full copy without \
             `base:`); `scene.load` the derived scene again drops every unsaved edit, including \
             those made before a restart; `force: true` here writes the flattened scene over it \
             (also skips the changed-on-disk check)",
        ),
        Some(current) if current_based && !own_copy => (
            format!(
                "`{current}` has a `base:` {lost}; saving would write every inherited entity to \
                 `{path}`, with no `base:`"
            ),
            "to keep the edits, save under another name with `force: true` (a full copy without \
             `base:`); `scene.load` the derived scene again drops every unsaved edit, including \
             those made before a restart; `force: true` here writes the flattened scene (also \
             skips the changed-on-disk check)",
        ),
        None if chain.names(resolved) && !is_plain_scene(engine, resolved) => (
            format!(
                "`{path}` is the base of a scene this session loaded, which holds no record of what \
                 the world came from; saving would replace that base with the whole world"
            ),
            "to keep the edits, save under another name with `force: true` (a full copy without \
             `base:`); `scene.load` the derived scene by its path drops every unsaved edit, \
             including those made before a restart; `force: true` here overwrites the base (also \
             skips the changed-on-disk check)",
        ),
        _ => {
            return match chain.unread {
                Some((file, error)) if exists => Err(Diagnostic::new(
                    code::SCENE_IO,
                    format!(
                        "could not read `{file}`: {error}; without it `{path}` may be a base of \
                         this world's scene"
                    ),
                )
                .with_path("/params/path")
                .with_help("make the file readable and save again, or pass `force: true`")),
                _ => Ok(()),
            };
        }
    };
    Err(Diagnostic::new(code::SCENE_SAVE_BASE_LOST, why)
        .with_path("/params/path")
        .with_help(help))
}

fn generated_refusal(path: &str, generator: &str) -> Diagnostic {
    Diagnostic::new(
        code::SCENE_SAVE_GENERATED,
        format!("scene `{path}` is generated from `{generator}` and cannot be saved"),
    )
    .with_path("/generated_from")
    .with_help(format!(
        "edit the map source and run `ludion generate-map {generator}`; a generated scene is \
         write-only"
    ))
}

fn write_failure(resolved: &std::path::Path, error: &std::io::Error) -> Diagnostic {
    Diagnostic::new(
        code::OUTPUT_IO,
        format!("could not write scene `{}`: {error}", resolved.display()),
    )
    .with_help(
        "check the directory exists below the content root (the directory of the scene the \
         engine was started with) and is writable",
    )
}

/// `scene.check` — validate the scene file at `path` without loading it; returns its diagnostics in
/// the response body (this command never errors — an invalid scene is a successful check with
/// `valid: false`). It runs everything `ludion check-scene` does: parse, prefab expansion, the font
/// table's faults and every engine pass over the expanded scene. Warnings ride along with
/// `valid: true`.
pub(crate) fn check(
    engine: &mut Engine,
    params: SceneCheckParams,
) -> Result<ResponseBody, Diagnostic> {
    let resolved = match resolve_in_root(engine, &params.path) {
        Ok(resolved) => resolved,
        Err(diagnostic) => {
            return Ok(ResponseBody::SceneChecked {
                valid: false,
                diagnostics: vec![diagnostic],
            });
        }
    };
    let document = match std::fs::read_to_string(&resolved) {
        Ok(document) => document,
        Err(error) => {
            return Ok(ResponseBody::SceneChecked {
                valid: false,
                diagnostics: vec![
                    Diagnostic::new(
                        code::SCENE_IO,
                        format!("could not read scene `{}`: {error}", resolved.display()),
                    )
                    .with_help(
                        "check the path (resolved relative to the content root — the directory \
                         of the scene the engine was started with)",
                    ),
                ],
            });
        }
    };
    let (valid, diagnostics) = check_document(engine, &document, &params.path);
    Ok(ResponseBody::SceneChecked { valid, diagnostics })
}

/// What `scene.check` reports over `document`, the scene file at content-root path `key`: whether
/// it is free of errors, and every diagnostic, each located in the file that wrote it.
fn check_document(engine: &Engine, document: &str, key: &str) -> (bool, Vec<Diagnostic>) {
    let registry = engine.registry();
    let root = engine.project_root();
    let checked = ludion_scene::check(document, registry).and_then(|scene| {
        let based = crate::scene_check::flatten_scene(root, registry, &scene, key)?;
        match crate::scene_check::expand_scene(root, registry, &based.scene) {
            Ok(expanded) => Ok((based, expanded)),
            Err(errors) => Err(errors.into_iter().map(|d| based.locate(d)).collect()),
        }
    });
    match checked {
        Ok((based, expanded)) => {
            let mut diagnostics: Vec<Diagnostic> = crate::scene_check::font_table_faults(root)
                .into_iter()
                .map(|(_, fault)| fault)
                .collect();
            diagnostics.extend(
                crate::scene_check::scene_placement_faults(&expanded)
                    .into_iter()
                    .map(|d| based.locate(d)),
            );
            diagnostics.extend(
                crate::scene_check::scene_engine_diagnostics(root, &expanded.scene)
                    .into_iter()
                    .map(|d| based.locate(expanded.locate(d))),
            );
            if let Some(config) = engine.world().resource::<crate::PerceptionConfig>() {
                diagnostics.extend(
                    crate::perception_check::scene_perception_name_diagnostics(
                        &expanded.scene,
                        config,
                    )
                    .into_iter()
                    .map(|d| based.locate(expanded.locate(d))),
                );
            }
            diagnostics.extend(
                crate::scene_check::scene_prefab_clip_diagnostics(root, registry, &expanded)
                    .into_iter()
                    .map(|d| based.locate(d)),
            );
            diagnostics.extend(
                ludion_scene::value_warnings(&expanded.scene, registry)
                    .into_iter()
                    .map(|d| based.locate(expanded.locate(d))),
            );
            (
                !diagnostics.iter().any(|d| d.severity.is_error()),
                diagnostics,
            )
        }
        Err(diagnostics) => (false, diagnostics),
    }
}

#[cfg(test)]
mod tests {
    use super::changed_under_save;

    #[test]
    fn a_save_loses_no_change_made_since_its_first_read() {
        let (old, theirs, ours) = (&b"old"[..], &b"theirs"[..], &b"ours"[..]);
        for (first, now, changed) in [
            (Some(old), Some(old), false),
            (Some(old), Some(theirs), true),
            (Some(old), Some(ours), false),
            (Some(old), None, false),
            (None, None, false),
            (None, Some(theirs), true),
            (None, Some(ours), false),
        ] {
            assert_eq!(
                changed_under_save(first, now, ours),
                changed,
                "{first:?} {now:?}"
            );
        }
    }
}
