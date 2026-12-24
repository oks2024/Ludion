//! The compiler flags of the Windows player's build: the project's own, plus the static C runtime.
//!
//! Cargo takes flags from the first of these that has any, and ignores the rest:
//! `CARGO_ENCODED_RUSTFLAGS`, `RUSTFLAGS`, the `target` flags (every match joined), then
//! `build.rustflags`. So ours goes into whichever of them the project's flags come from. The `target`
//! flags are those of the triple cargo builds for: `CARGO_BUILD_TARGET`, `build.target`, else the
//! host.

use std::path::{Path, PathBuf};

use ludion_core::diagnostics::Diagnostic;

use super::super::export_failed;

const STATIC_CRT: [&str; 2] = ["-C", "target-feature=+crt-static"];
const ENCODED: &str = "CARGO_ENCODED_RUSTFLAGS";
const BUILD_VAR: &str = "CARGO_BUILD_RUSTFLAGS";
/// Cargo refuses an include cycle itself; this only ends our walk of one.
const MAX_INCLUDE_DEPTH: usize = 16;

/// One cargo config file.
pub(super) struct Config {
    path: PathBuf,
    table: toml::Table,
}

/// One environment variable the player's build sets.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Flags {
    pub var: String,
    pub value: String,
}

/// The variables to set so that `cargo build`, run in `project`, links the C runtime statically and
/// keeps every flag it would have used. The configs are read only when no variable outranks them.
/// One variable, unless several targets are configured.
pub(super) fn player_flags(
    env: &dyn Fn(&str) -> Option<String>,
    project: &Path,
    cargo_home: Option<&Path>,
    host: &str,
) -> Result<Vec<Flags>, Diagnostic> {
    if let Some(value) = env(ENCODED) {
        let mut flags: Vec<&str> = Vec::new();
        if !value.is_empty() {
            flags.push(&value);
        }
        flags.extend(STATIC_CRT);
        return Ok(vec![Flags {
            var: ENCODED.into(),
            value: flags.join("\x1f"),
        }]);
    }
    if let Some(value) = env("RUSTFLAGS") {
        return Ok(vec![appended("RUSTFLAGS".into(), &value)]);
    }
    let configs = read_configs(project, cargo_home)?;
    let targets = targets(env, &configs, host)?;
    let mut plans = targets
        .iter()
        .map(|triple| plan(env, &configs, triple))
        .collect::<Result<Vec<_>, _>>()?;
    // The encoded variable outranks every target's own, so it has to serve all of them.
    let encoded = plans.iter().position(|flags| flags.var == ENCODED);
    if let Some(index) = encoded {
        if plans.iter().any(|flags| flags.var != ENCODED) {
            let triple = &targets[index];
            return Err(export_failed(
                format!(
                    "of the targets `{}`, `{triple}` takes `build.rustflags` and another has its \
                     own, and one variable cannot give each its flags",
                    targets.join("`, `")
                ),
                &format!("put the `build` flags under `[target.{triple}]` as `rustflags`"),
            ));
        }
        plans.dedup();
    }
    Ok(plans)
}

/// The targets cargo builds for. A configured list is joined across files and the variable is added
/// to it; a configured string is replaced by a higher one, and by the variable.
fn targets(
    env: &dyn Fn(&str) -> Option<String>,
    configs: &[Config],
    host: &str,
) -> Result<Vec<String>, Diagnostic> {
    let mut named: Vec<String> = Vec::new();
    let mut is_list = None;
    for config in configs {
        let build = config.table.get("build");
        let Some(value) = build.and_then(|build| build.get("target")) else {
            continue;
        };
        let (list, names) = match value {
            toml::Value::String(name) => (false, Some(vec![name.clone()])),
            toml::Value::Array(items) => (
                true,
                items
                    .iter()
                    .map(|item| item.as_str().map(String::from))
                    .collect(),
            ),
            _ => (false, None),
        };
        let Some(names) = names.filter(|_| is_list.is_none_or(|before| before == list)) else {
            return Err(unreadable(
                &config.path,
                "`build.target` must be a string or a list of strings, the same in every file",
            ));
        };
        is_list = Some(list);
        if !list {
            named.clear();
        }
        named.extend(names);
    }
    if let Some(name) = env("CARGO_BUILD_TARGET") {
        if is_list != Some(true) {
            named.clear();
        }
        named.push(name);
    }
    let mut targets: Vec<String> = Vec::new();
    // An empty name is cargo's to refuse.
    for name in named.iter().filter(|name| !name.is_empty()) {
        let name = if name == "host-tuple" { host } else { name };
        if !targets.iter().any(|target| target == name) {
            targets.push(name.to_string());
        }
    }
    if targets.is_empty() {
        targets.push(host.to_string());
    }
    Ok(targets)
}

