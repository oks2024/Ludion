# Ludion fuzz targets

Coverage-guided fuzzing of the engine's parsers, quarantined from the workspace's stable pin
(`Plan/phase-9-hardening.md` decision 3 / Wave 3). This crate lives **outside** the workspace
(`members = ["crates/*", "games/*"]` excludes a root `fuzz/`; the empty `[workspace]` table in
`Cargo.toml` detaches it), with its own nightly toolchain in `rust-toolchain.toml`
(the channel is pinned there for reproducibility, the only copy). Fuzz targets ship nothing, produce no
goldens/hashes, and run only in a scheduled bounded CI job, so the two toolchains never meet.

## The targets

Each is a thin `fuzz_targets/*.rs` wrapper over a shared body in `src/lib.rs` (`ludion_fuzz::*`),
so the coverage-guided path and the fallback driver run identical code.

| target                  | entry point fuzzed                                   | property |
|-------------------------|------------------------------------------------------|----------|
| `scene_parse`           | `ludion_scene::parse` (strict-subset YAML)           | never panics on arbitrary input |
| `protocol_envelope`     | `ludion_protocol::Request::from_json` (envelope + `Command` decode) | never panics; `Ok`/`L3xxx` only |
| `frame_header`          | `ludion_protocol::frame::FrameHeader::decode` (36-byte LFR1) | never panics; `Ok`/`L3004` only |
| `replay_reader`         | `ludion_protocol::replay::ReplayReader` (`new`/`records`/`seek`, LRP1) | never panics; probes in-the-clear `len` + zstd decompression bombs |
| `canonical_idempotence` | `ludion_scene::emit` ∘ `parse` (with a test registry of `f32`/`f64` components) | `emit(parse(emit(s))) == emit(s)`; canonical output always re-parses, and every field of the scene reads back (an `f32` value as the same `f32`, an `f64` value bit for bit) |
| `kind_roundtrip`        | every `ludion_scene::KINDS` checker, plus each kind's `check_*`/`emit_*` pair (prefabs with the built-in registry) | never panics; canonical output re-checks as the same document, up to the sorting its writer does, and re-emits byte-identical; a `KINDS` row with no fuzz arm fails on the first input |
| `png_decode`            | `ludion_assets::decode_png`                          | never panics; an `Ok` image is `width × height` RGBA8 |
| `wav_decode`            | `ludion_assets::decode_wav`                          | never panics |
| `restore_snapshot`      | `Command::EngineRestore` on a fresh `Engine` (project root: a temporary folder that holds only `fixtures/ground.mesh.yaml`) | never panics, no system panics; the snapshot of a restored state restores into a second engine with the same `WorldHash` and the same snapshot, then and ten ticks later. Both engines failing alike passes, unless a system panicked |
| `gltf_import`           | `ludion_import::import` (`ExternalFiles::Refused`), without levels and with generated ones | never panics; touches no file; no level is empty unless its base is |
| `font_bake`             | `ludion_font::bake::bake` (an SDF and a bitmap source over the bytes) | never panics; `Err` is fine |
| `ogg_stream`            | the music reader of `ludion-audio` (compiled by path), page checksums repaired, 200 packets | never panics |
| `ktx2_read`             | `ludion_assets::cooked::{read_ktx2, read_probe_cube}` | never panics; an image or cube it takes has whole levels |
| `cube_lut`              | `ludion_assets::cube::parse_cube`                    | never panics; a table it takes is complete |
| `viewer_frame`          | the frame decoder of `ludion-window` (compiled by path): an LFR1 header and a QOI, LZ4 or raw payload | never panics; a decoded frame is `width × height` RGBA8 |
| `commands`              | `Engine::execute` on up to 20 `Command`s, one JSON object a line, in a scratch project; GPU, file-writing and engine-ending commands are left out by name | never panics, no system panics; writes no file |
| `run_save`              | a damaged `save/suspend.json`, met by an engine on a scratch project: boot, resume or discard, ten ticks, suspend | never panics, no system panics; a refusal has a kind and a reason; an accepted world holds the file's entities, components and values, and captures and restores with the same hash; a file that was asked for and not loaded is still in the save folder after the next write; the write leaves a new file under the same name, which a second boot offers (a quarter of the inputs); nothing outside that folder changes |
| `checkpoint_file`       | the same of `save/checkpoint.json` or a named checkpoint file: boot, load or discard, ten ticks, write | the same as `run_save` |
| `player_files`          | a damaged profile, settings or key bindings file, named by the input's first line: boot, change a value, save | never panics; a file that did not load whole, or does not match its checksum, is still in the save folder after the save; one that did, and left no backup, keeps its keys; the save writes a new file, which loads with the changed value at a second boot (a quarter of the inputs); nothing outside that folder changes |

