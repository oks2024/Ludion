//! The player's persisted input rebinds: the lenient `save/input-bindings.yaml` and its canonical
//! text (`Plan/input-actions.md`, `ludion docs input`).
//!
//! The file is the shared per-machine save shape: a `format: 1` / `kind: input-bindings` envelope
//! over an [`InputBindingsDoc`]. A file that cannot be honored (bad envelope, bad YAML, a value of the
//! wrong shape, a newer `format`) is backed up and replaced by the default bindings with one `L4277`;
//! a single bad action never resets the file — [`Actions::apply_overrides`] drops it with `L4273` /
//! `L4274` and applies the rest. The same text rides a recording's header (`save_docs`), which is
//! what a replay installs instead of reading the machine's file.

use std::path::Path;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::World;
use ludion_sim::actions::{Actions, InputBindingsDoc};
use serde_json::Value;

use crate::player_profile::{
    BackupMode, Checksum, LockWait, PlayerFile, Seen, backup_at_load, check_checksum,
    checksum_diagnostic, read_player_file,
};

/// The document `format:` this build reads and writes; a newer file is backed up and defaulted, so
/// an older build never silently downgrades it.
const INPUT_BINDINGS_FORMAT: u64 = 1;

/// The `kind:` of the file, and its key in a replay header's `save_docs`.
pub(crate) const INPUT_BINDINGS_KIND: &str = "input-bindings";

/// Where the file lives, relative to the save root.
pub(crate) const INPUT_BINDINGS_PATH: &str = "save/input-bindings.yaml";

/// Reads `path` leniently. A missing file is no overrides and no warning; a file that cannot be
/// honored is renamed aside (`input-bindings.yaml.bak.<hash>`) and the defaults start with one
/// `L4277`.
///
/// The [`BackupMode`] is `Some` when `settle_backup` must succeed before anything replaces what is
/// at `path`: nothing there has been read (no file, or a bad one that was moved aside or could not
/// be), or the file does not match its checksum, so it is copied first.
pub(crate) fn load(
    path: &Path,
    seen: &mut Seen,
    wait: &mut LockWait,
) -> (InputBindingsDoc, Vec<Diagnostic>, Option<BackupMode>) {
    seen.read(None);
    let mut unread = None;
    let refused = match read_player_file(path, wait) {
        PlayerFile::Missing => {
            let pending = Some(BackupMode::Move);
            return (InputBindingsDoc::default(), Vec::new(), pending);
        }
        PlayerFile::Text(text) => match parse(&text) {
            Ok(doc) => {
                seen.read(Some(text.as_bytes()));
                if check_checksum(&text) == Checksum::Mismatch {
                    let diagnostic = checksum_diagnostic("input-bindings.yaml");
                    return (doc, vec![diagnostic], Some(BackupMode::Copy));
                }
                return (doc, Vec::new(), None);
            }
            Err(reason) => reason,
        },
        PlayerFile::NotText(error) => unreadable(&error),
        PlayerFile::Unread(error) => {
            let reason = unreadable(&error);
            unread = Some(error);
            reason
        }
    };
    let diagnostic = reset(path, &refused, unread);
    (
        InputBindingsDoc::default(),
        vec![diagnostic],
        Some(BackupMode::Move),
    )
}

/// Parses embedded text (a replay header's `save_docs` entry) the way [`load`] parses the file, but
/// never touches disk: unparseable text is the defaults with one `L4277`.
pub(crate) fn parse_text(text: &str) -> (InputBindingsDoc, Vec<Diagnostic>) {
    match parse(text) {
        Ok(doc) => (doc, Vec::new()),
        Err(reason) => (
            InputBindingsDoc::default(),
            vec![reset_diagnostic(
                &reason,
                "the recorded bindings were not installed",
                FRESH_FILE_HELP,
            )],
        ),
    }
}

/// The canonical `kind: input-bindings` text.
pub(crate) fn emit(doc: &InputBindingsDoc) -> String {
    let schema = serde_json::to_value(schemars::schema_for!(InputBindingsDoc))
        .expect("the input bindings schema is JSON");
    let value = serde_json::to_value(doc).expect("input bindings serialize");
    ludion_scene::emit_doc(INPUT_BINDINGS_KIND, &value, &schema)
}

/// The text to write when a system asked [`Actions::save`] since the last drain, clearing the
/// request; `None` when there is no request or no [`Actions`].
pub(crate) fn drain_save(world: &mut World) -> Option<String> {
    let actions = world.resource_mut::<Actions>()?;
    actions
        .take_save_request()
        .then(|| emit(actions.overrides()))
}

fn parse(text: &str) -> Result<InputBindingsDoc, String> {
    let envelope = ludion_scene::open_input_bindings(text).map_err(|errors| {
        errors
            .iter()
            .map(|diagnostic| diagnostic.message.clone())
            .collect::<Vec<_>>()
            .join("; ")
    })?;
    if envelope.format > INPUT_BINDINGS_FORMAT {
        return Err(format!(
            "its `format` is {}, newer than the {INPUT_BINDINGS_FORMAT} this engine reads",
            envelope.format
        ));
    }
    let Value::Object(fields) = envelope.fields else {
        return Err("it is not a mapping".to_string());
    };
    serde_json::from_value(Value::Object(fields))
        .map_err(|error| format!("a value has the wrong shape: {error}"))
}

