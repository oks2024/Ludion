//! Where the editor keeps what is its own: config, logs and WebView data.
//!
//! Normally the system's folders. With [`VARIABLE`] set, all of it is under that one folder, so that
//! a test never reads or writes the user's own. This is the only module that asks for the system's
//! app folders.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};
use tauri::{Manager as _, WebviewWindowBuilder};

const VARIABLE: &str = "LUDION_EDITOR_DATA_DIR";

/// The folder that replaces the system's, when the variable asks for one.
pub struct DataDir(Option<PathBuf>);

impl DataDir {
    /// Reads the variable and creates its folder. An error must stop the app: going on would use
    /// the user's own folders.
    pub fn from_env() -> Result<Self, String> {
        resolve(std::env::var_os(VARIABLE).as_deref(), std::env::current_dir).map(Self)
    }

    /// Where config files go; `None` when the system has no such folder.
    pub fn config(&self, app: &tauri::App) -> Option<PathBuf> {
        match &self.0 {
            Some(dir) => Some(dir.clone()),
            None => app.path().app_config_dir().ok(),
        }
    }

    pub fn log_plugin(&self) -> tauri_plugin_log::Builder {
        use tauri_plugin_log::{Target, TargetKind};
        let builder = tauri_plugin_log::Builder::default().level(log::LevelFilter::Info);
        let Some(dir) = &self.0 else {
            return builder;
        };
        builder
            .clear_targets()
            .target(Target::new(TargetKind::Stdout))
            .target(Target::new(TargetKind::Folder {
                path: dir.join("logs"),
                file_name: None,
            }))
    }

    /// Points the window's WebView data into the folder.
    pub fn window<'a, R: tauri::Runtime, M: tauri::Manager<R>>(
        &self,
        window: WebviewWindowBuilder<'a, R, M>,
    ) -> WebviewWindowBuilder<'a, R, M> {
        let Some(dir) = &self.0 else {
            return window;
        };
        let webview = dir.join("webview");
        // macOS ignores the folder and keeps one data store per identifier instead.
        let store = store_identifier(&webview);
        window.data_directory(webview).data_store_identifier(store)
    }
}

/// `None` for an unset or empty value; otherwise the folder, created. `cwd` is asked only to make
/// a relative value absolute.
fn resolve(
    value: Option<&OsStr>,
    cwd: impl FnOnce() -> std::io::Result<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    let Some(value) = value.filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let mut dir = PathBuf::from(value);
    if dir.is_relative() {
        dir = cwd()
            .map_err(|e| format!("{VARIABLE}: the current folder cannot be read: {e}"))?
            .join(dir);
    }
    std::fs::create_dir_all(&dir).map_err(|e| {
        format!(
            "{VARIABLE}: the folder {} cannot be created: {e}. Name a folder that can be, or \
             unset the variable.",
            dir.display()
        )
    })?;
    Ok(Some(dir))
}

fn store_identifier(folder: &Path) -> [u8; 16] {
    let hash = Sha256::digest(folder.as_os_str().as_encoded_bytes());
    let mut id = [0; 16];
    id.copy_from_slice(&hash[..16]);
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ludion-data-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn unreadable() -> std::io::Result<PathBuf> {
        Err(std::io::Error::other("gone"))
    }

    #[test]
    fn an_unset_or_empty_variable_keeps_the_system_folders() {
        assert_eq!(resolve(None, unreadable), Ok(None));
        assert_eq!(resolve(Some(OsStr::new("")), unreadable), Ok(None));
    }

    #[test]
    fn a_relative_value_needs_the_current_folder() {
        let error = resolve(Some(OsStr::new("data")), unreadable).unwrap_err();
        assert!(error.contains(VARIABLE), "{error}");
    }

    #[test]
    fn an_absolute_value_is_the_folder_and_is_created() {
        let base = scratch("absolute");
        let wanted = base.join("data");
        let got = resolve(Some(wanted.as_os_str()), unreadable);
        assert_eq!(got, Ok(Some(wanted.clone())));
        assert!(wanted.is_dir());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_relative_value_is_under_the_current_folder() {
        let base = scratch("relative");
        let got = resolve(Some(OsStr::new("data")), || Ok(base.clone()));
        assert_eq!(got, Ok(Some(base.join("data"))));
        assert!(base.join("data").is_dir());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_path_that_is_a_file_is_refused() {
        let base = scratch("file");
        std::fs::write(base.join("data"), "").unwrap();
        let error = resolve(Some(OsStr::new("data")), || Ok(base.clone())).unwrap_err();
        assert!(error.contains(VARIABLE), "{error}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Class gate: a folder asked of the system elsewhere would not move with the variable.
    #[test]
    fn no_host_source_asks_for_the_app_folders_elsewhere() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        for entry in std::fs::read_dir(&src).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "rs") || path.ends_with("data_dir.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let asks = [
                ".app_config_dir(",
                ".app_data_dir(",
                ".app_local_data_dir(",
                ".app_cache_dir(",
                ".app_log_dir(",
            ];
            if asks.iter().any(|call| text.contains(call)) {
                offenders.push(path.file_name().unwrap().to_string_lossy().into_owned());
            }
        }
        assert!(
            offenders.is_empty(),
            "app folder asked in {offenders:?}: ask through `data_dir::DataDir`"
        );
    }
}
