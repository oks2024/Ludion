//! The folder of a host's scenes (`serve --content-root`): listed names are read, nothing else in it
//! is reached, and no command writes there.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode};
use ludion_core::ids::EntityId;
use ludion_engine::{Engine, Name};
use ludion_protocol::command::{
    PrefabApplyParams, PrefabCreateParams, SceneCheckParams, SceneLoadParams, SceneSaveParams,
};
use ludion_protocol::{Command, ResponseBody};
use ludion_testkit::ScratchDir;

const SCENE: &str = "\
format: 1
seed: 7
entities:
  - name: crate
    components:
      Transform: {}
";

const PREFAB: &str = "\
format: 1
kind: prefab
name: lamp
entities:
  - name: base
    components:
      Transform: {}
  - name: bulb
    components:
      Transform: {}
";

/// The links a test made, taken out before the scratch tree is removed.
#[derive(Default)]
struct Links(Vec<PathBuf>);

impl Links {
    /// A directory link `link` -> `target`; a junction on Windows, which needs no privilege.
    fn dir(&mut self, link: &Path, target: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            // `cmd` reads a `/` as the start of a switch.
            let native = |path: &Path| path.components().collect::<PathBuf>();
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .args([native(link), native(target)])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
        self.0.push(link.to_path_buf());
    }

    /// A file link, or `false` where the system makes none.
    fn file(&mut self, link: &Path, target: &Path) -> bool {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(target, link) {
            eprintln!("skipped: this system makes no file link ({error})");
            return false;
        }
        self.0.push(link.to_path_buf());
        true
    }
}

impl Drop for Links {
    fn drop(&mut self) {
        for link in &self.0 {
            let _ = std::fs::remove_dir(link).or_else(|_| std::fs::remove_file(link));
        }
    }
}

/// `project/scenes`, the content root, beside `host`, the folder of the startup scene `a.yaml`.
fn tree(tag: &str) -> (ScratchDir, PathBuf, PathBuf) {
    let dir = ScratchDir::new(&format!("host-scenes-{tag}"));
    let (root, host) = (dir.join("project/scenes"), dir.join("host"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&host).unwrap();
    write(&dir.join("project"), "ludion.toml", "name = \"p\"\n");
    for (folder, file) in [(&root, "main.yaml"), (&host, "a.yaml"), (&host, "b.yaml")] {
        write(folder, file, SCENE);
    }
    write(&host, "other.txt", "not a scene\n");
    write(&host, "held.prefab.yaml", PREFAB);
    (dir, root, host)
}

fn write(root: &Path, file: &str, text: &str) {
    std::fs::write(root.join(file), text).unwrap();
}

/// Every byte of the files directly in `folder`.
fn contents(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, std::fs::read(entry.path()).unwrap())
        })
        .collect()
}

fn boot(root: &Path, host: &Path) -> Engine {
    Engine::builder()
        .load_scene_file_at(&host.join("a.yaml"), root)
        .unwrap()
}

fn load(engine: &mut Engine, path: &str) -> Result<(), Diagnostic> {
    engine
        .execute(Command::SceneLoad(SceneLoadParams {
            path: path.to_owned(),
        }))
        .map(drop)
}