fn unreadable(error: &std::io::Error) -> String {
    format!("it could not be read: {error}")
}

/// Backs the file up and builds the one `L4277`.
fn reset(path: &Path, reason: &str, unread: Option<std::io::Error>) -> Diagnostic {
    let mut pending = Some(BackupMode::Move);
    let (kept, help) = match backup_at_load(path, &mut pending, unread) {
        Ok(Some(name)) => (
            format!("the old file was kept as `{name}`"),
            "nothing is required: the next `Actions::save()` writes a fresh file; to recover old \
             bindings, reconcile the backup by hand"
                .to_string(),
        ),
        Ok(None) => (
            "there was no file left to keep".to_string(),
            FRESH_FILE_HELP.to_string(),
        ),
        Err(error) if error.deferred => (
            "the old file was left in place".to_string(),
            "nothing is required: the next `Actions::save()` moves it aside before writing"
                .to_string(),
        ),
        Err(error) => (
            format!("the old file could not be backed up ({error}) and stays in place"),
            format!(
                "the file was left in place; move `{}` away, then the next `Actions::save()` retries \
                 the backup and writes nothing until that succeeds; check the save location is \
                 writable",
                error.blocked.display()
            ),
        ),
    };
    reset_diagnostic(reason, &kept, &help)
}

const FRESH_FILE_HELP: &str = "nothing is required: the next `Actions::save()` writes a fresh file";

fn reset_diagnostic(reason: &str, kept: &str, help: &str) -> Diagnostic {
    Diagnostic::new(
        code::INPUT_BINDINGS_RESET,
        format!(
            "`input-bindings.yaml` was not loaded: {reason}; the default bindings apply and {kept}"
        ),
    )
    .with_path("input-bindings.yaml")
    .with_help(help)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ludion-input-bindings-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("input-bindings.yaml")
    }

    fn doc(json: serde_json::Value) -> InputBindingsDoc {
        serde_json::from_value(json).unwrap()
    }

    fn sample() -> InputBindingsDoc {
        doc(serde_json::json!({ "actions": {
            "scan": [{ "key": "F" }, { "pad": "right_shoulder" }],
        } }))
    }

    #[test]
    fn a_missing_file_is_no_overrides_without_a_warning() {
        let (loaded, diagnostics, _) = load(
            &scratch("missing"),
            &mut Seen::default(),
            &mut LockWait::default(),
        );
        assert_eq!(loaded, InputBindingsDoc::default());
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn emit_and_load_round_trip() {
        let text = emit(&sample());
        assert!(
            text.starts_with("format: 1\nkind: input-bindings\n"),
            "{text}"
        );
        let path = scratch("round-trip");
        std::fs::write(&path, &text).unwrap();
        let (back, diagnostics, _) = load(&path, &mut Seen::default(), &mut LockWait::default());
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert_eq!(back, sample());
        assert_eq!(emit(&back), text, "emit is idempotent");
        assert_eq!(parse_text(&text).0, sample());
    }

    #[test]
    fn an_unloadable_file_is_backed_up_and_defaulted_once() {
        for (name, text) in [
            ("garbage", "format: 1\nkind: input-bindings\n  actions: [\n"),
            ("no-kind", "format: 1\nactions: {}\n"),
            ("wrong-kind", "format: 1\nkind: settings\n"),
            ("newer", "format: 9\nkind: input-bindings\n"),
            (
                "shape",
                "format: 1\nkind: input-bindings\nactions:\n  scan: 3\n",
            ),
            (
                "unknown-key",
                "format: 1\nkind: input-bindings\nextra: 1\nactions: {}\n",
            ),
        ] {
            let path = scratch(name);
            std::fs::write(&path, text).unwrap();
            let (loaded, diagnostics, _) =
                load(&path, &mut Seen::default(), &mut LockWait::default());
            assert_eq!(loaded, InputBindingsDoc::default(), "{name}");
            let codes: Vec<_> = diagnostics.iter().map(|d| d.code.as_str()).collect();
            assert_eq!(codes, ["L4277"], "{name}");
            assert!(!path.exists(), "{name}: the bad file moved aside");
            let backups = std::fs::read_dir(path.parent().unwrap())
                .unwrap()
                .flatten()
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("input-bindings.yaml.bak.")
                })
                .count();
            assert_eq!(backups, 1, "{name}");
        }
    }

    #[test]
    fn unparseable_embedded_text_defaults_without_touching_disk() {
        let (loaded, diagnostics) = parse_text("not a document");
        assert_eq!(loaded, InputBindingsDoc::default());
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code.as_str(), "L4277");
    }
}