fn appended(var: String, value: &str) -> Flags {
    let ours = STATIC_CRT.join(" ");
    let value = if value.is_empty() {
        ours
    } else {
        format!("{value} {ours}")
    };
    Flags { var, value }
}

/// [`player_flags`] for one target, once neither overriding variable is set.
fn plan(
    env: &dyn Fn(&str) -> Option<String>,
    configs: &[Config],
    triple: &str,
) -> Result<Flags, Diagnostic> {
    let triple_var = format!(
        "CARGO_TARGET_{}_RUSTFLAGS",
        triple.to_ascii_uppercase().replace(['-', '.'], "_")
    );
    // Cargo joins the variable with the triple's config flags, so appending to it hides nothing but
    // the `build` flags.
    let ours = appended(triple_var.clone(), &env(&triple_var).unwrap_or_default());
    if !joined(env, &triple_var, configs, &["target", triple])?
        .flags
        .is_empty()
    {
        return Ok(ours);
    }
    let build = joined(env, BUILD_VAR, configs, &["build"])?;
    let Some(source) = build.source else {
        return Ok(ours);
    };
    // Whether a `cfg(...)` table matches is cargo's to decide: if it does, the `build` flags are
    // unused; if not, they are in force.
    let has_cfg = configs.iter().any(|config| {
        config
            .table
            .get("target")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flatten()
            .filter(|(key, _)| key.starts_with("cfg("))
            .any(|(_, table)| table.get("rustflags").is_some_and(has_flags))
    });
    if has_cfg {
        return Err(export_failed(
            format!(
                "`build.rustflags` from `{source}` sit beside `target.'cfg(...)'` rustflags in the \
                 project's cargo config, and the export cannot tell which cargo would use"
            ),
            &format!("put the `build` flags under `[target.{triple}]` as `rustflags`"),
        ));
    }
    let mut flags = build.flags;
    flags.extend(STATIC_CRT.map(String::from));
    Ok(Flags {
        var: ENCODED.into(),
        value: flags.join("\x1f"),
    })
}

fn has_flags(value: &toml::Value) -> bool {
    match value {
        toml::Value::String(text) => !text.trim().is_empty(),
        toml::Value::Array(list) => !list.is_empty(),
        _ => true,
    }
}

/// One `rustflags` key as cargo merges it, and what last added to it.
#[derive(Default)]
struct Joined {
    flags: Vec<String>,
    source: Option<String>,
}

