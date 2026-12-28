//! Integration tests for `ludion sync`, driven against the built binary on a scratch project: two
//! kits compile into the derived tree byte-identically to a hand `ludion import`, an unchanged
//! second run skips, one changed source re-imports alone, a vanished source is removed, and a `to`
//! the sync does not own is refused. A deleted or partial output re-imports, a corrupt record is
//! refused, two concurrent syncs both succeed, and staging debris is swept without a report. A
//! sync waits for a first sync that has swapped a stem in but not yet written its record, a killed
//! first sync leaves a provisional record the next run recovers from, `--json` prints one object
//! when the manifest is refused, and a symbolic link under a source directory is refused by name.
//! A source found through a link is imported when the link stays inside the project.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcCommand, Output};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

fn textured() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/import-textured/scene.gltf")
}

/// A per-process scratch project root, removed when the test passes (kept on a panic for
/// debugging); the pid keeps concurrent test runs of this file off each other's trees.
struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn scratch(name: &str) -> Scratch {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("sync-{name}-{}", std::process::id()));
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        assert!(
            e.kind() == std::io::ErrorKind::NotFound,
            "stale scratch dir {dir:?} could not be removed: {e}"
        );
    }
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

fn run_ludion(args: &[&str]) -> Output {
    ProcCommand::new(env!("CARGO_BIN_EXE_ludion"))
        .args(args)
        .output()
        .expect("failed to run the ludion binary")
}

