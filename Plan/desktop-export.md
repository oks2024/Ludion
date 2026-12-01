# Plan: Desktop export — a Windows player beside its content

> Status: **W1 mechanized (Neon Shroud request 0033): `ludion export --target windows` writes the
> player, its content and the marker.** W2 is not built.

## Problem

A game ships only as an iOS app (`Plan/ios-target.md`). On desktop, a player needs a checkout, a Rust
toolchain and `cargo run -- --scene …`, and the window host `ludion::launch` still wants a hand-written
`main` that finds content and a save folder. Neon Shroud request 0033 asks for a folder a playtester can
unzip and double-click.

What the export must keep: the engine takes no platform code (nothing platform-shaped in `crates/`),
content stays a directory root (`LaunchRoots`), and the iOS export's content selection is the one
content rule.

## Decisions

1. **Content ships beside the exe.** `<out>/<name>.exe` and `<out>/content/`, laid out as the iOS
   bundle lays it: the default scene's directory, `ludion.toml`, every `[[import]]` tree, `[cook] roots`,
   the cooked **`desktop`** maps and the baked probes. The player resolves `content/` from its own path,
   so any working directory works.
2. **The save root is `%LOCALAPPDATA%/<name>`.** With `LOCALAPPDATA` unset it falls back to the temp
   directory.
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
7. **The player binary is built as `<name>-player`** and copied to `<name>.exe`: it shares the game's
   target directory, where a bin named `<name>` would overwrite the game's own.
8. **Windows code lives only in the template text** (`crates/ludion-cli/templates/windows/main.rs`),
   which `ludion-cli` embeds and never compiles. The host check reads `rustc -vV` at run time; a
   non-Windows host is refused (`L0022`).
9. **W1 refuses `--debug`, `--run` and `--replay` for Windows** (`L0024`): the export ships the player
   only.
10. **The player ships at `full` quality**; there is no `[windows] quality` key.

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

- W1: mechanized. The shared export writer takes each target's own files and cooked target;
  `crates/ludion-cli/src/export/windows.rs` and `templates/windows/` hold the Windows lane. The end to
  end test (`tests/export_windows.rs`, in `check.mjs --full`; no hosted-CI lane, it needs a GPU) and
  exports of a fresh scaffold and `games/breakout` ran on the RTX 3090 box: both players opened their
  window from another directory and exited 0 on close.