/// Lists join across files, a string replaces the one below it, and the variable comes last.
fn joined(
    env: &dyn Fn(&str) -> Option<String>,
    var: &str,
    configs: &[Config],
    table: &[&str],
) -> Result<Joined, Diagnostic> {
    let mut joined = Joined::default();
    let mut is_list = None;
    for config in configs {
        let mut value = config.table.get(table[0]);
        for key in table[1..].iter().chain(&["rustflags"]) {
            value = value.and_then(|value| value.get(key));
        }
        let Some(value) = value else { continue };
        let words =
            |text: &str| -> Vec<String> { text.split_whitespace().map(String::from).collect() };
        let (list, flags) = match value {
            toml::Value::String(text) => (false, Some(words(text))),
            toml::Value::Array(items) => (
                true,
                items
                    .iter()
                    .map(|item| item.as_str().map(String::from))
                    .collect(),
            ),
            _ => (false, None),
        };
        let Some(flags) = flags.filter(|_| is_list.is_none_or(|before| before == list)) else {
            return Err(unreadable(
                &config.path,
                format!(
                    "`{}.rustflags` must be a string or a list of strings, the same in every file",
                    table.join(".")
                ),
            ));
        };
        is_list = Some(list);
        if !list {
            joined = Joined::default();
        }
        if !flags.is_empty() {
            joined.source = Some(config.path.display().to_string());
            joined.flags.extend(flags);
        }
    }
    let from_env: Vec<String> = env(var)
        .unwrap_or_default()
        .split_whitespace()
        .map(String::from)
        .collect();
    if !from_env.is_empty() {
        joined.source.get_or_insert_with(|| var.to_string());
        joined.flags.extend(from_env);
    }
    Ok(joined)
}

fn unreadable(path: &Path, why: impl std::fmt::Display) -> Diagnostic {
    export_failed(
        format!("could not use the cargo config `{}`: {why}", path.display()),
        "fix the file, or set the build's flags in `RUSTFLAGS`, which the export keeps without \
         reading any config",
    )
}

/// The config files cargo reads for a build run in `project`, lowest precedence first.
fn read_configs(project: &Path, cargo_home: Option<&Path>) -> Result<Vec<Config>, Diagnostic> {
    let mut files = Vec::new();
    for dir in project.ancestors() {
        files.extend(config_in(&dir.join(".cargo"))?);
    }
    if let Some(file) = cargo_home.map(config_in).transpose()?.flatten() {
        let same = |path: &PathBuf| path.canonicalize().ok();
        if !files.iter().any(|found| same(found) == same(&file)) {
            files.push(file);
        }
    }
    let mut configs = Vec::new();
    for file in files.iter().rev() {
        read_config(file, 0, &mut configs)?;
    }
    Ok(configs)
}

