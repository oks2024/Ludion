//! `ludion check-scene` on a scene with a `base:`: the base's entities count, a fault in the base is
//! named in its own file, and a missing base is `L1853`.

use std::path::PathBuf;
use std::process::{Command, Output};

const BASE: &str =
    "format: 1\nentities:\n  - name: eye\n    components:\n      Transform: {}\n      Camera: {}\n";
const DERIVED: &str = "format: 1\nbase: main.yaml\nentities:\n  - name: crate\n    components:\n      Transform: {}\n";

fn scratch(tag: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-check-base-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (file, text) in files {
        std::fs::write(dir.join(file), text).unwrap();
    }
    dir
}

fn check(dir: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ludion"))
        .arg("check-scene")
        .arg(dir.join("variant.yaml"))
        .args(args)
        .output()
        .expect("failed to run the ludion binary")
}

#[test]
fn a_valid_pair_checks_clean_and_counts_the_base_entities() {
    let dir = scratch("ok", &[("main.yaml", BASE), ("variant.yaml", DERIVED)]);
    let output = check(&dir, &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("OK (2 entities, 3 components)"), "{stdout}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_broken_base_is_named_in_its_own_file() {
    let broken = BASE.replace("Transform: {}", "Transform:\n        scal: 2.0");
    let dir = scratch(
        "broken",
        &[("main.yaml", &broken), ("variant.yaml", DERIVED)],
    );
    let output = check(&dir, &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("main.yaml"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_base_is_l1853() {
    let dir = scratch("missing", &[("variant.yaml", DERIVED)]);
    let output = check(&dir, &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("L1853"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}