Seed corpora are under `corpus/<target>/` (real scene files, valid envelope JSON, hand-built valid
LFR1 headers, the committed `games/breakout/run.lrp` and a recording that restores checkpoints, one
document per checked kind, a scene with every top-level key, small PNG/WAV/glTF files (among them
animated, skinned and refused ones), the committed Silkscreen face and its truncations, three real engine
snapshots, small Ogg, KTX2, `.cube` and frame files, command lists, and the files an engine writes for a player). Minimized crash reproducers, when found, are
committed under `findings/<target>/`.

## Running (coverage-guided — libFuzzer)

```
rustup toolchain install <channel from fuzz/rust-toolchain.toml> --component rust-src
cargo install cargo-fuzz
# rustup selects the pinned nightly by itself from inside fuzz/:
cd fuzz && cargo fuzz run scene_parse -- -max_total_time=300
```

The scheduled CI job (`ci/scripts/fuzz.{ps1,sh}`, run nightly by the private TeamCity configs) runs every target `cargo fuzz list` prints with a time budget.

`scripts/check.mjs` (run by CI on demand) lints this crate and runs its unit tests, among them a short run of every target (2,000 inputs of fixed seeds, fewer for the slow ones; a failing input stays at `fuzz/target/debug/fuzz-inputs/<target>.bin`, or `<target>-<n>.bin` for a target run on several threads) on the stable pin: `cargo clippy` and `cargo test --lib` with `--manifest-path fuzz/Cargo.toml --locked`, run from the repository root so the root's toolchain applies (`scripts/check.mjs` `fuzz-fmt`, `fuzz-clippy` and `fuzz-test`, the `fuzz` steps in `ci.yml`); never `cd fuzz` for it.

### Windows note (why the fallback driver exists)

On `x86_64-pc-windows-msvc`, libFuzzer needs the AddressSanitizer runtime, and the runtime must
match rustc's bundled LLVM. A rustc whose LLVM is newer than the installed MSVC
`clang_rt.asan_dynamic-x86_64.dll` (for example LLVM 22.x against MSVC 14.37's clang ~16) is an ABI
mismatch that aborts at process start with `STATUS_DLL_INIT_FAILED`. `--sanitizer none` is not an
escape: on COFF the SanitizerCoverage section symbols (`__start___sancov_pcs` / `__stop___sancov_pcs`) are provided
by the sanitizer runtime, so the link fails without one. Coverage-guided fuzzing therefore runs on
the Linux/macOS CI agent (matching runtime) or a Windows agent with an LLVM-22 `clang_rt` on `PATH`.

## Running (fallback — deterministic mutation driver)

So the targets **execute** on any host regardless of the sanitizer situation, `src/bin/mutation_driver.rs`
runs every `ludion_fuzz::TARGETS` body over seeded byte-mutations of the committed corpus,
catching panics and writing reproducers to `findings/<target>/`. It has **no coverage feedback** —
it is an execution/smoke proof, not a replacement for coverage-guided fuzzing. A target named after the
count runs alone, with the same mutations, so each can have its own process; a third argument names
another folder for the findings.

```
cargo build --release --bin mutation_driver
./target/release/mutation_driver 5000000   # iterations per target (default 2_000_000)
./target/release/mutation_driver 2000 gltf_import <folder>   # one target, findings in <folder>
```

## The inputs of the deterministic runs

The driver and the short run draw the same inputs from `src/mutate.rs`: byte mutations of the seeds,
taken in name order. For the targets with JSON seeds (`restore_snapshot`, `gltf_import`, `commands`)
every second round changes values inside the parsed document instead, so that more inputs get past the
first parse. For `player_files`, whose seeds are read line by line, every second round changes lines
instead.

The save targets repair seven inputs in eight before they plant them, since a committed seed goes stale
with the next component change and a damaged file would otherwise stop at its checksum: the running
build's stamp goes in and the checksums are dropped. One of those in four names another build of the
game instead, so that the load which migrates is run too. After such a change the seeds can be written again
with `cargo test --manifest-path fuzz/Cargo.toml --lib --locked write_the_save_seeds -- --ignored`.
They leave physics out of their game: they compare a loaded world with the saved one as JSON, and a
changed `Collider` number comes back spelled as the `f32` it loads as. The physics block is fuzzed
by `restore_snapshot`, whose `physics.json` and `shapes.json` seeds hold one.

`shapes.json` has bodies that slide on a mesh, a heightfield, a hull and a compound, so its physics block
holds the contact caches of each. The mesh is read again on the first tick after a restore, so the target's
engines root at `<temp dir>/ludion-fuzz-restore`, which holds `fixtures/ground.mesh.yaml` and nothing else.
After a change of the blob or of a component, write the seed again with
`cargo test --manifest-path fuzz/Cargo.toml --lib --locked write_the_shapes_seed -- --ignored`.

## When a finding appears

Minimize it (`cargo fuzz tmin <target> <artifact>`), commit the minimized input under
`findings/<target>/`, and — per the plan — land it as a plain `#[test]` regression in the *owning
crate* so the pinned stable CI runs the regression without needing nightly.
