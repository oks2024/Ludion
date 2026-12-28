//! A map's kit and fragments, an atlas source's inputs and a sprite's palette file are read only
//! from inside the project, through the built binary. Every outside file holds a key no document
//! has, so a command that had read it would name that key.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SENTINEL: &str = "zzz_sentinel";

const MAP: &str = "format: 1\nkind: map\nname: m\nkit: {kit}\ncell_size: 2.0\norigin:\n  - 0.0\n  - 0.0\nrows:\n  - \".\"\n";
const KIT: &str =
    "format: 1\nkind: map-kit\nname: k\ntiles:\n  \".\":\n    - name: floor\n      shape: cube\n";
const FRAGMENT: &str = "format: 1\nentities: []\n";
const ATLAS: &str =
    "format: 1\nkind: atlas-source\nname: a\npixels_per_unit: 8.0\ninputs:\n  - path: {input}\n";
const SPRITE: &str = "format: 1\nkind: sprite\nname: s\nsize:\n  - 1\n  - 1\npalette:\n  from: {palette}\nframes:\n  idle:\n    rows:\n      - \"a\"\n";
const PALETTE: &str = "format: 1\nkind: palette\nname: p\npalette:\n  a:\n    color:\n      - 1.0\n      - 0.0\n      - 0.0\n      - 1.0\n";

/// `project/` (with its manifest, unless `manifest` is off) beside `outside/`, each written from
/// `(relative path, text)` pairs.
struct Tree {
    dir: PathBuf,
    links: Vec<PathBuf>,
}

