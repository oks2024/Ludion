---
description: Checkpoints — capture the world into a named slot, restore after a death, persist a Continue
---

# Checkpoints

**Scope:** Capturing the whole world into a named in-memory slot and restoring it from a system — `Checkpoints`, what a restore rewinds and keeps, how it records and replays, and the disk files that survive a quit (the Continue slot and named files). Suspending the exact run to disk is `ludion docs player-profiles`; rebuilding the scene from text is `ludion docs scene-transitions`; the gameplay clock a restore rebases is `ludion docs game-clock`.

A checkpoint is a **sim event inside the session**. A system captures at a threshold, and after a death restores the slot: the world is as it was, while the frame, the held input, the live profile and an open run recording carry on. A run with deaths stays one linear, replayable recording.

## The loop

```rust
use ludion::prelude::*;

// Builder: `Engine::builder().checkpoints(CheckpointConfig { max_slots: 4 })`.
fn checkpoint_logic(world: &mut World, _ctx: &SystemCtx) {
    let crossed_threshold = false; // read from hashed state: a sensor, a flag component
    let player_died = false;
    let checkpoints = world.resource_mut::<Checkpoints>().unwrap();
    if crossed_threshold {
        checkpoints.capture("b_to_c");
    }
    if player_died {
        checkpoints.restore("b_to_c");
    }
}
```

Requests are drained at the frame boundary, never mid-tick, so no system sees a half-restored world. Issue them from **hashed state** (a component, the frame): the same input then reproduces the same requests on the same frames, which is how a replay regenerates the slots. A request made from unhashed state (a resource, wall time) diverges on replay.

