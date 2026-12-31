---
description: Test failures caused by the machine, not the suite — how to tell them from a flaky test
---

# Test failures that are the box

**Scope:** anyone reading a red `node scripts/check.mjs` or nextest run whose failure moves between
runs. A flaky test is a P0 bug, so rule the machine out first. Harness detail is
`ludion devdocs ludion-testkit`; budget files are `ludion devdocs budget-files`.

## Gotchas

### `os error 1224` on a PNG write — a held file mapping

Any test that rewrites an image under `target/tmp/` can fail with *"the requested operation cannot
be performed on a file with a user-mapped section open"* when another process holds that PNG mapped.

- **Signature:** an I/O error, never an assertion, and the victim rotates between runs — which is
  what makes it read as a flaky test.
- **Incident (2026-09-18):** the confirmed cause was an image left open in the Windows Photos app. A
  viewer maps the file it displays, so one open golden or render output is enough; a thumbnail COM
  surrogate or a search indexer over the build tree does the same.
- **Mitigation:** close the viewer; delete `target/tmp` before a full run; keep the build tree out
  of any indexer or thumbnail preview. If `rustc` itself dies with `STATUS_ACCESS_VIOLATION`, delete
  `target/debug/incremental` too.
- **`no GPU adapter (L2003) on a lane that requires one (LUDION_REQUIRE_GPU=1)`:** a panic, not a flake — the box lost its adapter (driver update, no GPU session). Fix the box; unset the variable only on a GPU-less machine.
- **PNG writes cannot hit 1224:** engine and testkit PNG writes land on a fresh temp sibling and
  rename over the target. A viewer holding the target can still fail the rename (`os error 5`);
  the mitigation above stands.
- **Scratch piles up in the real temp dir:** many tests never remove their pid-suffixed `ludion-*`
  dirs, and none survive a kill. The `check.mjs` test lanes (`test`, `doctest`, `fps-gate`,
  `tauri-test`, the ignored tiers) point `TEMP`/`TMP`/`TMPDIR` at one bounded
  `<temp>/ludion-check-<8 hex of the checkout path>`: wiped at the start of a run, removed at the
  end when those steps all passed, kept for diagnosis otherwise. It is outside `target/` on purpose:
  ludion-cli's `docs.rs` tests need scratch outside any checkout. A targeted `cargo test` still
  writes `ludion-*` dirs to the real temp dir; delete them when no test runs.
- **macOS audio's first device lookup in a process is slow when `target/debug/deps` holds a huge file
  count:** `HALSystem::InitializeShell` -> `CFBundleGetMainBundle` lists the executable's directory
  (about 10 us per entry), once per process; later opens in the same process take about 50 ms. Measured at
  about 4 s with ~366k files, and nextest's parallel processes each pay it. It slows
  the host's first sound and the device open, and an `Embedded::stop` during it spends up to
  `AUDIO_STOP_GRACE` waiting, but cannot fail on it. The renderer's first device lookup pays the
  same scan (`request_adapter` -> `MTLCopyAllDevices` -> bundle lookup), and under load it can cross
  a wire client's timeouts as `L3009` on GPU tests. The lookup grows linearly, about 2 ms per 1000
  entries per process (0 entries 6 ms, 120k entries 249 ms; measured with `MTLCopyAllDevices`).
  Names pile up because rustc names its objects with a new suffix on every run and hard-links reused
  ones under the new name, so many names share one inode and no age tells live from dead. Cargo never
  prunes them, and macOS's default `split-debuginfo = "unpacked"` leaves a loose `.o` per codegen unit
  there. `split-debuginfo = "packed"` would stop that but triples the incremental rebuild (dsymutil),
  so it is not set. Instead, before each test execution (`check.mjs` builds first with `test-build` and
  `vigil-test-build`, then prunes, then runs; `fps-gate` prunes too), a directory past
  `LUDION_DEPS_WARN_FILES` (default 40000) is pruned under cargo's own lock on `target/<profile>`
  (`.cargo-lock`, so no rustc runs meanwhile): `nm -ap` over every executable and dylib in `deps` lists
  the objects they name (OSO entries), and every other `.o` is deleted. No line numbers are lost for a
  binary in `deps`, because its own objects stay; one copied out of `deps` can lose them after a relink.
  If the lock stays busy the prune does nothing and warns, so the run is slow but correct. It prints one
  line per pruned profile. `cargo clean` remains the manual tool. `ludion-audio`'s own
  sink-lifecycle tests run on a fake output and so never pay it.
- **Incremental caches fill the disk:** cargo never removes `target/<profile>/incremental`. Once a
  run, after the first test build, `check.mjs` removes this checkout's folders older than 3 days, then
  the oldest until those left are under 40 GB (`LUDION_INCREMENTAL_MAX_GB`), and warns under 30 GB
  free. `LUDION_INCREMENTAL_PRUNE=off` only lists them (one line at the summary, the list in
  `incremental-prune.log` beside the step logs); a value other than `on` or `off` is reported and taken
  as `off`. By hand:
  `node scripts/deps-prune.mjs --incremental target` lists (`--list` says the same) and `--remove`
  removes; the variable plays no part there.
  It only removes `<target>/<profile>/incremental/<crate>-<hash>`, and keeps the newest folder of each
  crate and any changed in the last 10 minutes, so more than the limit can stay (it says so). It runs
  under cargo's lock, the one the `deps` prune takes, with one wait of at most 2 minutes; a busy or
  lost lock removes nothing further. It leaves alone a target outside the checkout (`CARGO_TARGET_DIR`)
  or of a checkout nested in it, anything reached or held through a link or junction, a profile
  without `.cargo-lock`, and on Windows a folder with an open file. A folder is renamed `.pruned-*`
  before it is deleted; a later run removes what is left of one. Other targets (fuzz, editor host)
  are not pruned.
- **A GPU test that ABORTs with `0xc0000409` (os error 1282) and prints nothing** is usually the NVIDIA
  driver killing the process after a TDR, not a Rust panic. Confirm in the Application event log:
  `Get-WinEvent -FilterHashtable @{LogName='Application'; StartTime=(Get-Date).AddHours(-1)} | ? { $_.Message -match 'TDR has been detected' }`
  names the exe. Concurrent test processes time-slice the card, so one long packet passes the 2 s window.
  The fix is to bound the offending GPU packet (the GI bake submits in bounded boxes of probes), never to retry.
- An older diagnosis blamed `model_sheet.rs` under parallel nextest. It is suspect: same scratch
  directory, same signature.

## Verify

Re-run the one failing test alone after closing viewers and deleting `target/tmp`. A box failure
disappears; a real defect fails the same test the same way.