impl Tree {
    fn new(name: &str, manifest: bool) -> Self {
        let dir =
            std::env::temp_dir().join(format!("ludion-cli-sources-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tree = Tree {
            dir,
            links: Vec::new(),
        };
        for folder in ["project/src", "outside"] {
            std::fs::create_dir_all(tree.dir.join(folder)).unwrap();
        }
        if manifest {
            tree.write("project/ludion.toml", "name = \"p\"\n");
        }
        for (file, text) in [
            ("kit.yaml", "format: 1\nkind: map-kit\n"),
            ("fragment.yaml", "format: 1\n"),
            ("s.sprite.yaml", "format: 1\nkind: sprite\n"),
            ("p.palette.yaml", "format: 1\nkind: palette\n"),
        ] {
            tree.write(
                &format!("outside/{file}"),
                &format!("{text}{SENTINEL}: 1\n"),
            );
        }
        tree
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// `project/<at>/out`, a folder link to `outside/`; a junction on Windows.
    fn link_out(&mut self, at: &str) {
        let link = self.dir.join("project").join(at).join("out");
        let target = self.dir.join("outside");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        {
            // `cmd` reads a `/` as the start of a switch.
            let native = |path: &Path| path.components().collect::<PathBuf>();
            let made = Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([native(&link), native(&target)])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        self.links.push(link);
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_ludion"))
            .current_dir(self.dir.join("project"))
            .args(args)
            .output()
            .unwrap()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        // The links go first, so that removing the tree follows none of them.
        for link in &self.links {
            let _ = std::fs::remove_dir(link).or_else(|_| std::fs::remove_file(link));
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Every way of naming `file` of `outside/` from `project/src`, with the words of its refusal.
fn refused_spellings(tree: &Tree, file: &str) -> Vec<(String, &'static str)> {
    let absolute = tree.dir.join("outside").join(file);
    let absolute = absolute.to_str().unwrap().replace('\\', "/");
    let words = if absolute.starts_with('/') {
        "is absolute"
    } else {
        "prefix"
    };
    vec![
        (absolute, words),
        (String::new(), "empty"),
        ("//host/share/x.yaml".to_string(), "is absolute"),
        ("C:/x.yaml".to_string(), "prefix"),
        ("nul".to_string(), "reserved device"),
        (format!("../../outside/{file}"), "climbs out"),
        (format!("out/{file}"), "link that leads out"),
    ]
}

/// Runs `args` for each refused spelling `write` puts into the naming file.
fn assert_refused(name: &str, file: &str, code: &str, args: &[&str], write: impl Fn(&Tree, &str)) {
    let mut tree = Tree::new(name, true);
    tree.link_out("src");
    for (spelled, words) in refused_spellings(&tree, file) {
        write(&tree, &spelled);
        let output = tree.run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{spelled}: {stderr}");
        assert!(stderr.contains(code), "{spelled}: {stderr}");
        assert!(stderr.contains(words), "{spelled}: {stderr}");
        assert!(!stderr.contains(SENTINEL), "{spelled} was read: {stderr}");
    }
}

fn map(kit: &str, fragments: &[&str]) -> String {
    let mut text = MAP.replace("{kit}", &format!("\"{kit}\""));
    if !fragments.is_empty() {
        text.push_str("fragments:\n");
        for fragment in fragments {
            text.push_str(&format!("  - \"{fragment}\"\n"));
        }
    }
    text
}

#[test]
fn a_kit_outside_the_project_is_refused_unread() {
    assert_refused(
        "kit",
        "kit.yaml",
        "L1021",
        &["generate-map", "src/m.map.yaml"],
        |tree, kit| tree.write("project/src/m.map.yaml", &map(kit, &[])),
    );
}

#[test]
fn a_fragment_outside_the_project_is_refused_unread() {
    assert_refused(
        "fragment",
        "fragment.yaml",
        "L1021",
        &["generate-map", "src/m.map.yaml"],
        |tree, fragment| {
            tree.write("project/src/kit.yaml", KIT);
            tree.write("project/src/m.map.yaml", &map("kit.yaml", &[fragment]));
        },
    );
}

#[test]
fn an_atlas_input_outside_the_project_is_refused_unread() {
    assert_refused(
        "atlas",
        "s.sprite.yaml",
        "L1153",
        &["generate-atlas", "src/a.atlas-source.yaml"],
        |tree, input| {
            tree.write(
                "project/src/a.atlas-source.yaml",
                &ATLAS.replace("{input}", &format!("\"{input}\"")),
            );
        },
    );
}

#[test]
fn a_palette_outside_the_project_is_refused_unread() {
    assert_refused(
        "palette",
        "p.palette.yaml",
        "L1147",
        &["check-scene", "src/s.sprite.yaml"],
        |tree, palette| {
            tree.write(
                "project/src/s.sprite.yaml",
                &SPRITE.replace("{palette}", &format!("\"{palette}\"")),
            );
        },
    );
}

#[test]
fn sources_that_climb_inside_the_project_are_read() {
    let tree = Tree::new("inside", true);
    tree.write("project/shared/kit.yaml", KIT);
    tree.write("project/shared/f.yaml", FRAGMENT);
    tree.write("project/shared/p.palette.yaml", PALETTE);
    tree.write(
        "project/src/m.map.yaml",
        &map("../shared/kit.yaml", &["../shared/f.yaml"]),
    );
    tree.write(
        "project/shared/s.sprite.yaml",
        &SPRITE.replace("{palette}", "p.palette.yaml"),
    );
    tree.write(
        "project/src/a.atlas-source.yaml",
        &ATLAS.replace("{input}", "../shared/s.sprite.yaml"),
    );
    for args in [
        ["generate-map", "src/m.map.yaml"],
        ["generate-atlas", "src/a.atlas-source.yaml"],
    ] {
        let output = tree.run(&args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn without_a_manifest_the_naming_file_s_folder_is_the_limit_and_the_help_says_so() {
    let tree = Tree::new("bare", false);
    tree.write("project/kit.yaml", KIT);
    tree.write("project/src/m.map.yaml", &map("../kit.yaml", &[]));
    let output = tree.run(&["generate-map", "src/m.map.yaml"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("no `ludion.toml` was found above"),
        "{stderr}"
    );
}

#[test]
fn a_kit_named_by_the_flag_is_held_to_the_same_rule() {
    let tree = Tree::new("flag", true);
    tree.write("project/src/kit.yaml", KIT);
    tree.write("project/src/m.map.yaml", &map("kit.yaml", &[]));
    tree.write(
        "project/src/room.yaml",
        "generated_from: m.map.yaml --kit ../../outside/kit.yaml\nformat: 1\nentities: []\n",
    );
    let outside = Path::new("..").join("outside").join("kit.yaml");
    for args in [
        vec!["map-drift", "src"],
        vec![
            "generate-map",
            "src/m.map.yaml",
            "--out",
            "src/other.yaml",
            "--kit",
            outside.to_str().unwrap(),
        ],
    ] {
        let output = tree.run(&args);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.status.success(), "{args:?}: {text}");
        assert!(text.contains("--kit"), "{args:?}: {text}");
        assert!(text.contains("climbs out"), "{args:?}: {text}");
        assert!(!text.contains(SENTINEL), "{args:?} read it: {text}");
    }
}

/// `map-drift` faults a scene whose `generated_from` names a map outside the project, leaves that
/// map unread and checks the other scenes.
#[test]
fn a_map_named_outside_the_project_is_a_fault_of_the_scene_naming_it() {
    let mut tree = Tree::new("drift-map", true);
    // Beside `src`, which `map-drift` walks.
    tree.link_out("");
    tree.write("project/src/kit.yaml", KIT);
    tree.write("project/src/m.map.yaml", &map("kit.yaml", &[]));
    let made = tree.run(&["generate-map", "src/m.map.yaml"]);
    assert!(made.status.success(), "{made:?}");
    tree.write(
        "outside/m.map.yaml",
        &format!("format: 1\nkind: map\n{SENTINEL}: 1\n"),
    );
    for (named, words) in [
        ("../../outside/m.map.yaml", "climbs out"),
        ("../out/m.map.yaml", "link that leads out"),
    ] {
        tree.write(
            "project/src/room.yaml",
            &format!("generated_from: {named}\nformat: 1\nentities: []\n"),
        );
        let output = tree.run(&["map-drift", "src"]);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.status.success(), "{named}: {text}");
        assert!(text.contains(words), "{named}: {text}");
        assert!(
            text.contains("delete this generated file"),
            "{named}: {text}"
        );
        assert!(text.contains("src/room.yaml"), "{named}: {text}");
        // The other map is still compiled and sealed: its floor has no walls.
        assert!(
            text.contains("the walker can leave the map"),
            "{named}: {text}"
        );
        assert!(!text.contains(SENTINEL), "{named} was read: {text}");
    }
}

/// Without a manifest `map-drift`'s root is the limit of a recorded map (the drift tests read one
/// from the folder above its scene); a climb above the root and a link out of it are refused, and a
/// scene outside the root keeps its own folder.
#[test]
fn without_a_manifest_map_drift_holds_a_recorded_map_to_its_root() {
    let mut tree = Tree::new("drift-root", false);
    // Below the root and beside `src`, which `map-drift` walks.
    tree.link_out("");
    tree.write("project/src/kit.yaml", KIT);
    tree.write("project/src/m.map.yaml", &map("kit.yaml", &[]));
    tree.write(
        "outside/m.map.yaml",
        &format!("format: 1\nkind: map\n{SENTINEL}: 1\n"),
    );
    for (scene, named, args, words, limit) in [
        (
            "src/room.yaml",
            "../../outside/m.map.yaml",
            &["map-drift", "src"][..],
            "climbs out",
            "`map-drift`'s root",
        ),
        (
            "src/room.yaml",
            "../out/m.map.yaml",
            &["map-drift", "src"],
            "link that leads out",
            "`map-drift`'s root",
        ),
        (
            "other/room.yaml",
            "../src/m.map.yaml",
            &["map-drift", "--root", "src", ".", "../other"],
            "climbs out",
            "that folder is the limit",
        ),
    ] {
        let path = format!("project/{scene}");
        tree.write(
            &path,
            &format!("generated_from: {named}\nformat: 1\nentities: []\n"),
        );
        let output = tree.run(args);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!output.status.success(), "{named}: {text}");
        assert!(text.contains(words), "{named}: {text}");
        assert!(text.contains(limit), "{named}: {text}");
        assert!(!text.contains(SENTINEL), "{named} was read: {text}");
        std::fs::remove_file(tree.dir.join(path)).unwrap();
    }
}

/// A `..` after a link leads elsewhere than its spelling folds to: `map-drift` opens the path it
/// checked. Windows folds a path before it follows any link, so the two cannot differ there.
#[cfg(unix)]
#[test]
fn a_recorded_map_is_opened_where_it_was_checked() {
    let mut tree = Tree::new("drift-fold", true);
    tree.write("project/src/scenes/kit.yaml", KIT);
    tree.write("project/src/scenes/m.map.yaml", &map("kit.yaml", &[]));
    tree.write(
        "outside/m.map.yaml",
        &format!("format: 1\nkind: map\n{SENTINEL}: 1\n"),
    );
    let scenes = tree.dir.join("project/src/scenes");
    std::fs::create_dir_all(scenes.join("sub/deep/er")).unwrap();
    symlink(Path::new("sub/deep/er"), &scenes.join("l"));
    // Where `l/../../y.map.yaml` folds to, outside the walked folder.
    let folded = tree.dir.join("project/src/y.map.yaml");
    symlink(&tree.dir.join("outside/m.map.yaml"), &folded);
    tree.links.extend([scenes.join("l"), folded]);
    tree.write(
        "project/src/scenes/room.yaml",
        "generated_from: l/../../y.map.yaml\nformat: 1\nentities: []\n",
    );
    let output = tree.run(&["map-drift", "src/scenes"]);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{text}");
    assert!(text.contains("does not exist"), "{text}");
    assert!(!text.contains(SENTINEL), "the outside map was read: {text}");
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}