`discard(name)` drops a slot. `slots()` lists `CheckpointInfo { name, frame, game_frame, scene }` sorted by name; `last_restore()` is `Restored { name, frame }` (the slot's capture frame) or `Refused { name, kind, reason }`. A restore keeps its slot, so the same checkpoint restores ten deaths in a row.

## What a restore rewinds and keeps

| state | on restore | why |
|---|---|---|
| entities, components, allocator, spawn order, presentation entities | rewinds | the world as it was |
| RNG stream | rewinds | an exact replay of the moment; reseed after `last_restore()` for fresh rolls |
| physics solver, projectile pool, spatial indexes, animation walk, follower motions | rewinds | exact continuation |
| scene and its residue | rewinds | a slot from another district performs that switch |
| nav, cover and perception settings changed at run time | rewinds | they decide what follows; § Settings changed at run time |
| sim `frame` | **keeps counting** | replay stays linear; input stays frame-addressed |
| `GameClock` | **rebased** | `game_frame(now)` equals the slot's, so every `started` stamp stays valid |
| held input, injected input | kept; no edge re-fires | the hand is still on the pad |
| run state, speed, render extent | kept | host facts |
| `Profile<P>` | **the live profile stays** | deaths, settings and unlocks outlive the rollback |
| `carry_resource` resources | kept | the same "session, not world" rule a restart uses |
| other resources | reset to fresh | resources are not world state |
| the slots, `RunSave` pending, an open `RunRecording` | kept | a restore is repeatable and recorded |

Prefab, map and kit texts already read stay held across a restore, and so does a failed read: an edited or newly created file reaches a later spawn only after `asset.reload` of it.

The rebuild's audio stop applies: music and loops fade out, so restart music from `last_restore()`. Every entity is cut for interpolation on the restore tick. A `SceneChanged` event with kind `restore` and the slot's scene path is pushed for tools.

## Settings changed at run time

A `NavConfig`, `CoverConfig` or `PerceptionConfig` changed at run time (`set_config`, or writing the `PerceptionConfig` resource) comes back with every restore: `engine.restore`, a replay seek, a checkpoint from memory or disk and a run-save resume. One never changed is not stored, so it follows the builder, also after an edit under `ludion dev`; a changed one wins over an edited builder value until the scene is loaded again. A setting inserted where the builder set none comes back too, but one removed at run time returns with a restore.

A perception config that does not validate is left out of the capture and reported (`L4220`). A stored value this build cannot take refuses a run-save resume and a disk load (`L1401` names the setting); `engine.restore` uses the builder's and reports it. An engine that predates these settings refuses such a save or disk file and ignores them on `engine.restore`, with a report. One exception: under `DiskDrift::Migrate`, it loads a disk file whose game schema or projectile config differs from its own without them; `last_migration()` names each as `SnapshotFieldUnknown`.

## Drain order

At one boundary: every `discard`, then every `capture` in call order, then the **last** `restore` called. Quit wins over a restore.

- A capture and a restore of one name in one frame restore what was just captured.
- A restore wins over a scene switch requested the same frame: the switch is dropped and reported (`L4205`).
- A `RunSave::resume` the same frame replaces the store with the suspended one and the restore is refused (`L4204`).
- A scene load clears every slot; a scene switch keeps them. An `engine.restore`, a `ludion dev` restart, a replay seek and a `RunSave` resume **install the slots the snapshot carries** (a snapshot taken with none installs none).
- After a restore from a file, a restart reads the level file as it is now (`ludion docs scene-transitions`).

**A tick that ends in `L4007`** (a system panic, which leaves a half-run world, or a removed `InputState`) has
what it asked to write or delete dropped, and named once (`L4211`). Requests host code made since the last tick
are dropped too. The rest is served after the next tick.

| Asked on that tick | Dropped | Kept |
|---|---|---|
| `Checkpoints` | `capture`, `discard`, `persist`, `discard_disk`, file writes and discards | `restore`, `load_disk`, `load_file` |
| `RunSave` | `suspend`, `discard` | `resume` asked alone |
| `ReplayPlayback` | `delete` | `play`, `refresh` |
| Everything else | | scene switch, quit, residue clear, profile, settings and input-binding saves, `RunRecording` `start` and `stop` |

A `resume` beside a dropped `suspend` or `discard` is refused (`L1401`). A kept restore whose capture, write or
deletion was dropped reads what was there before, and the warning says so.

A `restore`, `load_disk`, `load_file` or `resume` kept this way replaces the world after the next tick has written,
so that tick's `Checkpoints` and `RunSave` writes and deletes are dropped too, and named (`L4211`). A new call may
change what is restored, not that rule. A kept switch or quit drops nothing more. A host that asks while the sim
stands paused after the panic is obeyed after the next tick, unless that tick serves such a kept request.

A save or delete asked after the panic is obeyed. Until a restore, resume, scene switch or load replaces the
world, the first one over each file (suspended run, disk slot, checkpoint file) keeps the older file as a `.bak`
beside it, once. So ask again from a sound world: restore or reload first.

## Recording and replay

A restore needs no record kind: replaying regenerates each capture and restore from the same hashed state. `RunRecording` and a session recording continue across a restore.

A snapshot document carries the slots (and `last_restore`, which a game reads to reseed after a restore), so a keyframe taken while slots are held is a full keyframe: a seek lands inside a held window and the restores the game requests after it still reproduce the live run. A snapshot taken with no slot and no restore has no `checkpoints` field.

The `WorldHash` folds in the slot **metadata** (name, frames, scene, clock) while any slot is held, and the `GameClock` while it has excluded time. A restore rebases the clock, so the hash after a restore is not the hash at the capture; compare world content, not the hash, when a test claims "the restore is the capture".

## Over the wire

An engine built with `.checkpoints(..)` answers four verbs; each applies at the boundary it is dispatched at, through the code the `Checkpoints` requests drain into, and replies `{"kind":"checkpoints","slots":[{name,frame,game_frame,scene}],"disk"?,"last_restore"?}` (the store after the verb; `last_restore` is `{outcome:"restored",name,frame}` or `{outcome:"refused",name,kind,reason}`, with `kind` one of `other_build|unreadable|no_host|recording|other`; a snapshot and the wire say `other` for `MissingFiles`). Until the next replay re-record round, `kind` is outside the typed schema: the generated TS types do not declare it, so a wire client reads it as an untyped string and treats a missing or unknown value as `other`.

- `checkpoint.list` — read; recorded nowhere.
- `checkpoint.capture {name}`, `checkpoint.restore {name}`, `checkpoint.discard {name}` — recorded as commands, so a replay re-dispatches them (a live command during playback is refused). A refused capture or restore is an error carrying the diagnostic below (`L4200`-`L4204`); discarding an unknown name is not an error.
- Without `.checkpoints(..)` every verb, `list` included, is `L4210`.
- A restore emits `scene.changed` with kind `checkpoint_restore` (a game's `Checkpoints::restore` and `load_disk` do too); `engine.restore` still emits `restore`.
- `persist`, `load_disk` and the checkpoint files have no wire verb.

## Refusals

Every refusal is a warning on both sinks and leaves the world untouched.

A refused restore carries a `kind`. Pick player-facing words from `kind`, never from `reason`, which is prose for diagnostics:

- `RefusalKind::OtherBuild` — another engine version or a newer format made the save, or another build whose save cannot be loaded here (§ Across a game update).
- `RefusalKind::Unreadable` — the save is missing, garbled or unreadable, or no longer restores (at `load_disk`).
- `RefusalKind::NoHost` — this host keeps no saves.
- `RefusalKind::Recording` — a replay recording is open.
- `RefusalKind::MissingFiles` — files the saved world needs are not there or do not read (`load_disk`, `load_file`); the file is kept.
- `RefusalKind::Other` — any other refusal, such as an unknown slot or full slots.

| code | case |
|---|---|
| `L1560` | `max_slots` is 0 or above 64 (a build error) |
| `L4200` | restore of a name with no slot |
| `L4201` | capture of a new name past `max_slots`; nothing is evicted, recapturing a held name is fine |
| `L4202` | a name that is empty, over 64 characters or outside `[A-Za-z0-9_.-]`; more rules for Checkpoint files |
| `L4203` | the capture failed (the solver or projectile pool could not be encoded); the old slot is kept |
| `L4204` | the slot could not be restored |
| `L4208` | the disk slot or a checkpoint file could not be written or removed (an error; the previous file stays) |
| `L4209` | a disk read was refused, at boot, `load_disk` or `load_file` (see Disk slot, Checkpoint files) |
| `L4210` | a `checkpoint.*` command on an engine built without `.checkpoints(..)` (an error) |

## Disk slot

One held slot can be written to `save/checkpoint.json`, so a Continue survives a quit. This is the Continue slot: its path is fixed, and a game that never calls `persist` never writes it. Several saved worlds are § Checkpoint files.

```rust
use ludion::prelude::*;

fn continue_logic(world: &mut World, _ctx: &SystemCtx) {
    let on_title = false; // read from hashed state
    let checkpoints = world.resource_mut::<Checkpoints>().unwrap();
    // After a capture: keep it across a quit.
    checkpoints.persist("b_to_c");
    // Title screen: offer Continue when the file exists, then:
    if on_title && checkpoints.disk().is_some() {
        checkpoints.load_disk();
    }
    // New game:
    checkpoints.discard_disk();
}
```

- `persist(name)` writes held slot `name` after this frame's captures (the last call wins; an unknown name is `L4200` and writes nothing). `discard_disk()` deletes the file and runs before any `persist`. `load_disk()` is a restore request, so the last `restore`/`load_disk` in a frame wins.
- `disk()` is the file read at boot or last written, as the slot's `CheckpointInfo`. The boot read follows the load's rules: a damaged, unreadable, newer or other-engine file (under `DiskDrift::Refuse` any other build's) is refused at boot, with the same `L4209` and handling, and `disk()` is `None`; a missing file is silent. What only a load finds (a slot that no longer restores, missing files, a loss) leaves `disk()` set until then. `disk_error()` is the last `L4208`/`L4209`, and `disk_refusal()` is the `RefusalKind` of that `L4209`.
- A load is **not consumed**: the file stays, the slot also lands in the store, and `restore(name)` after it works, so dying after a Continue returns to the threshold. The live profile is kept and the clock is rebased as on any restore.
- **The frame never moves back.** A Continue usually runs at a title-screen frame below the slot's: the frame jumps forward to the slot's, so `game_frame` equals the slot's. Input injected for frames in between is dropped; held input stays.
- Disk only on a persisting host (`persist_profile`). Elsewhere `persist` only updates `disk()` and `load_disk()` is `Refused` ("this host keeps no saves"); tests and replays never touch disk.
- **Refusal.** A garbled file, one of another engine version (under `DiskDrift::Refuse`, of another build: component or data schemas, projectile pool), or an invalid name is `L4209` at boot or at `load_disk`, and so is a slot that no longer restores, at `load_disk` only: the file is renamed to `checkpoint.json.bak.<hash>`, `disk()` becomes `None`, and the world is untouched (a loss keeps the file: § Across a game update). A file of a newer format (a newer version wrote it) is refused too but keeps its name, so going forward again finds it; the next `persist` or `discard_disk` moves it to `.bak.<hash>` first. A file that cannot be read is left where it is (`L4209`); the next `persist` or `discard_disk` moves it aside first (to `.bak.<hash>` if it reads by then, else to `checkpoint.json.bak.unread-<n>`). If a backup fails, the file is left in place and each `persist` or `discard_disk` retries it first, writing and deleting nothing (`L4208`, naming the path to move away) until it succeeds. While a recording is open the load is refused (`L4209`) with the file **kept**, the next `persist` or `discard_disk` backing it up first: stop the recording first. The file carries `body_hash` over the bytes of its world (`slot`) and `head_hash` over `name`, `frame`, `scene`, `scene_path`, `authored_names` and `live`; a mismatch is refused as damaged (`Unreadable`), and for a named file at boot. To load a file edited by hand, remove both. A load is also refused, `MissingFiles` naming them, without files the saved world names (which ones: `ludion docs player-profiles` § Suspending a run); the file keeps its name and stays on offer, the next `persist` or `discard_disk` moves it aside first, and putting the files back lets it load. The boot does not check: a disk slot or named file nobody loaded is checked before the first write over it (`discard_disk` too, `discard_file` not). That check reads the collision meshes once (cost: `ludion docs player-profiles` § Suspending a run) and makes no backup for a broken document. A file from another build of the game: § Across a game update.
- `disk()` is **disk input**, like `RunSave::pending()`: a replay and a playback see `None`, and a playback leaves `disk()` as it was. Read it on the title screen, before a recording starts. A continued run cannot be recorded from the loaded state (a recording starts from scene text).
- A write is crash-durable, so a quit mid-write keeps the previous file. A failed write or delete is `L4208`; the next request retries. A `checkpoint.json` that appears after the start is moved to `.bak.<hash>` before the first `persist` or `discard_disk`. So is a `checkpoint.json` or named file another program replaced after this session read or wrote it, before it is overwritten or discarded, once per session and file: with two running copies the last writer wins, and each keeps at most one replaced file.

**Continue policy:** offer `RunSave::pending()` first (the exact quit moment) if its `refusal` is `None`; otherwise tell the player why and offer `disk()` (the last threshold); with `MissingFiles` the run can be tried again once the files are back. A resume can still refuse: read `last_resume()`, then offer `disk()`. Quit versus suspend: a quit that wants the exact moment suspends; a game that only wants a threshold persists at the capture and needs nothing at quit.

## Checkpoint files

A game can keep several whole worlds on disk, one per `save/checkpoints/<name>.json`. A name follows the slot-name rule, may not be a Windows device name before the first `.` (`nul`, `com3.x`), and may not differ only by case from a listed file; `summary` holds at most 256 UTF-8 bytes. Breaking a rule is `L4202` and writes nothing. The case rule depends on the host's file list, so it shows only in `disk_error()` and the log, and a replay does not report it; `load_file` and `discard_file` accept any casing of a listed name. Each file uses the Continue slot's envelope, durable write, backup and refusal. Writing over a refused file, and writing over or discarding one `files()` does not list, backs it up first; if the backup fails, nothing is written or deleted (`L4208`).

```rust
use ludion::prelude::*;

fn save_menu_logic(world: &mut World, _ctx: &SystemCtx) {
    let checkpoints = world.resource_mut::<Checkpoints>().unwrap();
    checkpoints.persist_file("file-1", "Frame 1200"); // the live world
    checkpoints.persist_slot_file("file-2", "b_to_c", "Frame 900"); // a held slot
    // A refused file stays on the menu with its reason. `MissingFiles` can be tried again.
    let refusal = checkpoints.file("file-1").and_then(|f| f.refusal);
    if refusal.is_none_or(|kind| kind == RefusalKind::MissingFiles) {
        checkpoints.load_file("file-1");
    }
    checkpoints.discard_file("old"); // an unknown name is not an error
}
```

- `files()` lists `CheckpointFileInfo { name, refusal, header }` sorted by name: every file read at boot or written since. `refusal: None` means the file passed the boot read; a load can still refuse. `header` is `CheckpointFileHeader { frame, game_frame, scene, slot, summary, build }`, `None` when its envelope does not parse; `summary` is the game's own text.
- **Live or slot.** `persist_file` writes the world at the boundary; it holds no slot and `max_slots` does not apply. `load_file` of it leaves the store alone (`slot` is `None`). A `persist_slot_file` file lands in the store under that slot's name, so `restore(name)` works after it; a full store is `L4201` and the file is kept.
- **Boot.** A persisting host parses every file's envelope, not its world, though it hashes each world to check it. A refused one is reported (`L4209`) and **kept**, listed with its `refusal`, so a menu can show "made by another version". It does not set `disk_error()`.
- **Load.** `load_file` refuses like `load_disk`, with the same `kind`s: a garbled, other-build or unrestorable file is renamed to `<name>.json.bak.<hash>` and leaves the list, unless a migration would lose something (§ Across a game update) (if the rename fails, or the file cannot be read, it stays where it is and listed with its `refusal`, and the next write to it backs it up first); a newer-format file keeps its name and stays listed, the next write to it backing it up first (`discard_file` removes it); while recording the file is kept (`Recording`), the next write to it backing it up first; one whose world names files that are not there is kept and listed (`MissingFiles`); a missing file is `Unreadable`. `last_restore()` names the file.
- **Drain order.** After every capture: `discard_disk`, each `discard_file`, `persist`, then each `persist_file`/`persist_slot_file` in call order, then the last restore. A live write therefore holds the world from before a same-frame restore.
- A host that keeps no saves writes nothing and only updates `files()`. A replay or playback sees an empty list, so read it in a menu, not in the simulation of a recorded run. Files never enter the `WorldHash` or the snapshot.

### Across a game update

`EngineBuilder::checkpoint_disk_drift` says what a disk load does with a file whose **game schema** or **projectile config** differs from this build's, for the Continue file, named files and the suspended run (`ludion docs player-profiles`) alike.

An engine update alone can change the game schema, which holds the engine's built-in components too:
under `Refuse` that alone refuses checkpoint files and run saves your game did not change. The `reason`
names the components that changed, as the engine's or the game's (engine components only one build
uses are listed without blame); a menu picks its words from `kind`
(`CheckpointFileInfo::refusal`, `RestoreOutcome::Refused`, `SuspendInfo::refusal`).

```rust
use ludion::prelude::*;

fn configure() -> EngineBuilder {
    Engine::builder()
        .checkpoints(CheckpointConfig::default())
        .checkpoint_disk_drift(DiskDrift::Refuse) // default: DiskDrift::Migrate
}
```

- **Migrates** (the default): the file goes through the migration `engine.restore` uses. A field added since (give it `#[serde(default)]`) fills from its default; a component added since is simply absent; a bigger projectile pool is taken. A component must restore value for value, apart from fields it gained; a list entry, enum value or number that would change is a loss. A field gained by a struct inside a list fills too, and `filled` names it `items[].field`.
- **Still refused**, as `OtherBuild`: a component or field that is gone or no longer deserializes, a top-level snapshot field this build does not know, solver state without physics settings, a projectile pool that is gone or too small. A renamed field counts as gone, serde alias or not. What other scenes left behind (residue) is checked too; a field one of those records gains, and one filled in a checkpoint a suspended run holds, has no live entity to name: `last_kept_migration()` lists it, by place, record name, component and fields.
- **A file that would lose something is not damaged:** it keeps its name and stays on offer (`disk()`, or its row with the refusal), a build that can read it loads it, and the next write to it backs it up first. Another engine version is refused with a backup. A newer format is refused and left in place.
- **Updating a game:** give a new field a serde default; do not rename or remove what a save uses, or turn an integer into a float (`1` → `1.0` counts as changed): each refuses the save. It is kept, so a corrected build reads it. An older version of the game refuses the new one's saves, and another engine version refuses every save.
- A newly added `skip_serializing_if`, or a `null` that now serializes as absent, refuses the files that hold that value.
- A value a save left out as its default takes the new build's default: nothing detects a changed one, `Refuse` included, since the build stamp holds no default for such a field.
- `Migrate` checks that nothing is lost, not what it means: a new field must keep the old reading at its default (an untagged enum can re-route a value).
- `last_migration()` lists a `RestoreEntry` per migrated component (`filled` names the defaulted fields). It is empty after a file of this build or an in-memory restore, and in a replay.
- After a migrated load, the slot in the store holds this build's shapes, so `restore` and `persist` work as for a file of this build.
- The boot reads follow the switch: by default a schema-changed file is listed with `refusal: None` and the Continue file is not backed up. A file that would **lose** something is found only at load.
- Until a load of it succeeds, another build's file is backed up by the first write over it (`discard_disk` moves it aside too), in every session.
- The profile's type is not part of the build: a resume that loses some of the profile it holds keeps a copy of the run file (`ludion docs player-profiles`).

## Suspend, checkpoint or restart

| you want | use | the file | frame, profile, recording |
|---|---|---|---|
| "Continue" after a quit, the exact moment | `RunSave::suspend` | `save/suspend.json`, consumed on resume | resume is refused while recording |
| back to the last threshold after a death | `Checkpoints::restore` | memory only | all continue |
| "Continue" after a quit, the last threshold | `Checkpoints::persist` / `load_disk` | `save/checkpoint.json`, kept on load | load is refused while recording |
| several saved worlds to choose from | `Checkpoints::persist_file` / `load_file` | `save/checkpoints/<name>.json`, kept on load | load is refused while recording |
| a clean level, every change lost | `SceneSwitch::restart` | none | frame and RNG continue; only `Residue` and carried entities survive |

A slot lives and dies with the process unless it was persisted.

## How a slot is held

A held slot is structured, not JSON: a capture clones each registered component's column plus a typed copy of the resources and entity ids, and a restore installs those columns in bulk. Every registered component must therefore derive `Clone` (`Registry::register` requires it). Only disk files are JSON: `persist` renders the slot as the snapshot document, byte-identical to `engine.snapshot` at the capture frame, and `load_disk` restores a document.

Because a capture reads no component value, a NaN or infinite float does not fail it. It fails the `persist`: `L4208` carrying the `L0007` message, nothing written, the slot kept and restorable in memory. A restore still costs a world rebuild, so budget it for a fade, not for a frame.

## Cost

The targets, on a 5,000-entity scene with physics, are a capture of at most 4 ms and a restore of at most 50 ms. An `#[ignore]` release bench gates them on the pinned boxes against `budgets/checkpoints-*.toml`. A 2,000-soldier skinned crowd with motors is a harder case: on the pinned RTX 3090, a capture takes about 2.7 ms and a restore about 8 ms median, and the next tick costs about 3 ms more than a plain one, so the restore frame is roughly the plain frame plus 8 ms. A restore keeps the font table when the font files are byte-identical. It keeps the navigation grid when the nav config and physics settings are equal and the static colliders match in shape, pose and layers. A restore that changes any of these pays a full rebuild on the next tick. A `carry_resource::<Nav>()` does not change this: the content check decides. On a big scene a restore frame still runs long, so hide it under your fade. A game's `--profile` and `--profile-replay` report the measured window's `checkpoints` section: the median and worst `checkpoint_capture` and `checkpoint_restore` wall time (in-memory only; disk loads and persists are not timed).