/// `scene.load` and `scene.check` both refuse `path`; returns the load's code.
fn refused(engine: &mut Engine, path: &str) -> DiagnosticCode {
    let found = load(engine, path).expect_err(path);
    let checked = engine
        .execute(Command::SceneCheck(SceneCheckParams { path: path.into() }))
        .unwrap();
    let ResponseBody::SceneChecked { valid, .. } = checked.body else {
        panic!("{:?}", checked.body);
    };
    assert!(!valid, "{path}");
    found.code
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

#[test]
fn nothing_but_the_listed_scenes_is_read_from_the_host_folder() {
    let (_dir, root, host) = tree("read");
    let mut links = Links::default();
    let linked = links.file(&host.join("linked.yaml"), &host.join("b.yaml"));
    links.dir(&root.join("stage"), &host);
    let aliased = links.file(&root.join("alias.yaml"), &host.join("b.yaml"));
    let mut engine = boot(&root, &host);
    write(&host, "late.yaml", SCENE);

    load(&mut engine, "b.yaml").unwrap();
    for path in [
        "../../host/b.yaml".to_owned(),
        "../../host/other.txt".to_owned(),
        text(&host.join("b.yaml")),
        "stage/b.yaml".to_owned(),
    ] {
        assert_eq!(
            refused(&mut engine, &path),
            code::WIRE_PATH_OUTSIDE_ROOT,
            "{path}"
        );
    }
    assert_eq!(refused(&mut engine, "late.yaml"), code::SCENE_IO);
    assert_eq!(refused(&mut engine, "other.txt"), code::SCENE_IO);
    if linked {
        assert_eq!(refused(&mut engine, "linked.yaml"), code::SCENE_IO);
    }
    if aliased {
        assert_eq!(
            refused(&mut engine, "alias.yaml"),
            code::WIRE_PATH_OUTSIDE_ROOT
        );
    }
}

#[test]
fn a_listed_scene_replaced_by_a_link_is_an_error() {
    let (dir, root, host) = tree("replaced");
    let mut engine = boot(&root, &host);
    // The project's own file of that name is not a fallback.
    write(&root, "b.yaml", SCENE);
    write(&dir, "outside.yaml", SCENE);
    std::fs::remove_file(host.join("b.yaml")).unwrap();
    let mut links = Links::default();
    if links.file(&host.join("b.yaml"), &dir.join("outside.yaml")) {
        assert_eq!(refused(&mut engine, "b.yaml"), code::WIRE_PATH_OUTSIDE_ROOT);
    }
    std::fs::remove_file(host.join("b.yaml")).ok();
    links.dir(&host.join("b.yaml"), &root);
    assert_eq!(refused(&mut engine, "b.yaml"), code::WIRE_PATH_OUTSIDE_ROOT);
}

#[test]
fn a_startup_scene_that_is_a_link_is_refused() {
    let (dir, root, host) = tree("boot-link");
    write(&dir, "outside.yaml", SCENE);
    let mut links = Links::default();
    if links.file(&host.join("c.yaml"), &host.join("a.yaml")) {
        let found = Engine::builder()
            .load_scene_file_at(&host.join("c.yaml"), &root)
            .err()
            .unwrap();
        assert_eq!(found.code, code::SCENE_IO, "{found}");
    }
}

fn save(engine: &mut Engine, path: &str, force: bool) -> Result<(), Diagnostic> {
    engine
        .execute(Command::SceneSave(SceneSaveParams {
            path: path.to_owned(),
            force,
        }))
        .map(drop)
}

fn create(engine: &mut Engine, path: &str) -> Result<(), Diagnostic> {
    let entity = engine
        .world_mut()
        .query_ids::<(&Name,)>()
        .map(|(id, _)| id)
        .next()
        .unwrap();
    engine
        .execute(Command::PrefabCreate(PrefabCreateParams {
            entities: vec![entity],
            path: path.to_owned(),
        }))
        .map(drop)
}

#[test]
fn no_save_and_no_new_prefab_reaches_the_host_folder() {
    let (_dir, root, host) = tree("write");
    let mut links = Links::default();
    links.dir(&root.join("stage"), &host);
    let mut paths = vec![
        "../../host/b.yaml".to_owned(),
        "../../host/new.yaml".to_owned(),
        text(&host.join("b.yaml")),
        "stage/b.yaml".to_owned(),
        "stage/new.yaml".to_owned(),
    ];
    if links.file(&root.join("alias.yaml"), &host.join("b.yaml")) {
        paths.push("alias.yaml".to_owned());
    }
    let mut engine = boot(&root, &host);
    let before = contents(&host);

    for force in [false, true] {
        for path in paths.iter().map(String::as_str).chain(["a.yaml", "b.yaml"]) {
            let found = save(&mut engine, path, force).expect_err(path);
            assert_eq!(found.code, code::WIRE_PATH_OUTSIDE_ROOT, "{path}: {found}");
        }
    }
    for path in [
        "../../host/new.prefab.yaml".to_owned(),
        text(&host.join("new.prefab.yaml")),
        "stage/new.prefab.yaml".to_owned(),
        "stage/held.prefab.yaml".to_owned(),
    ] {
        create(&mut engine, &path).expect_err(&path);
    }
    // By name, a prefab is the project's.
    create(&mut engine, "held.prefab.yaml").unwrap();
    assert!(root.join("held.prefab.yaml").is_file());
    assert_eq!(contents(&host), before);
}

/// An instance of `key`, one part moved, so that `prefab.apply` has something to write.
fn moved_instance(engine: &mut Engine, key: &str) -> EntityId {
    let ids =
        ludion_engine::spawn_prefab(engine.world_mut(), key, None, Some("lamp-1"), false).unwrap();
    let moved = ludion_components::Transform {
        translation: [0.0, 5.0, 0.0],
        rotation: [0.0; 3],
        scale: [1.0; 3],
    };
    engine.world_mut().insert(ids[1], moved).unwrap();
    ids[0]
}

#[test]
fn a_prefab_apply_does_not_reach_the_host_folder() {
    for through_folder in [true, false] {
        let (_dir, root, host) = tree("apply");
        let mut engine = boot(&root, &host);
        let shared = root.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        write(&shared, "held.prefab.yaml", PREFAB);
        let instance = moved_instance(&mut engine, "shared/held.prefab.yaml");
        std::fs::remove_dir_all(&shared).unwrap();
        let before = contents(&host);
        // The place the instance came from is replaced by a link into the host folder.
        let mut links = Links::default();
        if through_folder {
            links.dir(&shared, &host);
        } else {
            std::fs::create_dir_all(&shared).unwrap();
            let file = shared.join("held.prefab.yaml");
            if !links.file(&file, &host.join("held.prefab.yaml")) {
                continue;
            }
        }
        let apply = Command::PrefabApply(PrefabApplyParams {
            instance,
            parts: None,
        });
        engine.execute(apply).expect_err("applied through a link");
        assert_eq!(contents(&host), before);
    }
}
