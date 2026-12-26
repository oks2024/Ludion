//! Deterministic random-mutation fuzz driver — the fallback path when libFuzzer's sanitizer
//! runtime is unavailable (Plan/phase-9-hardening.md decision 3: "fall back to a tiny fuzz/ crate
//! with a deterministic random-mutation driver so the targets at least execute").
//!
//! On this Windows host the coverage-guided `cargo fuzz run` path cannot start: rustc's bundled
//! LLVM (22.x) needs a matching `clang_rt.asan_dynamic` runtime, only an older MSVC one is
//! installed (ABI mismatch → `STATUS_DLL_INIT_FAILED`), and `--sanitizer none` fails to link on
//! COFF (SanitizerCoverage section symbols need a runtime). This driver runs the SAME harness
//! functions (`ludion_fuzz::*`) so the targets execute and findings surface now; the real
//! coverage-guided run is deferred to a Linux/macOS CI agent where the runtime matches.
//!
//! It is NOT a replacement for coverage-guided fuzzing — it has no coverage feedback, just seeded
//! mutation of the committed corpus ([`ludion_fuzz::Inputs`]). It is a smoke/execution proof, deterministic (fixed
//! seed) so a finding reproduces.
//!
//! Usage: `mutation_driver [iterations_per_target] [target] [output_folder]` (default 2_000_000,
//! every target, `fuzz/findings/`). A target alone gets the same mutations as in a run of all of
//! them, so each can have its own process: an abort then ends one target only. Any panic is caught,
//! the input written to `<output_folder>/<target>/`, and the run continues; a nonzero exit means at
//! least one finding.

use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;

fn main() {
    // Mutated commands never open a GPU device.
    // SAFETY: no other thread runs yet.
    unsafe { std::env::set_var("LUDION_FORBID_GPU", "1") };

    // Silence panic backtraces during the run — we catch and report ourselves.
    panic::set_hook(Box::new(|_| {}));

    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut args = std::env::args().skip(1);
    let iterations: u64 = args
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2_000_000);
    let only = args.next();
    let output = args
        .next()
        .map_or_else(|| root.join("findings"), PathBuf::from);
    if let Some(only) = &only
        && !ludion_fuzz::TARGETS.iter().any(|(name, _)| name == only)
    {
        eprintln!("no target named `{only}`");
        std::process::exit(2);
    }

    let mut findings = 0usize;
    for &(target, run) in ludion_fuzz::TARGETS {
        if only.as_ref().is_some_and(|only| only != target) {
            continue;
        }
        let mut inputs = ludion_fuzz::Inputs::new(target, &[]);
        let mut input = Vec::new();
        let mut hits = 0usize;
        let mut taken = 0u64;
        for _ in 0..iterations {
            inputs.next_into(&mut input);
            let result = panic::catch_unwind(AssertUnwindSafe(|| run(&input)));
            taken += u64::from(matches!(result, Ok(true)));
            if result.is_err() {
                hits += 1;
                findings += 1;
                let dir = output.join(target);
                let _ = std::fs::create_dir_all(&dir);
                let name = format!("panic-{:016x}.bin", fnv1a(&input));
                let path = dir.join(&name);
                let _ = std::fs::write(&path, &input);
                eprintln!(
                    "[{}] FINDING #{hits}: input {} bytes -> {}",
                    target,
                    input.len(),
                    path.display()
                );
                if hits >= 25 {
                    eprintln!("[{}] stopping after 25 findings", target);
                    break;
                }
            }
        }
        println!("{target:24} {iterations} execs, {taken} taken, {hits} finding(s)");
        let known = ludion_fuzz::known_finding_count();
        if target == "restore_snapshot" && known > 0 {
            println!("{target:24} refused for the open finding: {known}");
        }
    }

    let _ = panic::take_hook();
    if findings > 0 {
        eprintln!("TOTAL findings: {findings} (see {})", output.display());
        std::process::exit(1);
    }
    println!("no findings");
}

/// FNV-1a for stable finding filenames.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}
