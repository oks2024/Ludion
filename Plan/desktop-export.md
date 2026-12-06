# Plan: Desktop export — a Windows player beside its content

> Status: **W1–W2 mechanized (an external game's request 0033): `ludion export --target windows` writes the
> player, its content and the marker, embeds `[windows] icon`, and `--zip` archives the folder.**

## Problem

A game ships only as an iOS app (`Plan/ios-target.md`). On desktop, a player needs a checkout, a Rust
toolchain and `cargo run -- --scene …`, and the window host `ludion::launch` still wants a hand-written
`main` that finds content and a save folder. An external game's request 0033 asks for a folder a playtester can
unzip and double-click.

What the export must keep: the engine takes no platform code (nothing platform-shaped in `crates/`),
content stays a directory root (`LaunchRoots`), and the iOS export's content selection is the one
content rule.

## Decisions

1. **Content ships beside the exe.** `<out>/<name>.exe` and `<out>/content/`, laid out as the iOS
   bundle lays it: the default scene's directory, `ludion.toml`, every `[[import]]` tree, `[cook] roots`,
   the cooked **`desktop`** maps and the baked probes. The player resolves `content/` from its own path,
   so any working directory works. It canonicalizes the path first, so a symlinked exe finds its own
   `content/`, and strips a verbatim drive prefix (a UNC one stays).
2. **The save root is `%LOCALAPPDATA%/<name>`.** With `LOCALAPPDATA` unset, or the folder not
   creatable, it is `<temp>/<name>`, else the temp directory itself.
3. **No console.** The player is a `windows`-subsystem binary; its stdout and stderr go to
   `<save root>/player.log`, panics included.
4. **The `--out` and marker rules and the content selection are iOS's.** One shared writer; each target
   supplies only the files it owns (for Windows, `<name>.exe`) and its cooked target.
5. **The export owns the player.** It generates a Cargo project under
   `<target>/ludion-export/<name>-windows/`, rewritten every export; the game writes no `main` for it.
   The game's library exposes `pub fn game() -> EngineBuilder` (every `ludion new` scaffold does), and
   the player calls `ludion::launch` with the `window` feature alone.
6. **A game whose `ludion` dependency enables `wire` ships a player that listens on loopback
   `127.0.0.1:9411`**, as `launch` documents, with a stderr note naming that dependency: Cargo unifies
   features, so the player cannot turn it off for the game. A scaffold's dependency
   (`default-features = false`) ships with no listener.
7. **The player package and binary are built as `ludion-player`** and the binary is copied to
   `<name>.exe`: it shares the game's target directory, where a bin named `<name>` would overwrite
   the game's own, and Cargo refuses some manifest names (one starting with a digit). The player
   project stays per game. Known limit: two games sharing one target directory write the same
   binary; cargo's build lock serializes their builds and each export copies right after its own,
   but concurrent exports are not guarded.
8. **Windows code lives only in the template text** (`crates/ludion-cli/templates/windows/main.rs`),
   which `ludion-cli` embeds and never compiles. The host check reads `rustc -vV` at run time; a
   non-Windows host is refused (`L0022`).
9. **W1 refuses `--debug`, `--run` and `--replay` for Windows** (`L0024`): the export ships the player
   only.
10. **The player ships at `full` quality**; there is no `[windows] quality` key.
11. **The icon is a `.res` written in pure Rust** (`export/icon.rs`) from `[windows] icon`, and the
    generated `build.rs` hands it to MSVC's `link.exe` as an input: no `rc.exe` to locate and no new
    crate. ICO only, its image payloads copied as they are. Every icon problem is `L0023` naming the
    key, refused before the host check and the build. An export without the key removes an earlier
    `icon.res`.
12. **`--zip` writes `<out>.zip`** (Windows only, `L0024` for iOS): the exe and `content/` under one
    top folder `<name>/`, so unzipping never spills into the current folder. It is deterministic
    (entries in name order, a fixed 1980-01-01 timestamp), deflated, without Zip64 (past its limits
    the export is refused), and replaces an earlier archive atomically. An existing `<out>.zip` is
    replaced only when `<out>` was already a previous export, else refused (`L0024`) before the
    build.
13. **The game builds with its default features off.** A game's defaults are its development shape
    (`wire` and the argv shell for `ludion::run`); the player picks `window` itself, and turning the
    game's defaults on would ship the wire listener.
14. **A manifest name that is a Windows device name is refused** (`L0023`, before the host check):
    it names the exe and the save folder. The manifest's charset already excludes a trailing `.` or
    space.

## Waves

- **W1 — player, roots, log, content.** This plan's decisions above; `--target windows`.
- **W2 — `[windows] icon` and `--zip`.** The icon is a `.res` written in pure Rust and linked by a
  generated `build.rs`.
- **W3 — macOS `.app`.** Listed, not built. Trigger: a Mac playtester.

## Out of scope

- An installer. Trigger: a game distributed to players who cannot unzip a folder.
- Asset packing (an archive instead of the `content/` tree). Trigger: load time or distribution size
  that the directory tree is measured to cause.
- `--debug` and `--run` for Windows. Trigger: a playtester build that needs attaching.
- Code signing. Trigger: a public download that SmartScreen blocks.

## Status

- W1: shipped (Lore 2553). The shared export writer takes each target's own files and cooked target;
  `crates/ludion-cli/src/export/windows.rs` and `templates/windows/` hold the Windows lane. The end to
  end test (`tests/export_windows.rs`, in `check.mjs --full`; no hosted-CI lane, it needs a GPU) and
  exports of a fresh scaffold and `games/breakout` ran on the RTX 3090 box: both players opened their
  window from another directory and exited 0 on close.
- W2: mechanized. `export/icon.rs` and `export/zip.rs` write the two formats,
  `templates/windows/build.rs` links the icon. The end to end test exports a scaffold with the
  editor's icon and `--zip`: the icon's first image is in the exe and the zip's central directory
  names the exe and the content under the manifest name's folder. Human live smoke owed: the icon in
  Explorer and the taskbar, and unzip-and-run on a clean machine.
- Review fixes: decisions 1, 2, 7, 12 and 14 (digit-led and device names, zip clobber, save root,
  linked exe) shipped with fast-lane tests; the end to end test exports a digit-led name.
