mod children;
mod confine;
mod data_dir;
mod engine_build;
mod files;
// `gen` is a reserved keyword in Rust 2024, so the module spells out what it drives.
mod generation;
mod menu;
mod project;
mod pty;
mod stage;
mod trust;
mod wire;

use std::time::Duration;

use tauri::{Manager as _, WebviewWindowBuilder};

/// How long app exit waits for the terminals' pseudoconsoles to close. Bounded: a hang on the way
/// out would be worse than the leak it prevents.
const PTY_EXIT_GRACE: Duration = Duration::from_secs(5);

/// How long app exit waits for the one-shot pipeline children's process trees to be killed.
const CHILD_EXIT_GRACE: Duration = Duration::from_secs(5);

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let data = match data_dir::DataDir::from_env() {
        Ok(data) => data,
        Err(error) => {
            eprintln!("The editor cannot start. {error}");
            std::process::exit(1);
        }
    };
    let mut builder = tauri::Builder::default();
    // Only macOS: elsewhere a menu would add a menu bar to the window.
    if cfg!(target_os = "macos") {
        builder = builder.menu(menu::build).on_menu_event(menu::on_event);
    }
    builder
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            if cfg!(debug_assertions) {
                app.handle().plugin(data.log_plugin().build())?;
            }
            app.manage(pty::registry(app.handle().clone()));
            app.manage(generation::GenTickets::default());
            let stages = stage::stages(app.handle().clone(), pty::repo_root()?);
            app.manage(trust::Trust::new(
                data.config(app),
                stages.repo_root.clone(),
                stages.children.clone(),
            ));
            app.manage(stages);
            // Last: the window can call a command only once its state is managed.
            let window = &app.config().app.windows[0];
            data.window(WebviewWindowBuilder::from_config(app.handle(), window)?)
                .build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            pty::pty_spawn,
            pty::pty_write,
            pty::pty_resize,
            pty::pty_kill,
            pty::opencode_version,
            pty::write_editor_context,
            pty::read_editor_file,
            pty::stat_editor_file,
            pty::write_editor_file,
            pty::editor_paths,
            project::project_info,
            trust::project_trust,
            trust::trust_project,
            trust::adopt_recent_projects,
            project::add_stage_scenes,
            files::list_editor_dir,
            stage::stage_start,
            stage::stage_status,
            stage::stage_restart,
            stage::stage_stop,
            stage::run_check_scene,
            engine_build::engine_tools,
            generation::gen_invoke,
            generation::gen_cancel,
            generation::read_editor_image,
            generation::editor_file_size,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        // The stage sessions, the terminals and the one-shot pipeline children (`gen`,
        // `check-scene`, `sync`) are owned OS processes; app exit must take them down. `Exit` fires
        // after the last window closes, and all three run inline (the stages stop concurrently and
        // return once every child is reaped; the terminals and the children are bounded by their
        // own grace) because the process is on its way out — a detached thread would be raced by
        // it. The pty half matters as much as the stages': Windows neither kills a child
        // with its parent nor closes a pseudoconsole for a process that forgot to, so exiting
        // without this strands every open terminal's `claude` plus a core-spinning `conhost.exe`.
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                let stages = app.state::<stage::AppStages>();
                stages.stop_all();
                stages.children.kill_all(CHILD_EXIT_GRACE);
                app.state::<pty::AppPtyRegistry>().shutdown(PTY_EXIT_GRACE);
            }
        });
}

#[cfg(test)]
mod tests {
    /// A close listener in the webview holds the window open until it calls `destroy`.
    #[test]
    fn the_main_window_may_be_closed_and_destroyed_from_the_front_end() {
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        let granted = |name: &str| {
            capability["permissions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p == name)
        };
        // `core:default` carries the event listen and unlisten permissions.
        for name in [
            "core:default",
            "core:window:allow-close",
            "core:window:allow-destroy",
        ] {
            assert!(granted(name), "missing permission {name}");
        }
    }
}
