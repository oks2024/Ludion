# Security policy

## Supported versions

Ludion is pre-1.0. Only the latest `main` is supported.

## Threat model

- The editor is a trusted local tool. Its native commands, including the integrated terminal and
  file access, are not sandboxed.
- The editor asks before it runs anything of a project: the game build, the Generation actions, and
  `claude` or `opencode` in the project's folder. After a yes the project's code runs with your
  rights, and it is not sandboxed. Say yes only to projects you trust.
- A yes is for the folder. Code that changes in it later runs without a new question; only changed
  `claude` and `opencode` settings are asked about again, before a terminal opens. What is behind a
  link among those settings is not compared. The editor is not the only way to run a project:
  `cargo`, `ludion` and your own terminal ask nothing.
- A file a project's content names, or a scene or other document (or an `import` input) you name by
  a path inside the project, is not read through a link that leads out of the project, unless you set
  `LUDION_FOLLOW_LINKS=1`, and the files commands derive are not written through one. Recordings,
  pictures, LUTs, budget and quality files and snapshots you name are not checked. No file of a project sets it for the `ludion`
  program; a game
  started with `cargo run` inside a project also takes variables its `.cargo/config.toml` sets, and
  that program is the project's own code anyway.
- Only the `--content-root` start option of `serve` names a host's own scene folder: its `*.yaml`
  scenes are listed when the host starts, and no client can write there.
- The engine's wire server is unauthenticated. It binds `127.0.0.1:9411` by default; binding another
  address with `--addr` exposes it to that network.

## What each command does

What a command reads, writes, sends and runs, for deciding which ones to let an agent or a script
run without asking. "Reads" includes what you name on the command line. "Sends" means over a network
connection; printing to your terminal is not counted. "Runs project code" means code that comes from
the project rather than from the engine: a `yes` there is as much as running the project.

Two caches appear often. The **terrain store** (`.ludion/terrain`) keeps the bake of a terrain, and
the **probe store** (`.ludion/cooked/probes`) keeps reflection probes. A command that loads or draws
such a scene writes them even when it only seems to look; `render --scratch` reads the terrain store
and never writes it.

### On the command line

The `ludion` program knows only the engine's own components. A game's own binary, started with
`cargo run`, is project code whatever you ask of it.

| Command | Reads | Writes | Sends over the network | Runs project code |
|---|---|---|---|---|
| `docs`, `devdocs` | the documentation | no | no | no |
| `explain` | nothing | no | no | no |
| `check-scene` | the file and the files it names | no | no | no |
| `map-check`, `map-drift` | maps, kits and the generated scenes | no | no | no |
| `image-stats`, `voxel diff` | the files named | no | no | no |
| `lut stats`, `texture check`, `texture seeds` | the files named | no | no | no |
| `mesh pick` | a mesh document and its files | no | no | no |
| `sim-hash` | a scene, its files, an input script | the terrain store; a recording with `--record` | no | no |
| `trace` | a scene, its files, an input script | the terrain store | no | no |
| `replay` | a recording and the files of its scene | the terrain store | no | no |
| `dump-graph` | a scene and its files | the terrain store | no | no |
| `render` | a scene or asset document and its files | the pictures and dumps asked for, the terrain store, temporary files | no | no |
| `render --scratch` | a scene or asset document and its files, the terrain store | one picture below `.ludion/scratch/render/` of the project, temporary files | no | no |
| `test` | the scenes of a folder and their goldens | actual pictures and reports under the folder's `target/`, the terrain store; the goldens with `--bless` | no | no |
| `bake-probes` | a scene and its files | the probe store, the terrain store | no | no |
| `profile` | a scene and its files; with `--attach`, the host's reply | the terrain store; report files with `--json` or `--perfetto` | only with `--attach`, to the address given | no |
| `serve` | a scene and its files; with `--content-root`, also the scenes beside the startup scene | the terrain and probe stores, a recording with `--record`, and whatever its clients ask (below) | opens a server on `--addr`, this machine only by default | no |
| `dev` | the project | the build in `target/`, `.ludion/dev/`, a temporary copy of the game, and what the game writes | opens the game's server on `--addr`; Cargo may download dependencies | yes: builds and runs the game |
| `export` | the project | the export folder, the build in `target/`, the terrain store; a zip with `--zip` | Cargo may download dependencies | yes: builds the game; the iOS targets run it to check and bake, and `--run` starts it in the simulator |
| `sync` | the project's manifest, import sources and scenes | imported trees (and removes stale ones), cooked textures unless `--no-cook`, the probe and terrain stores, lock files | no | no |
| `new` | nothing of a project | a new project folder; `LUDION-GUIDE.md` with `--refresh-guide` | no | no: it starts Node on the script it has just written, to link the engine |
| `import` | a glTF or PNG file and what it names | the imported documents | no | no |
| `generate-map` | maps and kits | the generated scene or prefab; nothing with `--check` | no | no |
| `generate-atlas` | atlas and font sources and their pictures | the atlas pair; nothing with `--check` | no | no |
| `voxel new`, `voxel upscale` | a model or palette | a new model file | no | no |
| `voxel apply` | a model and an edit list | the model; nothing with `--dry-run` | no | no |
| `voxel from-json` | JSON from a file or standard input | the model with `--out`; nothing with `--check` or `--validate` | no | no |
| `mesh apply` | an edit list and its source mesh | the derived mesh tree; nothing with `--check` | no | no |
| `lut identity` | nothing | a LUT file | no | no |
| `lut bake` | a scene and its files | a LUT file, the terrain store | no | no |
| `lut apply` | a LUT and a picture | a picture | no | no |
| `texture build` | a recipe and the files it names | the texture set; feedback pictures with `--preview` | no | no |
| `texture vendor` | a recipe built into the program | a new recipe file | no | no |
| `terrain check`, `terrain stats`, `terrain probe` | a terrain recipe and its pictures | the terrain store, unless `--no-cache` | no | no |
| `terrain map` | a terrain recipe, its pictures, a scene with `--scene` | the map pictures; the terrain store unless `--no-cache` | no | no |
| `gen nodes` | nothing of a project | no | asks the ComfyUI server (`--url`, `LUDION_COMFY_URL`) | no |
| `gen check` | a recipe and its workflow | no | asks the ComfyUI server if one answers | no |
| `gen run` | a recipe, its workflow and input pictures | a run folder | sends the workflow and pictures to the ComfyUI server | no |
| `gen status` | run folders | no | asks the ComfyUI server | no |
| `gen fetch` | a run folder | the results, into the run folder | downloads from the ComfyUI server | no |
| `gen sheet` | a run folder | a contact sheet | no | no |
| `gen accept` | a run folder | the chosen asset and its record | no | no |

