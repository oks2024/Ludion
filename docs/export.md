---
description: ludion export: a game as an Xcode project for iOS or a Windows player, the manifest keys
---

# Exporting a game

**Scope:** turning a game project into a shippable folder with `ludion export`: an Xcode project for
iOS (every section but [Windows](#windows)) or a Windows player. What the game hosts and how it
starts is `ludion docs running`; the manifest's other fields are `ludion docs project-anatomy`.

## The loop

```
rustup target add aarch64-apple-ios-sim            # once (aarch64-apple-ios for a device)
ludion export --target ios-sim --out ../mygame-ios # from the project dir; --project <dir> elsewhere
ludion export --target ios-sim --out ../mygame-ios --debug --run   # + build, install, launch
```

Without `--run` the verb prints the `xcodebuild` line (Release) for the target it built; a device
build signs with your team: `DEVELOPMENT_TEAM=<id> -allowProvisioningUpdates` in place of
`CODE_SIGNING_ALLOWED=NO`. Device `--run` is refused (`L0024`): install a device build from Xcode.

`--run` (simulator only) builds with `xcodebuild`, uses the first booted simulator (else boots the
newest-iOS iPhone), prints `simulator: <udid> (<name>)`, installs, and launches with
`simctl launch --console-pty`, streaming the app's console until it exits. The app exits when its
engine ends, so the command returns.

**Verify a replay in the simulator** — the verdict is read on the console:

```
ludion export --target ios-sim --out ../mygame-ios --debug --replay run.lrp --run -- --replay-verify run.lrp
```

`--replay <FILE>` (repeatable, `--debug` only) copies a file into `content/` by name; arguments after
`--` (`--run` and `--debug` only) are the app's argv, read as `ludion run`'s, with paths relative to
`content/`. Success prints `<path> — keyframe check clean: …`; a divergence prints `L3024`.

**Look at it** (with `--debug --run` in another shell; `ludion profile --attach ws://127.0.0.1:9411`
attaches): `xcrun simctl io <udid> screenshot m.png` writes the portrait framebuffer, so
`sips -r 270 m.png` makes it upright. Touch input cannot be driven from `simctl`.

## Format

`ludion.toml`, read with unknown keys refused (`L0023`):

| Key | Meaning |
| --- | --- |
| `name` | The Xcode project and app name: letters, digits, `_`, `-`. |
| `default_scene` | The hosted scene, a relative path with a directory and no `.` or `..` (`scenes/main.yaml`). Must equal `.default_scene(...)` in `game()` (`L0038`). |
| `[[import]] max_texture_size` | Optional: cap on the side of every texture map the table cooks (halved until it fits; absent keeps the source size). |
| `[cook] targets`, `textures`, `meshes`, `roots` | Optional: `targets` is the GPU families `ludion sync` cooks maps for (`desktop` BC7, `ios` ASTC; default `["desktop"]`; an empty list is refused), `textures = false` skips the cook, `meshes = true` is refused (no binary mesh cook). `roots` lists project-relative directories whose `*.mesh.yaml` and `*.terrain.yaml` maps cook too (a terrain layer's normal, metallic-roughness and occlusion maps pack into one, so they share a size, `L1850`), uncapped, with no `[[import]]` table (none may overlap an `[[import]] to`; `L0023`). |
| `[audio] voices_per_sound`, `voices_total` | Optional voice caps (defaults 4 and 64; `ludion docs audio`). The manifest ships in the app's content, so the app honours them. |
| `[ios] bundle_id` | The app's identifier, `A-Z a-z 0-9 . -` only (`_` is refused). |
| `[ios] quality` | Optional: the render quality preset the app ships with (`low`, `medium`, `high`, `full`; absent is `full`). A preset name only — no override file. |
| `[ios] cloud_slab` | Optional: `true` draws `Clouds.mode: slab` as the slab; absent or `false` draws the flat layer, whichever preset the player picks (`ludion docs clouds`). |
| `[ios] atmosphere` | Optional: `true` draws a `sky: atmosphere` scene as the atmosphere; absent or `false` draws the gradient computed from the air, whichever preset the player picks (`ludion docs environment`). |
| `[windows] icon` | Optional: a project-relative `.ico`, the Windows player's app icon. |

The export folder (`--out`; new, empty, or holding a previous export's `.ludion-export` marker,
and never inside the project). The marker is written first and lists the template files the export
owns; a re-export removes listed files it no longer writes (an old `<name>.xcodeproj`) and leaves
everything else, including `build/` and Xcode's user data inside the project:

| Path | Holds |
| --- | --- |
| `<name>.xcodeproj/` | The project, one target, deployment target 16.0, iPhone and iPad. |
| `Host/` | The Objective-C host and its `ludion.h`: a `CAMetalLayer` view that starts the game. |
| `Ludion/libgame.a` | The game's library, built `--release --no-default-features`. |
| `content/` | A copy of the default scene's directory plus every `[[import]]` tree and `[cook]` root, at its project-relative path, bundled as the content root. |

## Rules

- **The game crate exports `ludion_game_start`** and takes `wire`/`window` as its own features
  (`ludion new` writes both). The export builds without them; `--debug` adds `wire`, so a Ludion
  client can attach to the running app on loopback `9411`.
- **Bundle only what the scene reads.** `content/` is the default scene's directory plus each
  `[[import]]` tree (`ludion sync` runs first; the trees are copied under the sync lock, so a sync
  running beside the export finishes first, and the export says on stderr that it is waiting), so assets sit beside the scenes or under a tree's
  own path; a project's `src/`, `goldens/` and `target/` never enter the bundle. `<scene dir>/save/`,
  the default profile folder, is left out with a stderr note. The export cannot see a custom
  `profile_path` or a save from a run rooted at a nested scene, so those folders ship unless moved.
- **Every named file ships, and no link leads out.** A file a scene or prefab names (spelled with
  the same letter case) must sit in those folders; files named inside meshes, assemblies, sprites and
  fonts are not checked. A link may lead only inside the project. Otherwise `L0034`, `--out` untouched.
- **The bundle ships cooked maps.** The export cooks the `ios` target (ASTC,
  KTX2) and copies the entries the import trees and `[cook]` roots reference into `content/.ludion/cooked/ios/`, beside
  the PNGs. The app runs `cooked`, so mesh maps upload compressed; a mesh map with no entry falls
  back to its PNG with `L1271`. `[cook] textures = false` ships none.
- **The bundle ships terrain bakes.** Each `*.terrain.yaml` in the content is baked from the bundle's
  own files into `content/.ludion/terrain/`, so the player never bakes. A terrain's files must sit
  inside the exported content (the default scene's directory, an `[[import]]` tree or a `[cook]` root),
  or the export fails naming the recipe.
- **The shipped quality is a default, not a lock.** `LUDION_QUALITY` in the Xcode scheme or a
  `devicectl … --environment-variables` launch still outranks `[ios] quality`, so a device test
  needs no re-export (`ludion docs quality`). The flat cloud layer and the gradient sky are defaults in
  the same way: an app without `[ios] cloud_slab = true` or `atmosphere = true` holds them against a saved
  or requested preset, and `LUDION_QUALITY` lifts both. A `--profile` launch applies none of the shipped
  defaults: to measure what players see, name in `LUDION_QUALITY` a quality file with the shipped preset and,
  for each the manifest does not take, `cloud_slab` or `atmosphere` off.
- **Pick your own `bundle_id` before the first device install and keep it.** A free Apple team
  registers only a few app IDs a week; `ludion new` writes `com.example.<name>` as a placeholder.
- **Refusals come before the build.** `L0024` for a flag combination or two `--replay` files of the same name, `L0023` for the manifest, an overlapping or occupied `--out`,
  `L0022` when Xcode's SDK for the target or the rustup target is missing.
  A replay colliding with bundled content is `L0034`, after the build.
- **The game's host binary builds and runs `--check-scene` before the iOS build.** A default scene
  that disagrees with the builder's (`L0038`), is missing or does not validate is refused on the
  desktop, not on the device. The project needs a `[[bin]]` (`ludion new` writes one).

## Windows

```
ludion export --target windows --out ../mygame-windows   # from the project dir
```

| Path | Holds |
| --- | --- |
| `<name>.exe` | The release player, `ludion::launch` with the `window` feature and no console. |
| `content/` | The same content as iOS's, with the cooked `desktop` maps; probes are baked at `full`. |

- **The player needs only Windows 10 or 11.** The C runtime is linked in, so no Visual C++
  redistributable. An exe that would still import `VCRUNTIME*`, `MSVCP*` or `CONCRT140*` (a
  dependency bringing its own runtime: replace it, or build it against the static one) is refused
  (`L0034`) before `--out` is touched. `VCOMP140*` (OpenMP, which has no static library) only
  warns: the export ships and the PC needs the Visual C++ runtime; building the dependency without
  OpenMP avoids that.
- **Your compiler flags are kept**, from `RUSTFLAGS` or the cargo config, and
  `-C target-feature=+crt-static` is added to them. The triple is the one cargo builds for:
  `CARGO_BUILD_TARGET`, `[build] target`, else the host. Refused (`L0034`): `[build] rustflags`
  beside `[target.'cfg(...)']` rustflags, with none for the triple, and several targets where only
  some have their own flags beside `[build] rustflags`. Put the `[build]` flags under
  `[target.<triple>]`, as the message says.
- **Roots:** content is `content/` beside the exe, whatever the working directory. Saves go under
  `%LOCALAPPDATA%\<name>` (the temp directory when unset).
- **The log:** the player's stdout, stderr and panics go to `%LOCALAPPDATA%\<name>\player.log`,
  rewritten each launch. A player that closes at once says why there; a failure before `main` (a
  missing DLL) shows a Windows message instead and writes no log.
- **The game's library exports `pub fn game() -> EngineBuilder`** (`ludion new` writes it) and
  depends on `ludion` by path or version.
- **The listener follows the game's dependency.** One that enables `wire` (default features, or
  listed) makes the player listen on loopback `127.0.0.1:9411`, as `ludion::launch` documents; the
  export prints a note naming that `Cargo.toml`. A scaffold's (`default-features = false`) ships with
  no listener.
- **The export owns the player.** It is a generated Cargo project in
  `<target>/ludion-export/<name>-windows/`, rewritten every export and seeded with the game's
  `Cargo.lock`. It builds with cargo's default release profile, not the game workspace's.
- **The game builds with its default features off**, so code it gates behind its own defaults is not
  in the player: gate it behind a feature the player turns on, or leave it ungated.
- **It builds on a Windows host with the MSVC toolchain** (`L0022` otherwise).
  `--debug`, `--run`, `--replay` and app arguments are refused (`L0024`).
- `--out` and the `.ludion-export` marker follow the rules above; the marker lists `<name>.exe`.
  `[ios]` is not needed. There is no installer.
- **The icon:** `[windows] icon` is embedded in `<name>.exe`. ICO only (several sizes in one file;
  PNG-compressed 256×256 entries are fine). A path that is absolute or leaves the project, a missing
  file or a file that is not an ICO is `L0023`, before the build.
- **`--zip`** (Windows only; `L0024` for iOS) also writes `<out>.zip`, replacing an earlier one: the
  exe and `content/` under one top folder `<name>/`. The same files give the same bytes. No Zip64: a
  file or archive over 4 GB, or over 65,535 files, is refused.

## Gotchas

- **The host draws the game's touch controls and forwards touches** (a `touch.yaml` beside the scene defines them); it hides
  the home indicator and defers the edge gestures. Deactivating (Control Center, a call banner) or backgrounding suspends the engine behind a "Tap to
  resume" view; foregrounding does nothing until the next touch, which resumes and is swallowed.
  Closing the scene stops the engine.
- **A simulator app is a Mac process:** its loopback `9411` (`--debug`) contends with a desktop host
  on that port — stop one before starting the other.
- The simulator's Metal is not the Mac's: an engine that refuses to start there prints its diagnostic
  to the launch console; a failed start is logged once and the app stays blank. If Application Support cannot be opened, the
  app logs the error, saves to the temporary directory (which iOS may purge) and shows a warning.

## Next

`ludion docs project-anatomy` — the scaffold; `ludion docs running` — hosting and attaching.
