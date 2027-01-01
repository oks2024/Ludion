# Ludion editor

The Ludion editor is a Tauri + React application: an out-of-process client of the engine's wire
protocol. It streams frames, sends commands, and reads state over the same WebSocket+JSON protocol
any CLI or MCP client uses. It is a peer client, never a privileged one — the parity gate holds
here as everywhere: nothing ships in this UI unless it already exists as a protocol command.

## Prerequisites

- Rust, pinned by the root `rust-toolchain.toml` — currently `1.94.0`, with `rustfmt` and `clippy`.
- Node.js, current LTS (no engine constraint is declared in `package.json`).
- The Tauri CLI, invoked through `npm run tauri` (installed as a dev dependency; no global install
  needed).
- Platform build dependencies for Tauri (WebView runtime, linkers, etc.) — follow the official
  prerequisites page: https://tauri.app/start/prerequisites/

## Run

Install once, in `editor/app` (and `editor/protocol`, only if regenerating `protocol.d.ts`):

```
npm ci                       # in editor/app
npm ci                       # in editor/protocol, only if regenerating protocol.d.ts
```

Then launch the editor from the repo root with `scripts/editor.mjs`:

```
node scripts/editor.mjs <project-dir>   # from anywhere; `.` when you're already inside the project
node scripts/editor.mjs                 # no argument: reopens whichever project was last open
node scripts/editor.mjs --help          # usage
```

`<project-dir>` is a Ludion project — a directory holding `ludion.toml`, what `ludion new` creates
(the engine checkout itself is not one). The wrapper resolves it to an absolute path and runs the
Tauri CLI's `tauri dev` with `--project <abs>` for the app; the editor's boot probe validates the
argument and persists it for next time.

One dev editor per machine: `tauri dev` pins Vite to port 1420 with `strictPort`, so a second dev
editor, from this checkout or any other, fails at start. A second editor beside a dev one must be a
packaged build.

The editor attaches to an engine on any host (a LAN engine, the iOS device build), so the CSP's
`connect-src` admits any WebSocket origin (`ws:` and `wss:`). The guard against foreign code is
`script-src 'self'` plus the pinned dev port.

## The terminal

A terminal runs `claude` or `opencode` in the project's folder, with the engine's own `ludion` and
`ludion-mcp` first on its `PATH`. Programs are looked up in `PATH` alone: relative `PATH` entries are
dropped, and nothing is started from the project folder by name.

What the agent does without asking: the protocol tools that write no project file; `prefab.create`,
`prefab.apply` and `scene.save`, which write a file inside the project (`create` replaces a prefab
already at its path, `apply` can remove parts, and a save writes the world as it is, your unsaved
edits too); and, with `claude` only, the `ludion` commands that only read (all in
`src/terminal/allowedCommands.json`). Everything else asks. A save never replaces a scene with text
that does not open, nor a file that changed on disk. The forced save, `scene_save_force`, does: it
asks every time in Claude Code and is refused in opencode. For the other tools that ask, opencode
remembers an "always" for the project. When `ludion-mcp` does not build, the terminal uses the
earlier one, whose `scene_save` can force: a save then asks in Claude Code and is refused in
opencode, until the program builds and you open a new terminal. In opencode every `ludion` command
asks. Its "always" answer for one `ludion` command allows all of them until opencode is closed. A
project's own opencode settings and plugins still apply: open an opencode terminal only in a project
you trust. opencode runs with a private server, so that the rules are this terminal's own (opencode 2
is started with `--standalone`), but an agent defined in your own opencode settings can still allow
the forced save.

### The question before a project runs

A project's code and its agent settings run on your computer, so the editor asks once per project
folder before it builds the game, runs a Generation action or opens a terminal. After "Don't run"
you can still look at its files and use the stages; Run, a new terminal and every Generation action
ask again.

- A yes is remembered in the editor's config folder (`trusted-projects.json`), for that folder
  alone: not the one above it, not a project inside it. A project that is moved or copied asks
  again. Another project put at the same path counts as trusted for building. Deleting the file
  takes all answers back.
- A test run of the editor uses the same settings folder as the installed one. Set
  `LUDION_EDITOR_DATA_DIR` to a folder of its own: the editor then keeps its config, trust list,
  logs and WebView data only there (a relative path is under the folder the app runs in, and a
  folder that cannot be created stops the app; a release build on Windows then ends without a
  visible message, the variable being meant for tests). Stage port records still live in the
  system's temp folder, so it does not keep everything apart. Without it, the first start writes an
  empty list of trusted projects for the real user.
