//! The reloads the engine refused: files saved while the game is hosted that are not what is loaded.
//!
//! Every `asset.reload` through [`Engine::execute`] records its outcome here: a refusal stands under
//! the file's content-relative path until a reload of that path is accepted, or the world is rebuilt.
//! The state is host-side, outside the `WorldHash`, snapshots and recordings, so only presentation
//! may read it. A watched refusal is also logged, once per diagnostic and file content, and an
//! accepted watched reload retries the refused data docs.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::{Phase, World};
use ludion_protocol::command::AssetReloadParams;
use ludion_protocol::{Command, ResponseBody};

use crate::engine::Engine;
use crate::live::CommandResult;

/// One file whose last `asset.reload` was refused.
#[derive(Clone, Debug)]
pub struct ReloadRefusal {
    path: String,
    diagnostic: Diagnostic,
    /// Content hash of the refused bytes, `None` when the file could not be read.
    file: Option<u64>,
    /// Whether this diagnostic over these bytes has reached the log.
    logged: bool,
    /// Whether the file is a game data doc, which an accepted watched reload retries.
    doc: bool,
}

impl ReloadRefusal {
    /// The refused file, relative to the content root.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Why it was refused.
    pub fn diagnostic(&self) -> &Diagnostic {
        &self.diagnostic
    }
}

/// The standing refusals, sorted by path.
#[derive(Default)]
pub(crate) struct ReloadRefusals(Vec<ReloadRefusal>);

impl ReloadRefusals {
    fn position(&self, path: &str) -> Result<usize, usize> {
        self.0.binary_search_by(|r| r.path.as_str().cmp(path))
    }

    fn set(&mut self, mut refusal: ReloadRefusal) {
        match self.position(&refusal.path) {
            Ok(i) => {
                let held = &self.0[i];
                refusal.logged = held.logged
                    && held.file == refusal.file
                    && held.diagnostic == refusal.diagnostic;
                self.0[i] = refusal;
            }
            Err(i) => self.0.insert(i, refusal),
        }
    }

    fn clear(&mut self, path: &str) {
        if let Ok(i) = self.position(path) {
            self.0.remove(i);
        }
    }

    fn get_mut(&mut self, path: &str) -> Option<&mut ReloadRefusal> {
        let i = self.position(path).ok()?;
        self.0.get_mut(i)
    }

    fn doc_paths(&self) -> Vec<String> {
        let docs = self.0.iter().filter(|r| r.doc);
        docs.map(|r| r.path.clone()).collect()
    }
}

/// The files saved while the game is hosted that the engine refused to load, sorted by path. Empty
/// when everything on disk that was reloaded is in force.
///
/// For presentation systems and hosts: what is refused is a fact about this host's disk, not about
/// the simulation.
///
/// # Panics
/// With `L0028` when a sim system calls it.
///
/// # Example
/// ```
/// use ludion_engine::{Engine, reload_refusals};
/// use ludion_protocol::Command;
/// use ludion_protocol::command::SimStepParams;
///
/// let mut engine = Engine::builder()
///     .presentation_system("save-errors", |world, _| {
///         for refusal in reload_refusals(world) {
///             println!("{}: {}", refusal.path(), refusal.diagnostic().message);
///         }
///     })
///     .build()
///     .unwrap();
/// let step = SimStepParams { ticks: 1, hash: false };
/// engine.execute(Command::SimStep(step)).unwrap();
/// assert!(reload_refusals(engine.world()).is_empty());
/// ```
pub fn reload_refusals(world: &World) -> &[ReloadRefusal] {
    if world.phase() == Phase::Sim {
        panic!(
            "{}",
            Diagnostic::new(
                code::PRESENTATION_BOUNDARY,
                "a sim system read the refused reloads through `reload_refusals`; what this host \
                 failed to load is not sim state",
            )
            .with_help("read them from a `presentation_system` or from the host")
        );
    }
    world
        .resource::<ReloadRefusals>()
        .map_or(&[], |refusals| &refusals.0)
}