/// The config in one folder: the file without the extension when both exist, as cargo picks.
fn config_in(dir: &Path) -> Result<Option<PathBuf>, Diagnostic> {
    for name in ["config", "config.toml"] {
        let path = dir.join(name);
        if path.try_exists().map_err(|err| unreadable(&path, err))? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// Pushes what `path` includes, then `path` itself, which outranks them.
fn read_config(path: &Path, depth: usize, configs: &mut Vec<Config>) -> Result<(), Diagnostic> {
    if depth > MAX_INCLUDE_DEPTH {
        return Err(unreadable(path, "its `include`s go round in a circle"));
    }
    let text = std::fs::read_to_string(path).map_err(|err| unreadable(path, err))?;
    let table: toml::Table = toml::from_str(&text).map_err(|err| unreadable(path, err))?;
    let includes = table.get("include").and_then(toml::Value::as_array);
    for include in includes.into_iter().flatten() {
        let (name, optional) = match include {
            toml::Value::String(name) => (Some(name.as_str()), false),
            other => (
                other.get("path").and_then(toml::Value::as_str),
                other.get("optional").and_then(toml::Value::as_bool) == Some(true),
            ),
        };
        let name = name.ok_or_else(|| unreadable(path, "an `include` entry names no file"))?;
        let included = path.parent().unwrap_or(Path::new("")).join(name);
        if optional && matches!(included.try_exists(), Ok(false)) {
            continue;
        }
        read_config(&included, depth + 1, configs)?;
    }
    configs.push(Config {
        path: path.to_path_buf(),
        table,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use ludion_core::codes::code::EXPORT_FAILED;

    use super::*;

    const TRIPLE: &str = "x86_64-pc-windows-msvc";
    const TRIPLE_VAR: &str = "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS";
    const STATIC: &str = "-C target-feature=+crt-static";

    /// A project two folders down and a cargo home, in a fresh temporary folder.
    struct Tree {
        root: PathBuf,
        project: PathBuf,
        home: PathBuf,
    }

    impl Tree {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("ludion-export-flags-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let project = root.join("outer/game");
            let home = root.join("home");
            std::fs::create_dir_all(&project).unwrap();
            std::fs::create_dir_all(&home).unwrap();
            Self {
                root,
                project,
                home,
            }
        }

        fn write(&self, rel: &str, text: &str) {
            let path = self.root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        /// The one variable set for a single target.
        fn flags(&self, env: &[(&str, &str)]) -> Result<Flags, Diagnostic> {
            self.all_flags(env).map(|mut flags| {
                assert_eq!(flags.len(), 1, "{flags:?}");
                flags.remove(0)
            })
        }

        fn all_flags(&self, env: &[(&str, &str)]) -> Result<Vec<Flags>, Diagnostic> {
            let env = |name: &str| {
                env.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_string())
            };
            player_flags(&env, &self.project, Some(&self.home), TRIPLE)
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn set(var: &str, value: impl Into<String>) -> Flags {
        Flags {
            var: var.into(),
            value: value.into(),
        }
    }

    fn encoded(flags: &[&str]) -> Flags {
        set("CARGO_ENCODED_RUSTFLAGS", flags.join("\x1f"))
    }

    const OURS: [&str; 2] = ["-C", "target-feature=+crt-static"];

    #[test]
    fn nothing_configured_sets_the_triples_variable() {
        let tree = Tree::new("none");
        assert_eq!(tree.flags(&[]).unwrap(), set(TRIPLE_VAR, STATIC));
    }

    #[test]
    fn an_overriding_variable_is_appended_to_even_when_empty() {
        let tree = Tree::new("env");
        // Neither variable needs the configs, so a broken one is left to cargo.
        tree.write("outer/game/.cargo/config.toml", "not toml [");
        for (given, value) in [
            ("-C opt-level=2", format!("-C opt-level=2 {STATIC}")),
            ("", STATIC.to_string()),
        ] {
            assert_eq!(
                tree.flags(&[("RUSTFLAGS", given)]).unwrap(),
                set("RUSTFLAGS", value)
            );
        }
        assert_eq!(
            tree.flags(&[
                ("CARGO_ENCODED_RUSTFLAGS", "--cfg\x1fa b"),
                ("RUSTFLAGS", "-g")
            ])
            .unwrap(),
            encoded(&["--cfg", "a b", OURS[0], OURS[1]])
        );
        assert_eq!(
            tree.flags(&[("CARGO_ENCODED_RUSTFLAGS", "")]).unwrap(),
            encoded(&OURS)
        );
    }

    #[test]
    fn build_flags_are_carried_as_a_list_or_a_string() {
        for (tag, value) in [
            (
                "list",
                r#"["-C", "link-arg=/LIBPATH:C:\\Program Files\\x"]"#,
            ),
            ("string", r#"'-C link-arg=x'"#),
        ] {
            let tree = Tree::new(tag);
            tree.write(
                "outer/game/.cargo/config.toml",
                &format!("[build]\nrustflags = {value}\n"),
            );
            let project = if tag == "list" {
                r"link-arg=/LIBPATH:C:\Program Files\x"
            } else {
                "link-arg=x"
            };
            assert_eq!(
                tree.flags(&[]).unwrap(),
                encoded(&["-C", project, OURS[0], OURS[1]])
            );
        }
    }

    #[test]
    fn levels_join_shallowest_first_with_the_variable_last() {
        let tree = Tree::new("levels");
        tree.write("home/config.toml", "build.rustflags = ['--cfg', 'home']\n");
        tree.write(
            "outer/.cargo/config",
            "build.rustflags = ['--cfg', 'outer']\n",
        );
        // Cargo reads the file without the extension when both exist.
        tree.write(
            "outer/.cargo/config.toml",
            "build.rustflags = ['--cfg', 'ignored']\n",
        );
        tree.write(
            "outer/game/.cargo/config.toml",
            "include = ['extra.toml', { path = 'absent.toml', optional = true }]\n\
             build.rustflags = ['--cfg', 'game']\n",
        );
        tree.write(
            "outer/game/.cargo/extra.toml",
            "build.rustflags = ['--cfg', 'included']\n",
        );
        let flags = tree
            .flags(&[("CARGO_BUILD_RUSTFLAGS", "--cfg env")])
            .unwrap();
        let cfg = |name| ["--cfg", name];
        let expected: Vec<&str> = ["home", "outer", "included", "game", "env"]
            .into_iter()
            .flat_map(cfg)
            .chain(OURS)
            .collect();
        assert_eq!(flags, encoded(&expected));
    }

    #[test]
    fn the_deepest_string_wins() {
        let tree = Tree::new("strings");
        tree.write("home/config.toml", "build.rustflags = '--cfg home'\n");
        tree.write(
            "outer/game/.cargo/config.toml",
            "build.rustflags = '--cfg game'\n",
        );
        assert_eq!(
            tree.flags(&[]).unwrap(),
            encoded(&["--cfg", "game", OURS[0], OURS[1]])
        );
    }

    #[test]
    fn a_cargo_home_above_the_project_is_read_once() {
        let tree = Tree::new("homeabove");
        tree.write("outer/.cargo/config.toml", "build.rustflags = ['-g']\n");
        let env = |_: &str| None;
        let home = tree.root.join("outer/.cargo");
        assert_eq!(
            player_flags(&env, &tree.project, Some(&home), TRIPLE).unwrap(),
            vec![encoded(&["-g", OURS[0], OURS[1]])]
        );
    }

    #[test]
    fn build_variable_alone_is_carried() {
        let tree = Tree::new("buildenv");
        assert_eq!(
            tree.flags(&[("CARGO_BUILD_RUSTFLAGS", "--cfg env")])
                .unwrap(),
            encoded(&["--cfg", "env", OURS[0], OURS[1]])
        );
    }

    #[test]
    fn triple_flags_already_hide_the_build_flags() {
        for (tag, value) in [("triple-list", "['-g']"), ("triple-string", "'-g'")] {
            let tree = Tree::new(tag);
            tree.write(
                "outer/game/.cargo/config.toml",
                &format!(
                    "build.rustflags = ['--cfg', 'hidden']\n\
                     [target.{TRIPLE}]\nrustflags = {value}\n\
                     [target.'cfg(windows)']\nrustflags = ['--cfg', 'joined']\n"
                ),
            );
            assert_eq!(tree.flags(&[]).unwrap(), set(TRIPLE_VAR, STATIC));
            assert_eq!(
                tree.flags(&[(TRIPLE_VAR, "--cfg env")]).unwrap(),
                set(TRIPLE_VAR, format!("--cfg env {STATIC}"))
            );
        }
    }

    #[test]
    fn empty_and_other_triples_flags_leave_the_build_flags_in_force() {
        let tree = Tree::new("emptytriple");
        tree.write(
            "outer/game/.cargo/config.toml",
            &format!(
                "build.rustflags = ['-g']\n[target.{TRIPLE}]\nrustflags = []\n\
                 [target.aarch64-apple-darwin]\nrustflags = ['--cfg', 'mac']\n\
                 [target.'cfg(unix)']\nrunner = 'env'\n"
            ),
        );
        assert_eq!(
            tree.flags(&[(TRIPLE_VAR, "")]).unwrap(),
            encoded(&["-g", OURS[0], OURS[1]])
        );
    }

    #[test]
    fn cfg_flags_alone_stay_joined() {
        let tree = Tree::new("cfg");
        tree.write(
            "outer/game/.cargo/config.toml",
            "[target.'cfg(windows)']\nrustflags = '-g'\n",
        );
        assert_eq!(tree.flags(&[]).unwrap(), set(TRIPLE_VAR, STATIC));
    }

    #[test]
    fn build_flags_beside_cfg_flags_are_refused_naming_their_source() {
        let cfg = "[target.'cfg(windows)']\nrustflags = ['-g']\n";
        let tree = Tree::new("cfgbuild");
        tree.write(
            "outer/.cargo/config.toml",
            "build.rustflags = ['--cfg', 'outer']\n",
        );
        tree.write("outer/game/.cargo/config.toml", cfg);
        let file = tree.root.join("outer").join(".cargo").join("config.toml");
        for (env, named) in [
            (vec![], file.display().to_string()),
            (
                vec![("CARGO_BUILD_RUSTFLAGS", "--cfg env")],
                file.display().to_string(),
            ),
        ] {
            let err = tree.flags(&env).unwrap_err();
            assert_eq!(err.code, EXPORT_FAILED);
            assert!(err.message.contains(&named), "{}", err.message);
            let help = err.help.unwrap();
            assert!(help.contains(&format!("[target.{TRIPLE}]")), "{help}");
        }
        std::fs::remove_file(file).unwrap();
        let err = tree
            .flags(&[("CARGO_BUILD_RUSTFLAGS", "--cfg env")])
            .unwrap_err();
        assert!(
            err.message.contains("CARGO_BUILD_RUSTFLAGS"),
            "{}",
            err.message
        );
    }

    const ARM: &str = "aarch64-pc-windows-msvc";
    const ARM_VAR: &str = "CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_RUSTFLAGS";

    #[test]
    fn the_configured_target_gets_the_flags() {
        let tree = Tree::new("target");
        tree.write(
            "outer/game/.cargo/config.toml",
            &format!("build.target = '{ARM}'\n"),
        );
        assert_eq!(tree.flags(&[]).unwrap(), set(ARM_VAR, STATIC));
        // The variable replaces a configured string.
        assert_eq!(
            tree.flags(&[("CARGO_BUILD_TARGET", TRIPLE)]).unwrap(),
            set(TRIPLE_VAR, STATIC)
        );
        assert_eq!(
            tree.flags(&[("CARGO_BUILD_TARGET", "host-tuple")]).unwrap(),
            set(TRIPLE_VAR, STATIC)
        );
    }

    #[test]
    fn the_target_variable_alone_gets_the_flags() {
        let tree = Tree::new("targetenv");
        assert_eq!(
            tree.flags(&[("CARGO_BUILD_TARGET", ARM)]).unwrap(),
            set(ARM_VAR, STATIC)
        );
    }

    #[test]
    fn the_host_tuple_and_a_list_of_one_name_one_target() {
        for (tag, value, var) in [
            ("tuple", "'host-tuple'".to_string(), TRIPLE_VAR),
            ("one", format!("['{ARM}']"), ARM_VAR),
            ("twice", format!("['host-tuple', '{TRIPLE}']"), TRIPLE_VAR),
        ] {
            let tree = Tree::new(tag);
            tree.write(
                "outer/game/.cargo/config.toml",
                &format!("build.target = {value}\n"),
            );
            assert_eq!(tree.flags(&[]).unwrap(), set(var, STATIC), "{tag}");
        }
    }

    #[test]
    fn the_configured_targets_own_flags_are_the_ones_read() {
        let tree = Tree::new("targetflags");
        tree.write(
            "outer/game/.cargo/config.toml",
            &format!(
                "build.target = '{ARM}'\nbuild.rustflags = ['--cfg', 'hidden']\n\
                 [target.{ARM}]\nrustflags = '--cfg own'\n"
            ),
        );
        assert_eq!(tree.flags(&[]).unwrap(), set(ARM_VAR, STATIC));
        assert_eq!(
            tree.flags(&[(ARM_VAR, "--cfg env")]).unwrap(),
            set(ARM_VAR, format!("--cfg env {STATIC}"))
        );
    }

    #[test]
    fn build_flags_are_carried_to_a_configured_target_and_refusals_name_it() {
        let tree = Tree::new("targetbuild");
        tree.write(
            "outer/game/.cargo/config.toml",
            &format!("build.target = '{ARM}'\nbuild.rustflags = ['-g']\n"),
        );
        assert_eq!(tree.flags(&[]).unwrap(), encoded(&["-g", OURS[0], OURS[1]]));
        tree.write(
            "outer/.cargo/config.toml",
            "[target.'cfg(windows)']\nrustflags = ['--cfg', 'cfg']\n",
        );
        let help = tree.flags(&[]).unwrap_err().help.unwrap();
        assert!(help.contains(&format!("[target.{ARM}]")), "{help}");
    }

    #[test]
    fn each_of_several_targets_gets_its_variable() {
        let tree = Tree::new("several");
        tree.write("home/config.toml", &format!("build.target = ['{ARM}']\n"));
        tree.write(
            "outer/game/.cargo/config.toml",
            "build.target = ['host-tuple']\n",
        );
        let both = vec![set(ARM_VAR, STATIC), set(TRIPLE_VAR, STATIC)];
        assert_eq!(tree.all_flags(&[]).unwrap(), both);
        // The variable joins a configured list.
        assert_eq!(
            tree.all_flags(&[("CARGO_BUILD_TARGET", TRIPLE)]).unwrap(),
            both
        );
        // Build flags ride one variable that every target reads.
        tree.write("outer/.cargo/config.toml", "build.rustflags = ['-g']\n");
        assert_eq!(
            tree.all_flags(&[]).unwrap(),
            vec![encoded(&["-g", OURS[0], OURS[1]])]
        );
        // That variable would hide one target's own flags.
        tree.write(
            "outer/game/.cargo/config.toml",
            &format!("build.target = ['host-tuple']\n[target.{ARM}]\nrustflags = ['-g']\n"),
        );
        let err = tree.all_flags(&[]).unwrap_err();
        assert_eq!(err.code, EXPORT_FAILED);
        let help = err.help.unwrap();
        assert!(help.contains(&format!("[target.{TRIPLE}]")), "{help}");
    }

    #[test]
    fn a_target_cargo_would_refuse_is_refused() {
        for (tag, text) in [
            ("number", "build.target = 3\n".to_string()),
            ("mixed", format!("build.target = '{ARM}'\n")),
        ] {
            let tree = Tree::new(tag);
            tree.write("home/config.toml", "build.target = ['x']\n");
            tree.write("outer/game/.cargo/config.toml", &text);
            let err = tree.flags(&[]).unwrap_err();
            assert_eq!(err.code, EXPORT_FAILED, "{tag}");
            assert!(err.message.contains("build.target"), "{}", err.message);
        }
    }

    #[test]
    fn a_config_that_cannot_be_read_is_never_taken_for_missing() {
        for (tag, make) in [
            (
                "unparseable",
                (|tree: &Tree| tree.write("outer/game/.cargo/config.toml", "not toml ["))
                    as fn(&Tree),
            ),
            ("folder", |tree| {
                std::fs::create_dir_all(tree.project.join(".cargo/config.toml")).unwrap();
            }),
            ("include", |tree| {
                tree.write("outer/game/.cargo/config.toml", "include = ['gone.toml']\n");
            }),
            ("cycle", |tree| {
                tree.write(
                    "outer/game/.cargo/config.toml",
                    "include = ['config.toml']\n",
                );
            }),
            ("mixed", |tree| {
                tree.write("home/config.toml", "build.rustflags = ['-g']\n");
                tree.write("outer/game/.cargo/config.toml", "build.rustflags = '-g'\n");
            }),
            ("number", |tree| {
                tree.write("outer/game/.cargo/config.toml", "build.rustflags = 3\n");
            }),
        ] {
            let tree = Tree::new(tag);
            make(&tree);
            let err = tree.flags(&[]).unwrap_err();
            assert_eq!(err.code, EXPORT_FAILED, "{tag}");
            assert!(err.message.contains("config"), "{tag}: {}", err.message);
        }
    }
}