- Projects you had already opened keep building. Where one has agent settings, its first terminal
  asks.
- Before a terminal opens, the agent settings are compared with the ones you said yes to:
  `opencode.json(c)`, `tui.json(c)`, `.opencode/`, `.mcp.json`, `.claude/settings*.json`,
  `.claude/agents`, `commands`, `hooks` and `skills`, `.agents/skills`, in the terminal's folder
  and every folder above it, up to your home folder or the drive's root.
- Not compared: `.opencode/node_modules`, the `@opencode-ai/plugin` entry of
  `.opencode/package.json` where it names a plain version, the lock files and `.gitignore` there,
  and permission rules that `claude` adds to an untracked `.claude/settings.local.json`. A link is
  compared by where it points, not by what is there. A script that the settings name elsewhere
  counts as the project's code. The files are read right before the program starts; what it reads
  later is not checked again.
- `claude` may ask a question of its own about the folder after this one.

### Attaching to a server you started yourself

The editor is a client of the engine's wire protocol, not the only way to host one. To attach to
an engine you started separately — any scene, hosted over the wire:

```
cargo run -p ludion-cli -- serve --scene <path/to/scene.yaml>
```

This binds a WebSocket host, printing `listening on ws://127.0.0.1:9411` on its first stdout line.
The app defaults to `ws://127.0.0.1:9411` (`DEFAULT_URL` in `src/App.tsx`). To attach elsewhere,
edit the **Server URL** field in the connect bar — it's a runtime UI input, not a build-time
setting, so no rebuild is needed to point at a different host or port (e.g. one started with
`--addr`).

## Views

The view switcher (`src/shell/views.ts`) is a registry of workspace presets, each targeting one of
the editor's personas (`editor/personas/`):

- **Level Designer** — scene authoring: hierarchy, viewport, inspector.
- **Game Designer** — tunables and declarative text data, not code.
- **Voxel Artist** — voxel model editing, with a live asset-reload watcher; also stages `kind:
  assembly` rigs read-only, with a parts panel (hierarchy, pivot crosshair, frame-on-part) and a clip
  strip (play/pause/scrub, tick-quantized) over the existing `Animation` component.
- **Models** — looks at meshes (`kind: mesh`) on the shared model stage, and previews skinned `kind: assembly` (`mesh:`) clips from its Assemblies library (a voxel assembly listed there is not staged; it opens in the Voxel Artist).
- **Effects** — particle emitter authoring.
- **Lighter** — lighting and environment.
- **Art Director** — palette and visual-consistency review.
- **Performance** — profiling and budget surfaces.

Every declared view is built; `enabled: false` would render a disabled tab with a tooltip, but none
are currently disabled at the view level (see Known gaps for narrower, in-view restrictions).

## Verify

```
node scripts/check.mjs --frontend-only   # oxlint, tsc -b, vitest run
npm test                                 # vitest run, same as above, run directly in editor/app
```

The default `node scripts/check.mjs` (no flags) also runs the Tauri host's Rust gates against
`src-tauri`: `tauri-fmt`, `tauri-clippy`, and `tauri-test`.

## Layout

- `src/` — the React application.
- `src-tauri/` — the Tauri host, in Rust; its own cargo workspace, isolated from the engine's.
- `../protocol/` — TypeScript protocol types generated from the engine's JSON Schema snapshot;
  never hand-edit `src/protocol.d.ts`, run `npm run generate` in that package instead.
- `../mockups/` — the layout of record, `07-meridian-v2.html`, and `SPEC.md`, the spec it follows.
- `../design/` — the texts of earlier design directions.
- `../personas/` — one Markdown file per view, describing the user it's designed for.

## Known gaps

- The Ctrl+K command-palette chip in the view switcher is a placeholder — it does not open a
  palette (`src/shell/ViewSwitcher.tsx`).
- The Effects view's Pattern tab is disabled (`src/editor/effects/EmitterPanel.tsx`): it waits on
  the engine reading a `kind: pattern` file, which nothing in this checkout does yet.
- Windows and macOS are the supported hosts. `src-tauri/src/pty.rs` carries host-specific PTY code
  for both; Linux is untested.