### Over the wire

These are the methods a client of a running host may call. A response goes back to the client that
asked; "sends" is anything beyond that. Under `ludion serve` no method runs project code. A game's
own host (`ludion dev`, `cargo run`) is project code throughout, so every method there runs inside
it: the last column says `in a game` where a method also starts the game's systems or rebuilds its
world. There, what the game itself saves as it runs is written too. With `--record`, the host also
writes every change into the recording.

| Method | Reads | Writes | Sends over the network | Runs project code |
|---|---|---|---|---|
| `component.get`, `query.entities`, `sim.hash`, `engine.describe`, `ai.describe`, `checkpoint.list` | the world | no | no | no |
| `render.dump_graph`, `render.dump_timings`, `render.bounds` | the world and its assets | the terrain store, for a terrain | no | no |
| `sim.pause`, `sim.set_speed`, `input.inject`, `render.size`, `render.view`, `render.debug`, `render.gi_rebake`, `stream.unsubscribe`, `checkpoint.capture`, `checkpoint.discard` | the world | no | no | no |
| `profile.capture` | the running host | no | no | no |
| `render.screenshot` | the world and its assets | the terrain and probe stores | no | no |
| `terrain.sample` | the world's terrain | the terrain store | no | no |
| `stream.subscribe` | the world and its assets | the terrain and probe stores | frames, to the subscriber, until it unsubscribes | no |
| `scene.check` | a scene file and its files, or one of the host's own scenes under `serve --content-root` | no | no | no |
| `prefab.overrides` | the world and prefab files | no | no | no |
| `entity.destroy`, `entity.reparent`, `component.remove`, `prefab.despawn`, `prefab.unpack` | the world | no | no | no |
| `entity.spawn`, `component.set`, `prefab.spawn`, `prefab.revert`, `map.spawn` | the world and the files the values name | the terrain store, for a terrain | no | no |
| `sequence.play`, `sequence.seek`, `sequence.skip` | a sequence document | no | no | no |
| `scene.save` | the world and the file it replaces | the scene file; with `force`, even a good scene by one that does not open (the MCP adapter offers `force` only as its own tool, `scene_save_force`) | no | no |
| `prefab.create`, `prefab.apply` | the world and prefab files | the prefab file: `create` replaces a prefab already at its path, `apply` can remove parts | no | no |
| `asset.reload` | the changed file | the terrain store, for a terrain | no | no |
| `scene.load` | a scene file and its files, or one of the host's own scenes under `serve --content-root` | the terrain store | no | in a game |
| `sim.step`, `sim.resume` | the world | the terrain store, for a terrain | no | in a game |
| `engine.snapshot` | the world | under `ludion dev`, a note of the open scene in `.ludion/dev/` | no | no |
| `engine.restore`, `checkpoint.restore` | the snapshot and the files it names | the terrain store; in a game, the settings it keeps | no | in a game |
| `engine.shutdown` | nothing | what the host saves on the way out | no | in a game |

## Reporting a vulnerability

Please use GitHub's private vulnerability reporting on the repository's Security tab. Do not open a
public issue for a vulnerability.