impl Engine {
    /// Installs an empty set of refusals: a rebuild reads the files itself.
    pub(crate) fn install_reload_refusals(&mut self) {
        self.world_mut().insert_resource(ReloadRefusals::default());
    }

    /// The content-relative key of an `asset.reload` path, `None` outside the content root.
    fn reload_key(&self, path: &str) -> Option<String> {
        crate::docs::reload_doc_key(self.project_root(), path)
    }

    /// Records the outcome of an `asset.reload` of `path`.
    pub(crate) fn note_reload(&mut self, path: &str, refused: Option<&Diagnostic>) {
        // Every watched file passes here, so an accepted one costs no path work while nothing stands.
        if refused.is_none() && reload_refusals(self.world()).is_empty() {
            return;
        }
        let Some(key) = self.reload_key(path) else {
            return;
        };
        let refusal = refused.map(|diagnostic| {
            let root = self.project_root();
            let bytes = ludion_assets::read(root, &root.join(&key)).ok();
            let source = bytes.as_deref().and_then(|b| std::str::from_utf8(b).ok());
            ReloadRefusal {
                path: key.clone(),
                diagnostic: diagnostic.clone(),
                file: bytes.as_deref().map(ludion_assets::content_hash),
                logged: false,
                doc: self.is_data_doc(&key, source),
            }
        });
        if let Some(refusals) = self.world_mut().resource_mut::<ReloadRefusals>() {
            match refusal {
                Some(refusal) => refusals.set(refusal),
                None => refusals.clear(&key),
            }
        }
    }

    /// Logs what a watched `asset.reload` of `path` was refused for, and after an accepted one retries
    /// the refused data docs through `run`: a doc may have been waiting on the file that just loaded.
    pub(crate) fn report_watched_reload(
        &mut self,
        path: &str,
        result: &CommandResult,
        run: impl Fn(&mut Engine, Command) -> CommandResult,
    ) {
        match result {
            Err(diagnostic) => self.log_refusal(path, diagnostic),
            Ok(dispatched) => {
                if matches!(&dispatched.body, ResponseBody::AssetsReloaded { paths, .. } if !paths.is_empty())
                {
                    self.retry_refused_docs(run);
                }
            }
        }
    }

    /// Retries the refused data docs while a pass loads at least one of them.
    fn retry_refused_docs(&mut self, run: impl Fn(&mut Engine, Command) -> CommandResult) {
        loop {
            let standing = self.refused_docs();
            for path in &standing {
                let params = AssetReloadParams {
                    path: Some(path.clone()),
                };
                if let Err(diagnostic) = run(self, Command::AssetReload(params)) {
                    self.log_refusal(path, &diagnostic);
                }
            }
            if self.refused_docs().len() >= standing.len() {
                break;
            }
        }
    }

    fn refused_docs(&self) -> Vec<String> {
        self.world()
            .resource::<ReloadRefusals>()
            .map_or_else(Vec::new, ReloadRefusals::doc_paths)
    }