/// A project with kits `a` and `b`, each a copy of the textured fixture, and one `[[import]]`.
fn project(name: &str) -> Scratch {
    let dir = scratch(name);
    std::fs::write(
        dir.join("ludion.toml"),
        "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"kits/*/export/*.gltf\"\nto = \"assets/derived\"\n",
    )
    .unwrap();
    for kit in ["a", "b"] {
        let export = dir.join("kits").join(kit).join("export");
        std::fs::create_dir_all(&export).unwrap();
        std::fs::copy(textured(), export.join(format!("{kit}.gltf"))).unwrap();
    }
    dir
}

/// Runs `ludion sync --json` and returns its exit success and the parsed stdout object.
fn sync(project: &Path) -> (bool, serde_json::Value, String) {
    let output = run_ludion(&["sync", "--project", project.to_str().unwrap(), "--json"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let json = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not one JSON object ({e}): {stdout}"));
    (
        output.status.success(),
        json,
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn stems(json: &serde_json::Value, key: &str) -> Vec<String> {
    json[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

/// The `code` of every top-level diagnostic in the envelope, in order.
fn diagnostic_codes(json: &serde_json::Value) -> Vec<String> {
    json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["code"].as_str().unwrap().to_string())
        .collect()
}

fn collect_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(path.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    out.sort();
    out
}

fn assert_trees_identical(expected: &Path, actual: &Path) {
    let expected_files = collect_files(expected);
    assert_eq!(expected_files, collect_files(actual), "file sets differ");
    for rel in &expected_files {
        assert_eq!(
            std::fs::read(expected.join(rel)).unwrap(),
            std::fs::read(actual.join(rel)).unwrap(),
            "`{}` differs",
            rel.display()
        );
    }
}

/// A table's `lod` is part of what its record names: adding, changing or dropping it re-imports every
/// kit, and the level files appear and disappear with it.
#[test]
fn changing_a_tables_lod_reimports_its_kits() {
    let dir = project("lod-freshness");
    let manifest = dir.join("ludion.toml");
    let plain = std::fs::read_to_string(&manifest).unwrap();
    let has_levels = || {
        collect_files(&dir.join("assets/derived/a"))
            .iter()
            .any(|path| path.to_string_lossy().contains(".lod1.mesh.yaml"))
    };
    let (ok, first, _) = sync(&dir);
    assert!(ok && !has_levels());
    assert_eq!(stems(&first, "imported"), ["a", "b"]);
    let (_, second, _) = sync(&dir);
    assert_eq!(stems(&second, "skipped"), ["a", "b"]);

    std::fs::write(
        &manifest,
        format!("{plain}lod = [{{ screen_size = 0.2, ratio = 0.5 }}]\n"),
    )
    .unwrap();
    let (ok, third, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&third, "imported"), ["a", "b"]);
    assert!(has_levels());
    let (_, fourth, _) = sync(&dir);
    assert_eq!(stems(&fourth, "skipped"), ["a", "b"]);

    std::fs::write(&manifest, plain).unwrap();
    let (ok, fifth, _) = sync(&dir);
    assert!(ok);
    assert_eq!(stems(&fifth, "imported"), ["a", "b"]);
    assert!(!has_levels());
}

#[test]
fn sync_imports_skips_reimports_changed_and_removes_vanished() {
    let dir = project("sync-lifecycle");
    let derived = dir.join("assets/derived");

    let (ok, first, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&first, "imported"), ["a", "b"]);
    assert!(stems(&first, "skipped").is_empty());

    // A hand import at the same depth writes the same bytes.
    for stem in ["a", "b"] {
        let hand = dir.join("assets/hand").join(stem);
        let source = dir.join(format!("kits/{stem}/export/{stem}.gltf"));
        let output = run_ludion(&[
            "import",
            source.to_str().unwrap(),
            "--out",
            hand.to_str().unwrap(),
        ]);
        assert!(output.status.success());
        assert_trees_identical(&hand, &derived.join(stem));
    }

    let (ok, second, _) = sync(&dir);
    assert!(ok);
    assert!(stems(&second, "imported").is_empty());
    assert_eq!(stems(&second, "skipped"), ["a", "b"]);

    let b = dir.join("kits/b/export/b.gltf");
    let mut text = std::fs::read_to_string(&b).unwrap();
    text.push('\n');
    std::fs::write(&b, text).unwrap();
    let (ok, third, _) = sync(&dir);
    assert!(ok);
    assert_eq!(stems(&third, "imported"), ["b"]);
    assert_eq!(stems(&third, "skipped"), ["a"]);

    std::fs::remove_dir_all(dir.join("kits/a")).unwrap();
    let (ok, fourth, _) = sync(&dir);
    assert!(ok);
    assert_eq!(stems(&fourth, "removed"), ["a"]);
    assert!(!derived.join("a").exists());
    assert!(derived.join("b/model.prefab.yaml").is_file());
}

#[test]
fn a_record_without_fingerprints_still_skips_and_is_refreshed() {
    let dir = project("sync-old-record");
    let record_path = dir.join("assets/derived/.ludion-sync.json");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");

    let mut record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    for entry in record["entries"].as_object_mut().unwrap().values_mut() {
        entry.as_object_mut().unwrap().remove("fingerprint");
    }
    std::fs::write(&record_path, serde_json::to_string_pretty(&record).unwrap()).unwrap();

    let (ok, second, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert!(stems(&second, "imported").is_empty());
    assert_eq!(stems(&second, "skipped"), ["a", "b"]);

    let refreshed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    for entry in refreshed["entries"].as_object().unwrap().values() {
        assert!(!entry["fingerprint"].as_array().unwrap().is_empty());
    }
}

#[test]
fn a_to_the_sync_does_not_own_is_refused_and_untouched() {
    let dir = project("sync-unowned");
    let derived = dir.join("assets/derived");
    std::fs::create_dir_all(&derived).unwrap();
    std::fs::write(derived.join("hand.txt"), "mine").unwrap();

    let (ok, json, stderr) = sync(&dir);
    assert!(!ok);
    assert!(stderr.contains("L1245"), "{stderr}");
    assert_eq!(diagnostic_codes(&json), ["L1245"]);
    assert_eq!(
        std::fs::read_to_string(derived.join("hand.txt")).unwrap(),
        "mine"
    );
    assert_eq!(collect_files(&derived), [PathBuf::from("hand.txt")]);
}

#[test]
fn a_from_matching_nothing_is_refused() {
    let dir = project("sync-nomatch");
    std::fs::write(
        dir.join("ludion.toml"),
        "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"kitz/*/export/*.gltf\"\nto = \"assets/derived\"\n",
    )
    .unwrap();
    let (ok, _, stderr) = sync(&dir);
    assert!(!ok);
    assert!(stderr.contains("L1245"), "{stderr}");
    assert!(!dir.join("assets/derived").exists());
}

#[test]
fn a_source_reached_through_a_link_out_of_the_project_is_refused() {
    let dir = project("sync-from-out");
    let outside = scratch("sync-from-outside");
    std::fs::rename(dir.join("kits"), outside.join("kits")).unwrap();
    link_dir(&dir.join("kits"), &outside.join("kits"));

    let (ok, json, stderr) = sync(&dir);
    std::fs::remove_dir(dir.join("kits"))
        .or_else(|_| std::fs::remove_file(dir.join("kits")))
        .unwrap();

    assert!(!ok, "{stderr}");
    assert_eq!(diagnostic_codes(&json), ["L1245"], "{stderr}");
    assert!(stderr.contains("kits/*/export/*.gltf"), "{stderr}");
    assert!(stderr.contains("kits/a/export/a.gltf"), "{stderr}");
    assert!(stderr.contains("the disk that holds the art"), "{stderr}");
    assert!(!dir.join("assets").exists());
}

#[test]
fn a_source_reached_through_a_link_inside_the_project_is_imported() {
    let dir = project("sync-from-inside");
    std::fs::rename(dir.join("kits"), dir.join("art")).unwrap();
    link_dir(&dir.join("kits"), &dir.join("art"));

    let (ok, json, stderr) = sync(&dir);
    std::fs::remove_dir(dir.join("kits"))
        .or_else(|_| std::fs::remove_file(dir.join("kits")))
        .unwrap();

    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "imported"), ["a", "b"]);
}

#[test]
fn stems_differing_only_in_case_are_refused_naming_both_sources() {
    let dir = project("sync-stem-case");
    std::fs::rename(
        dir.join("kits/a/export/a.gltf"),
        dir.join("kits/a/export/Well.gltf"),
    )
    .unwrap();
    std::fs::rename(
        dir.join("kits/b/export/b.gltf"),
        dir.join("kits/b/export/well.gltf"),
    )
    .unwrap();
    let (ok, _, stderr) = sync(&dir);
    assert!(!ok);
    assert!(stderr.contains("L1245"), "{stderr}");
    assert!(
        stderr.contains("Well.gltf") && stderr.contains("well.gltf"),
        "{stderr}"
    );
    assert!(!dir.join("assets/derived").exists());
}

/// Hand-imports kit `stem` of `dir` into `assets/hand/<stem>` and compares it to the derived tree.
fn assert_matches_hand_import(dir: &Path, stem: &str) {
    let hand = dir.join("assets/hand").join(stem);
    let _ = std::fs::remove_dir_all(&hand);
    let source = dir.join(format!("kits/{stem}/export/{stem}.gltf"));
    let output = run_ludion(&[
        "import",
        source.to_str().unwrap(),
        "--out",
        hand.to_str().unwrap(),
    ]);
    assert!(output.status.success());
    assert_trees_identical(&hand, &dir.join("assets/derived").join(stem));
}

fn debris(derived: &Path) -> Vec<String> {
    std::fs::read_dir(derived)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".sync-") || name.starts_with(".old-"))
        .collect()
}

#[test]
fn a_deleted_or_partial_output_reimports() {
    let dir = project("sync-partial");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");

    std::fs::remove_dir_all(derived.join("a")).unwrap();
    let (ok, second, _) = sync(&dir);
    assert!(ok);
    assert_eq!(stems(&second, "imported"), ["a"]);
    assert_eq!(stems(&second, "skipped"), ["b"]);

    let meshes = derived.join("b/meshes");
    let victim = std::fs::read_dir(&meshes)
        .unwrap()
        .next()
        .expect("the import wrote a mesh")
        .unwrap()
        .path();
    std::fs::remove_file(victim).unwrap();
    let (ok, third, _) = sync(&dir);
    assert!(ok);
    assert_eq!(stems(&third, "imported"), ["b"]);
    assert_eq!(stems(&third, "skipped"), ["a"]);

    for stem in ["a", "b"] {
        assert_matches_hand_import(&dir, stem);
    }
}

#[test]
fn a_corrupt_record_is_refused_and_untouched() {
    let dir = project("sync-corrupt");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");

    std::fs::write(derived.join(".ludion-sync.json"), "{oops").unwrap();
    let (ok, json, stderr) = sync(&dir);
    assert!(!ok);
    assert!(stderr.contains("L1245"), "{stderr}");
    assert!(stderr.contains(".ludion-sync.json"), "{stderr}");
    assert_eq!(diagnostic_codes(&json), ["L1245"]);
    assert!(derived.join("a/model.prefab.yaml").is_file());
    assert!(derived.join("b/model.prefab.yaml").is_file());
}

#[test]
fn concurrent_syncs_both_succeed() {
    let dir = project("sync-concurrent");
    let lock = hold_lock(&dir.join("assets/derived"));
    // Both syncs are provably contending: each reports the wait before the lock is released.
    let mut children = [spawn_sync(&dir), spawn_sync(&dir)];
    let receivers = children.each_mut().map(stderr_lines);
    for rx in &receivers {
        wait_stderr(rx, WAITING, "both syncs to report the lock wait");
    }
    drop(lock);
    for (child, rx) in children.into_iter().zip(receivers) {
        let (ok, _, stderr) = finish(child, rx);
        assert!(ok, "{stderr}");
    }
    for stem in ["a", "b"] {
        assert_matches_hand_import(&dir, stem);
    }
    assert!(debris(&dir.join("assets/derived")).is_empty());
}

#[test]
fn a_lock_and_staging_dir_without_a_record_still_syncs() {
    let dir = project("sync-first-run-race");
    let derived = dir.join("assets/derived");
    std::fs::create_dir_all(derived.join(".sync-a")).unwrap();
    std::fs::write(derived.join(".ludion-sync.lock"), "").unwrap();
    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "imported"), ["a", "b"]);
}

#[test]
fn staging_debris_is_swept_silently() {
    let dir = project("sync-debris");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");

    for leftover in [".sync-a", ".old-b"] {
        std::fs::create_dir_all(derived.join(leftover)).unwrap();
        std::fs::write(derived.join(leftover).join("x"), "debris").unwrap();
    }
    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert!(stems(&json, "removed").is_empty());
    assert!(debris(&derived).is_empty());
}

/// Starts `ludion sync --json` without waiting for it.
fn spawn_sync(project: &Path) -> std::process::Child {
    ProcCommand::new(env!("CARGO_BIN_EXE_ludion"))
        .args(["sync", "--project", project.to_str().unwrap(), "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("failed to run the ludion binary")
}

/// Enough of a prefab for the sync to take the folder of kit `a` as its own.
const OUR_PREFAB: &str = "generated_from: \"../kits/a/export/a.gltf\"\n";

const PROVISIONAL: &str =
    r#"{"importer":"other","entries":{"a":{"source":"x","hash":"x","outputs":[]}}}"#;

/// Reads a child's stderr on a thread, forwarding each line; the channel closes when the child's
/// stderr does.
fn stderr_lines(child: &mut std::process::Child) -> Receiver<String> {
    let stderr = child.stderr.take().expect("sync stderr piped");
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// Consumes lines until one contains `needle`. Panics (with everything seen) after a 60 s hang guard
/// or when stderr closes first.
fn wait_stderr(rx: &Receiver<String>, needle: &str, label: &str) {
    let mut polls = 600;
    let mut seen = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) if line.contains(needle) => return,
            Ok(line) => seen.push(line),
            Err(RecvTimeoutError::Timeout) => {
                polls -= 1;
                assert!(polls > 0, "timed out waiting for {label}; saw: {seen:?}");
            }
            Err(RecvTimeoutError::Disconnected) => {
                panic!("stderr closed while waiting for {label}; saw: {seen:?}");
            }
        }
    }
}

/// Waits for the child, then returns its success, parsed stdout object and all stderr.
fn finish(
    mut child: std::process::Child,
    stderr: Receiver<String>,
) -> (bool, serde_json::Value, String) {
    let status = child.wait().unwrap();
    let mut stdout = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    let stderr = stderr.iter().collect::<Vec<_>>().join("\n");
    let json = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("stdout is not one JSON object ({e}): {stdout}\n{stderr}"));
    (status.success(), json, stderr)
}

/// Creates and exclusively locks `<derived>/.ludion-sync.lock`, as a running sync would.
fn hold_lock(derived: &Path) -> std::fs::File {
    std::fs::create_dir_all(derived).unwrap();
    let lock = std::fs::File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(derived.join(".ludion-sync.lock"))
        .unwrap();
    lock.lock().unwrap();
    lock
}

const WAITING: &str = "waiting for the lock on";

#[test]
fn a_sync_waits_for_a_first_sync_that_has_swapped_a_stem() {
    let dir = project("sync-waits-for-first");
    let derived = dir.join("assets/derived");
    std::fs::create_dir_all(derived.join("a")).unwrap();
    let lock = hold_lock(&derived);
    std::fs::write(derived.join("a/junk.txt"), "swapped in by the first sync").unwrap();
    std::fs::write(derived.join("a/model.prefab.yaml"), OUR_PREFAB).unwrap();

    let mut child = spawn_sync(&dir);
    let rx = stderr_lines(&mut child);
    wait_stderr(&rx, WAITING, "the sync to report the lock wait");
    assert!(
        child.try_wait().unwrap().is_none(),
        "the second sync exited instead of waiting for the lock"
    );

    std::fs::write(derived.join(".ludion-sync.json"), PROVISIONAL).unwrap();
    drop(lock);
    let (ok, json, stderr) = finish(child, rx);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "imported"), ["a", "b"]);
    for stem in ["a", "b"] {
        assert_matches_hand_import(&dir, stem);
    }
    assert!(!derived.join("a/junk.txt").exists());
}

/// True when a sync of `dir` was killed while still running, after its first stem was swapped in
/// and before its final record: the record is still the intent record (no entry has outputs) and a
/// stem directory exists.
fn kill_between_first_swap_and_final_record(dir: &Path) -> bool {
    let derived = dir.join("assets/derived");
    let mut child = spawn_sync(dir);
    let mut polls = 0;
    let running = loop {
        let swapped = derived.read_dir().is_ok_and(|read| {
            read.filter_map(Result::ok)
                .any(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        });
        let running = child.try_wait().unwrap().is_none();
        if swapped || polls > 60_000 || !running {
            break running;
        }
        polls += 1;
        std::thread::sleep(Duration::from_millis(1));
    };
    let _ = child.kill();
    let _ = child.wait();
    let stem = derived.read_dir().is_ok_and(|read| {
        read.filter_map(Result::ok)
            .any(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
    });
    let record = std::fs::read_to_string(derived.join(".ludion-sync.json"));
    assert!(
        !stem || record.is_ok(),
        "a stem was swapped in before any record existed"
    );
    let provisional = record
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|record| {
            record["entries"].as_object().is_some_and(|entries| {
                entries
                    .values()
                    .all(|entry| entry["outputs"].as_array().is_some_and(Vec::is_empty))
            })
        });
    running && provisional && stem
}

#[test]
fn a_killed_first_sync_leaves_a_record_and_the_next_sync_recovers() {
    // The kill is a race against a fast sync, so an attempt counts only when it provably landed
    // between the first swap and the final record; a miss retries on a fresh project.
    let dir = (0..5)
        .find_map(|attempt| {
            let dir = project(&format!("sync-killed-first-{attempt}"));
            for index in 0..48 {
                let export = dir.join(format!("kits/k{index:02}/export"));
                std::fs::create_dir_all(&export).unwrap();
                std::fs::copy(textured(), export.join(format!("k{index:02}.gltf"))).unwrap();
            }
            kill_between_first_swap_and_final_record(&dir).then_some(dir)
        })
        .expect("the kill never landed between the first swap and the final record");
    let derived = dir.join("assets/derived");

    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert!(!stderr.contains("L1245"), "{stderr}");
    assert_eq!(
        stems(&json, "imported").len() + stems(&json, "skipped").len(),
        50
    );
    assert!(debris(&derived).is_empty());
}

#[test]
fn an_intent_record_with_stems_and_debris_recovers() {
    let dir = project("sync-provisional");
    let derived = dir.join("assets/derived");
    for leftover in ["a", ".sync-b", "gone"] {
        std::fs::create_dir_all(derived.join(leftover)).unwrap();
    }
    std::fs::write(derived.join("a/junk.txt"), "x").unwrap();
    std::fs::write(derived.join("a/model.prefab.yaml"), OUR_PREFAB).unwrap();
    std::fs::write(derived.join(".sync-b/x"), "x").unwrap();
    std::fs::write(derived.join(".ludion-sync.lock"), "").unwrap();
    let entry = r#"{"source":"x","hash":"x","outputs":[]}"#;
    let intent =
        format!(r#"{{"importer":"other","entries":{{"a":{entry},"b":{entry},"gone":{entry}}}}}"#);
    std::fs::write(derived.join(".ludion-sync.json"), intent).unwrap();

    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "imported"), ["a", "b"]);
    assert_eq!(stems(&json, "removed"), ["gone"]);
    assert!(!derived.join("gone").exists());
    assert!(debris(&derived).is_empty());
    for stem in ["a", "b"] {
        assert_matches_hand_import(&dir, stem);
    }
}

#[test]
fn a_directory_no_record_names_survives_a_sync() {
    let dir = project("sync-hand-added");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    std::fs::create_dir_all(derived.join("sounds")).unwrap();
    std::fs::write(derived.join("sounds/x.ogg"), "x").unwrap();

    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert!(derived.join("sounds/x.ogg").is_file());
    assert!(stems(&json, "removed").is_empty(), "{json}");
}

#[test]
fn a_failed_import_keeps_its_stem_owned_until_the_source_goes() {
    let dir = project("sync-failed-then-deleted");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    std::fs::write(dir.join("kits/a/export/a.gltf"), "not a gltf").unwrap();
    let (ok, _, _) = sync(&dir);
    assert!(!ok);
    assert!(derived.join("a").exists(), "a failed import keeps the tree");

    std::fs::remove_dir_all(dir.join("kits/a")).unwrap();
    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "removed"), ["a"]);
    assert!(!derived.join("a").exists());
}

#[test]
fn json_is_printed_when_the_manifest_is_refused() {
    let dir = project("sync-json-manifest");
    std::fs::write(
        dir.join("ludion.toml"),
        "name = \"probe\"\ndefault_scene = \"scenes/main.yaml\"\n\n[[import]]\nfrom = \"kits/*/export/*.gltf\"\nto = \"assets/derived\"\n\n[[import]]\nfrom = \"kits/*/export/*.gltf\"\nto = \"assets/derived/inner\"\n",
    )
    .unwrap();
    let (ok, json, stderr) = sync(&dir);
    assert!(!ok);
    assert!(stderr.contains("L0023"), "{stderr}");
    assert_eq!(json["ok"], false);
    assert_eq!(diagnostic_codes(&json), ["L0023"]);
}

#[test]
fn a_failed_entry_keeps_its_diagnostic_objects_in_the_envelope() {
    let dir = project("sync-json-failed");
    std::fs::write(dir.join("kits/a/export/a.gltf"), "not a gltf").unwrap();
    let (ok, json, stderr) = sync(&dir);
    assert!(!ok);
    assert_eq!(json["ok"], false);
    assert_eq!(stems(&json, "imported"), ["b"]);
    let failed = json["failed"].as_array().unwrap();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["stem"], "a");
    let code = failed[0]["diagnostics"][0]["code"].as_str().unwrap();
    assert!(code.starts_with('L'), "{json}");
    assert!(stderr.contains(code), "{stderr}");
    assert!(
        diagnostic_codes(&json).contains(&code.to_string()),
        "{json}"
    );
}

/// A directory link `link` -> `target`; a junction on Windows, which needs no privilege.
fn link_dir(link: &Path, target: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    if std::os::windows::fs::symlink_dir(target, link).is_err() {
        let status = ProcCommand::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "could not create a junction");
    }
}

#[test]
fn a_symlink_under_a_source_directory_is_refused() {
    let dir = project("sync-symlink");
    link_dir(&dir.join("kits/a/export/loop"), &dir.join("kits/a"));

    let (ok, json, stderr) = sync(&dir);
    assert!(!ok);
    assert!(stderr.contains("L1245"), "{stderr}");
    assert!(stderr.contains("loop"), "{stderr}");
    assert_eq!(diagnostic_codes(&json), ["L1245"]);
    let derived = dir.join("assets/derived");
    assert!(!derived.exists() || collect_files(&derived) == [PathBuf::from(".ludion-sync.lock")]);
}

/// Copies the textured fixture in as kit `stem`.
fn add_kit(dir: &Path, stem: &str) {
    let export = dir.join("kits").join(stem).join("export");
    std::fs::create_dir_all(&export).unwrap();
    std::fs::copy(textured(), export.join(format!("{stem}.gltf"))).unwrap();
}

fn hand_made(folder: &Path) {
    std::fs::create_dir_all(folder.join("meshes")).unwrap();
    std::fs::write(folder.join("model.prefab.yaml"), "mine").unwrap();
    std::fs::write(folder.join("meshes/mine.mesh.yaml"), "also mine").unwrap();
}

#[track_caller]
fn assert_hand_made(folder: &Path) {
    let read = |rel: &str| std::fs::read_to_string(folder.join(rel)).unwrap_or_default();
    assert_eq!(read("model.prefab.yaml"), "mine");
    assert_eq!(read("meshes/mine.mesh.yaml"), "also mine");
    assert_eq!(collect_files(folder).len(), 2);
}

#[track_caller]
fn assert_refused_kit(dir: &Path, stem: &str) {
    let (ok, json, stderr) = sync(dir);
    assert!(!ok, "{stderr}");
    let failed = json["failed"].as_array().unwrap();
    assert_eq!(failed.len(), 1, "{json}");
    assert_eq!(failed[0]["stem"], stem);
    assert_eq!(failed[0]["diagnostics"][0]["code"], "L1245");
    assert!(
        stderr.contains(&format!("assets/derived/{stem}")),
        "{stderr}"
    );
}

#[test]
fn a_hand_made_folder_at_a_new_kit_survives_every_sync() {
    let dir = project("sync-foreign-kit");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    hand_made(&derived.join("crate"));
    add_kit(&dir, "crate");

    for _ in 0..2 {
        assert_refused_kit(&dir, "crate");
        assert_hand_made(&derived.join("crate"));
    }

    std::fs::rename(dir.join("kits/crate"), dir.join("kits/barrel")).unwrap();
    std::fs::rename(
        dir.join("kits/barrel/export/crate.gltf"),
        dir.join("kits/barrel/export/barrel.gltf"),
    )
    .unwrap();
    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "imported"), ["barrel"]);
    assert!(stems(&json, "removed").is_empty(), "{json}");
    assert_hand_made(&derived.join("crate"));
    assert_matches_hand_import(&dir, "barrel");
}

#[test]
fn a_folder_made_after_a_failed_import_is_not_taken_over() {
    let dir = project("sync-failed-then-hand");
    let derived = dir.join("assets/derived");
    add_kit(&dir, "crate");
    let gltf = dir.join("kits/crate/export/crate.gltf");
    std::fs::write(&gltf, "not a gltf").unwrap();
    let (ok, _, _) = sync(&dir);
    assert!(!ok);
    assert!(!derived.join("crate").exists());

    hand_made(&derived.join("crate"));
    std::fs::copy(textured(), &gltf).unwrap();
    assert_refused_kit(&dir, "crate");
    assert_hand_made(&derived.join("crate"));
}

/// Permissions that stop a removal; `None` where they do not (as root).
#[cfg(unix)]
fn lock_folder(folder: &Path) -> Option<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    let probe = folder.join("probe");
    if std::fs::write(&probe, "").is_ok() {
        std::fs::remove_file(probe).unwrap();
        unlock_folder(folder);
        return None;
    }
    Some(())
}

#[cfg(unix)]
fn unlock_folder(folder: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_vanished_kit_that_cannot_be_removed_is_retried() {
    let dir = project("sync-stuck-removal");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    std::fs::remove_dir_all(dir.join("kits/a")).unwrap();
    let meshes = derived.join("a/meshes");
    if lock_folder(&meshes).is_none() {
        return;
    }

    let (ok, _, _) = sync(&dir);
    unlock_folder(&meshes);
    assert!(!ok);
    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "removed"), ["a"]);
    assert!(!derived.join("a").exists());
}

#[test]
fn a_kit_renamed_only_in_case_keeps_a_complete_tree() {
    let dir = project("sync-case-rename");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    let export = dir.join("kits/a/export");
    std::fs::rename(export.join("a.gltf"), export.join("tmp")).unwrap();
    std::fs::rename(export.join("tmp"), export.join("A.gltf")).unwrap();

    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "imported"), ["A"]);
    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "skipped"), ["A", "b"]);
    assert!(dir.join("assets/derived/A/model.prefab.yaml").is_file());
}

#[test]
fn a_record_key_that_leaves_the_tree_refuses_the_whole_record() {
    let dir = project("sync-record-escape");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    let record_path = derived.join(".ludion-sync.json");
    let good = std::fs::read_to_string(&record_path).unwrap();
    let absolute = dir.join("abs");
    for (key, decoy) in [
        ("../../outside", dir.join("outside")),
        ("a/b", derived.join("a/b")),
        ("../keep", dir.join("assets/keep")),
        (absolute.to_str().unwrap(), absolute.clone()),
    ] {
        hand_made(&decoy);
        let mut record: serde_json::Value = serde_json::from_str(&good).unwrap();
        record["entries"][key] = serde_json::json!({"source":"x","hash":"x","outputs":[]});
        std::fs::write(&record_path, record.to_string()).unwrap();

        let (ok, json, stderr) = sync(&dir);
        assert!(!ok, "{key}: {stderr}");
        assert_eq!(diagnostic_codes(&json), ["L1245"], "{key}");
        assert_hand_made(&decoy);
        std::fs::remove_dir_all(&decoy).unwrap();
    }
}

/// A project synced with kits `a`, `b` and `crate`, whose record and tree then name kit `a`
/// `crate.`, as after its source was `crate..gltf`. `None` where the disk cannot hold that folder
/// beside `crate`.
fn synced_with_a_trailing_dot_key(name: &str) -> Option<Scratch> {
    let dir = project(name);
    add_kit(&dir, "crate");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    std::fs::rename(derived.join("a"), derived.join("crate.")).ok()?;
    let listed: Vec<_> = std::fs::read_dir(&derived)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    if !listed.iter().any(|name| name == "crate.") {
        return None;
    }
    let mut record = record(&dir);
    let entry = record["entries"].as_object_mut().unwrap().remove("a");
    record["entries"]["crate."] = entry.unwrap();
    std::fs::write(derived.join(".ludion-sync.json"), record.to_string()).unwrap();
    Some(dir)
}

#[test]
fn an_old_key_ending_in_a_dot_goes_with_its_folder_and_spares_its_neighbour() {
    for folder_gone in [false, true] {
        let Some(dir) = synced_with_a_trailing_dot_key(&format!("sync-dot-key-{folder_gone}"))
        else {
            return;
        };
        let derived = dir.join("assets/derived");
        if folder_gone {
            std::fs::remove_dir_all(derived.join("crate.")).unwrap();
        }
        let neighbour = collect_files(&derived.join("crate"));

        let (ok, json, stderr) = sync(&dir);
        assert!(ok, "{folder_gone}: {stderr}");
        assert_eq!(stems(&json, "removed"), ["crate."]);
        assert_eq!(stems(&json, "imported"), ["a"]);
        assert_eq!(stems(&json, "skipped"), ["b", "crate"]);
        assert!(!derived.join("crate.").exists());
        assert_eq!(collect_files(&derived.join("crate")), neighbour);
        assert!(record(&dir)["entries"].get("crate.").is_none());
    }
}

#[test]
fn a_reserved_device_name_is_refused_as_a_source_and_removable_as_a_record_key() {
    let dir = project("sync-reserved");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    let export = dir.join("kits/a/export");
    // Windows cannot create the file at all.
    if std::fs::rename(export.join("a.gltf"), export.join("aux.gltf")).is_err() {
        return;
    }
    let (ok, json, stderr) = sync(&dir);
    assert!(!ok);
    assert_eq!(diagnostic_codes(&json), ["L1245"]);
    assert!(stderr.contains("rename the source"), "{stderr}");

    let record_path = derived.join(".ludion-sync.json");
    let mut record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    record["entries"]["aux"] = serde_json::json!({"source":"x","hash":"x","outputs":[]});
    std::fs::write(&record_path, record.to_string()).unwrap();
    std::fs::create_dir(derived.join("aux")).unwrap();
    std::fs::rename(export.join("aux.gltf"), export.join("a.gltf")).unwrap();
    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "removed"), ["aux"]);
}

#[test]
fn a_link_at_a_new_kit_is_refused() {
    let dir = project("sync-link-kit");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    hand_made(&dir.join("elsewhere"));
    link_dir(&derived.join("crate"), &dir.join("elsewhere"));
    add_kit(&dir, "crate");

    for _ in 0..2 {
        assert_refused_kit(&dir, "crate");
        assert_hand_made(&dir.join("elsewhere"));
        assert!(
            derived
                .join("crate")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
    }
}

#[test]
fn a_linked_to_or_store_is_refused_before_anything_is_created() {
    for (name, link) in [
        ("sync-linked-to", "assets/derived"),
        ("sync-linked-to-parent", "assets"),
        ("sync-linked-store", ".ludion/cooked"),
        ("sync-linked-store-target", ".ludion/cooked/desktop"),
    ] {
        let dir = project(name);
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let link = dir.join(link);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        link_dir(&link, &elsewhere);

        let (ok, json, stderr) = sync(&dir);
        assert!(!ok, "{name}: {stderr}");
        assert_eq!(diagnostic_codes(&json), ["L1245"], "{name}");
        assert_eq!(
            std::fs::read_dir(&elsewhere).unwrap().count(),
            0,
            "{name}: something was created behind the link"
        );
        assert!(!dir.join("assets/derived/a").exists(), "{name}");
    }
}

fn record(dir: &Path) -> serde_json::Value {
    let path = dir.join("assets/derived/.ludion-sync.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Gives `stem` an entry that names no file, as a failed or unfinished import leaves it.
fn record_without_outputs(dir: &Path, stem: &str) {
    let mut record = record(dir);
    record["entries"][stem] = serde_json::json!({"source":"x","hash":"x","outputs":[]});
    let path = dir.join("assets/derived/.ludion-sync.json");
    std::fs::write(path, record.to_string()).unwrap();
}

#[test]
fn an_entry_without_outputs_does_not_claim_a_hand_made_folder() {
    let dir = project("sync-empty-entry");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    add_kit(&dir, "crate");
    record_without_outputs(&dir, "crate");
    record_without_outputs(&dir, "ghost");
    hand_made(&derived.join("crate"));
    hand_made(&derived.join("ghost"));

    for _ in 0..2 {
        assert_refused_kit(&dir, "crate");
        assert_hand_made(&derived.join("crate"));
        assert_hand_made(&derived.join("ghost"));
    }
    assert!(record(&dir)["entries"].get("crate").is_none());
    assert!(record(&dir)["entries"].get("ghost").is_none());

    std::fs::rename(dir.join("kits/crate"), dir.join("kits/barrel")).unwrap();
    std::fs::rename(
        dir.join("kits/barrel/export/crate.gltf"),
        dir.join("kits/barrel/export/barrel.gltf"),
    )
    .unwrap();
    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert!(stems(&json, "removed").is_empty(), "{json}");
    assert_hand_made(&derived.join("crate"));
}

#[test]
fn an_entry_without_outputs_still_claims_the_tree_the_sync_made() {
    let dir = project("sync-killed-after-swap");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    record_without_outputs(&dir, "a");
    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "imported"), ["a"]);

    let gltf = dir.join("kits/a/export/a.gltf");
    std::fs::write(&gltf, "not a gltf").unwrap();
    for _ in 0..2 {
        let (ok, _, _) = sync(&dir);
        assert!(!ok);
    }
    std::fs::copy(textured(), &gltf).unwrap();
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_matches_hand_import(&dir, "a");
}

#[cfg(unix)]
#[test]
fn an_unreadable_prefab_is_refused_for_that_run_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = project("sync-unreadable-prefab");
    let derived = dir.join("assets/derived");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    record_without_outputs(&dir, "a");
    let prefab = derived.join("a/model.prefab.yaml");
    let mode = |mode| {
        std::fs::set_permissions(&prefab, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o000);
    if std::fs::read(&prefab).is_ok() {
        return;
    }
    assert_refused_kit(&dir, "a");
    std::fs::rename(dir.join("kits/a"), dir.join("away")).unwrap();
    let (ok, _, stderr) = sync(&dir);
    assert!(!ok, "{stderr}");
    assert!(prefab.exists());
    assert!(record(&dir)["entries"].get("a").is_some());

    mode(0o644);
    std::fs::rename(dir.join("away"), dir.join("kits/a")).unwrap();
    let (ok, json, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    assert_eq!(stems(&json, "imported"), ["a"]);
}

/// Replaces the synced folder of `a` with a link to a folder holding a copy of its tree.
fn link_over_synced_kit(dir: &Path) -> PathBuf {
    let dest = dir.join("assets/derived/a");
    let target = dir.join("elsewhere");
    std::fs::rename(&dest, &target).unwrap();
    std::fs::write(target.join("mine.txt"), "mine").unwrap();
    link_dir(&dest, &target);
    target
}

#[track_caller]
fn assert_link_untouched(dir: &Path, target: &Path, files: usize) {
    let dest = dir.join("assets/derived/a");
    assert!(dest.symlink_metadata().unwrap().is_symlink());
    assert_eq!(collect_files(target).len(), files);
    assert_eq!(
        std::fs::read_to_string(target.join("mine.txt")).unwrap(),
        "mine"
    );
}

#[test]
fn a_link_over_a_synced_kit_is_refused() {
    let dir = project("sync-link-over-kit");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    let target = link_over_synced_kit(&dir);
    let files = collect_files(&target).len();
    std::fs::write(dir.join("kits/a/export/more.txt"), "changed").unwrap();

    for _ in 0..2 {
        assert_refused_kit(&dir, "a");
        assert_link_untouched(&dir, &target, files);
    }
}

#[test]
fn a_link_over_a_vanished_kit_is_left_alone() {
    let dir = project("sync-link-over-vanished");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    let target = link_over_synced_kit(&dir);
    let files = collect_files(&target).len();
    std::fs::remove_dir_all(dir.join("kits/a")).unwrap();

    for _ in 0..2 {
        let (ok, json, stderr) = sync(&dir);
        assert!(ok, "{stderr}");
        assert!(stems(&json, "removed").is_empty(), "{json}");
        assert_link_untouched(&dir, &target, files);
    }
    assert!(record(&dir)["entries"].get("a").is_none());
}

/// Where the disk drops a trailing dot or space, `crate.` is the folder `crate`: refused. Elsewhere
/// nothing stands at the key, and its entry just leaves the record.
#[test]
fn a_key_ending_in_a_dot_or_a_space_never_takes_its_neighbour() {
    let dir = project("sync-trailing");
    add_kit(&dir, "crate");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    let crate_dir = dir.join("assets/derived/crate");
    let files = collect_files(&crate_dir).len();
    let record_path = dir.join("assets/derived/.ludion-sync.json");
    let good = std::fs::read_to_string(&record_path).unwrap();
    for key in ["crate.", "crate "] {
        let mut record: serde_json::Value = serde_json::from_str(&good).unwrap();
        record["entries"][key] = serde_json::json!({"source":"x","hash":"x","outputs":["x"]});
        std::fs::write(&record_path, record.to_string()).unwrap();
        let aliased = dir.join("assets/derived").join(key).exists();
        let (ok, json, stderr) = sync(&dir);
        if aliased {
            assert!(!ok, "{key}: {stderr}");
            assert_eq!(diagnostic_codes(&json), ["L1245"], "{key}");
            assert!(stderr.contains("by hand"), "{key}: {stderr}");
        } else {
            assert!(ok, "{key}: {stderr}");
            assert_eq!(stems(&json, "removed"), [key]);
        }
        assert_eq!(collect_files(&crate_dir).len(), files, "{key}");
    }
}

#[test]
fn a_source_name_ending_in_a_dot_or_a_space_is_refused() {
    for stem in ["crate.", "crate "] {
        let dir = project("sync-trailing-source");
        let export = dir.join("kits/a/export");
        std::fs::rename(export.join("a.gltf"), export.join(format!("{stem}.gltf"))).unwrap();
        let (ok, json, stderr) = sync(&dir);
        assert!(!ok, "{stem}: {stderr}");
        assert_eq!(diagnostic_codes(&json), ["L1245"], "{stem}");
        assert!(stderr.contains("rename the source"), "{stderr}");
    }
}

/// One kit the importer cannot read is that kit's failure: the other is imported and recorded.
#[test]
fn one_bad_kit_does_not_take_the_others_down() {
    let dir = project("bad-kit");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/import-node-clips/scene.gltf");
    let mut document: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
    document["animations"][0]["channels"][0]["target"]["node"] = 999.into();
    std::fs::write(
        dir.join("kits/a/export/a.gltf"),
        serde_json::to_vec(&document).unwrap(),
    )
    .unwrap();

    let output = run_ludion(&["sync", "--project", dir.to_str().unwrap(), "--json"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let derived = dir.join("assets/derived");
    let leftovers: Vec<String> = std::fs::read_dir(&derived)
        .into_iter()
        .flatten()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".sync-"))
        .collect();
    let record = std::fs::read_to_string(derived.join(".ludion-sync.json")).unwrap_or_default();
    let json: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
        panic!(
            "stdout is not one JSON object ({e}), exit {:?}\nstderr: {stderr}\nrecord: {record}\n\
             staging left: {leftovers:?}",
            output.status.code()
        )
    });
    assert!(!output.status.success(), "{stdout}");
    assert_eq!(stems(&json, "imported"), ["b"], "{stdout}");
    assert_eq!(json["failed"][0]["stem"], "a", "{stdout}");
    assert!(
        json["failed"][0]["diagnostics"]
            .to_string()
            .contains("kits/a/export/a.gltf"),
        "the source file is not named: {stdout}"
    );
    assert!(derived.join("b/model.prefab.yaml").exists());
    assert!(record.contains("meshes/"), "`b` is not recorded: {record}");
    assert!(leftovers.is_empty(), "{leftovers:?}");

    let (ok, json, stderr) = sync(&dir);
    assert!(!ok, "{stderr}");
    assert_eq!(json["failed"][0]["stem"], "a", "tried again: {json}");
    assert_eq!(stems(&json, "skipped"), ["b"], "{json}");
}

/// A source that stops importing leaves the tree its last good import made.
#[test]
fn a_damaged_source_leaves_its_old_output() {
    let dir = project("damaged-after-good");
    let (ok, _, stderr) = sync(&dir);
    assert!(ok, "{stderr}");
    let tree = dir.join("assets/derived/a");
    let prefab = std::fs::read(tree.join("model.prefab.yaml")).unwrap();
    std::fs::write(dir.join("kits/a/export/a.gltf"), "{").unwrap();
    let (ok, json, stderr) = sync(&dir);
    assert!(!ok, "{stderr}");
    assert_eq!(json["failed"][0]["stem"], "a", "{json}");
    assert_eq!(
        std::fs::read(tree.join("model.prefab.yaml")).unwrap(),
        prefab
    );
}