    /// Sends a watched refusal to the log, once per diagnostic and file content. A handler panic left
    /// no entry and is always sent.
    fn log_refusal(&mut self, path: &str, diagnostic: &Diagnostic) {
        let key = self.reload_key(path);
        if diagnostic.code != code::COMMAND_PANICKED
            && let Some(key) = &key
            && let Some(refusals) = self.world_mut().resource_mut::<ReloadRefusals>()
            && let Some(refusal) = refusals.get_mut(key)
        {
            if refusal.logged {
                return;
            }
            refusal.logged = true;
        }
        let diagnostic = diagnostic.clone().append_help(format!(
            "`{}` was saved but not loaded",
            key.as_deref().unwrap_or(path)
        ));
        if let Some(diagnostics) = self.world_mut().resource_mut::<crate::Diagnostics>() {
            diagnostics.push_unlatched(diagnostic);
        }
        // At once: a paused game logs too.
        self.emit_pending_diagnostics();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::StampedCommand;

    #[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
    struct Weapon {
        damage: f32,
    }

    fn logs(engine: &mut Engine) -> Vec<String> {
        let events = engine.take_events();
        events
            .into_iter()
            .filter_map(|event| match event {
                ludion_protocol::event::Event::Log(log) => Some(format!("{log:?}")),
                _ => None,
            })
            .collect()
    }

    fn watched(engine: &mut Engine, path: &str) {
        let params = AssetReloadParams {
            path: Some(path.into()),
        };
        let stamped = StampedCommand::watched(Command::AssetReload(params)).0;
        let result = engine.execute(stamped.command);
        engine.report_watched_reload(path, &result, Engine::execute);
    }

    #[test]
    fn a_refusal_is_logged_once_per_file_content() {
        let dir = std::env::temp_dir().join(format!("ludion-refusal-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |text: &str| std::fs::write(dir.join("bow.yaml"), text).unwrap();
        write("format: 1\nkind: weapon\ndamage: 1.0\n");
        let mut engine = Engine::builder()
            .doc_kind::<Weapon>("weapon")
            .project_root(&dir)
            .build()
            .unwrap();
        logs(&mut engine);

        write("format: 1\nkind: weapon\ndamage: heavy\n");
        watched(&mut engine, "bow.yaml");
        watched(&mut engine, "bow.yaml");
        let first = logs(&mut engine);
        assert_eq!(first.len(), 1, "{first:?}");
        assert!(first[0].contains("bow.yaml"), "{first:?}");

        write("format: 1\nkind: weapon\ndamage: heavier\n");
        watched(&mut engine, "bow.yaml");
        assert_eq!(logs(&mut engine).len(), 1);
        assert_eq!(reload_refusals(engine.world()).len(), 1);

        write("format: 1\nkind: weapon\ndamage: 2.0\n");
        watched(&mut engine, "bow.yaml");
        assert!(reload_refusals(engine.world()).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refusal_named_by_an_absolute_path_is_keyed_relative_to_the_root() {
        let dir =
            std::env::temp_dir().join(format!("ludion-refusal-absolute-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |text: &str| std::fs::write(dir.join("bow.yaml"), text).unwrap();
        write("format: 1\nkind: weapon\ndamage: 1.0\n");
        let mut engine = Engine::builder()
            .doc_kind::<Weapon>("weapon")
            .project_root(&dir)
            .build()
            .unwrap();
        let absolute = std::fs::canonicalize(dir.join("bow.yaml")).unwrap();
        let absolute = absolute.to_str().unwrap();

        write("format: 1\nkind: weapon\ndamage: heavy\n");
        watched(&mut engine, absolute);
        let refused = reload_refusals(engine.world());
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].path(), "bow.yaml");

        write("format: 1\nkind: weapon\ndamage: 2.0\n");
        watched(&mut engine, absolute);
        assert!(reload_refusals(engine.world()).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_font_save_refused_while_recording_is_logged_and_stands() {
        let dir = std::env::temp_dir().join(format!("ludion-refusal-font-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        let gallery =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery/fonts");
        for file in ["inter.font.yaml", "inter.png"] {
            std::fs::copy(gallery.join(file), dir.join("fonts").join(file)).unwrap();
        }
        std::fs::write(
            dir.join("fonts.yaml"),
            "format: 1\nkind: fonts\nfonts:\n  body: fonts/inter.font.yaml\n",
        )
        .unwrap();
        let mut engine = Engine::builder().project_root(&dir).build().unwrap();
        engine
            .load_inline_scene("format: 1\nentities: []\n")
            .unwrap();
        engine.set_recording(std::io::sink()).unwrap();
        logs(&mut engine);

        watched(&mut engine, "fonts.yaml");
        let lines = logs(&mut engine);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("L1255"), "{lines:?}");
        assert_eq!(reload_refusals(engine.world())[0].path(), "fonts.yaml");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
