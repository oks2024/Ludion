---
description: Persistent save state: registering the profile type, lenient migration, and run reproducibility
---

# Player profiles

**Scope:** A game's one persistent save document — registering it, mutating it from a system, how it migrates across schema drift, and how it reaches a replay. Authored, read-only game data is data-docs.

A **player profile** is a game's persistent save state — unlocks, knowledge flags, lifetime stats:
the meta-progression that outlives a single run *and* a process restart. Where a data-doc is authored
content the engine only reads, a profile is a **singleton the sim mutates**: your systems read it to
shape a run and write it back when the run ends. You register **one** serde type; the engine loads
`save/profile.yaml` into a `Profile<P>` resource, migrates it leniently across schema drift, and — in
a live host — persists it back to disk.

The word "profile" here means *save state*, never the performance profiler (`ludion profile`, timing
budgets). They never overlap in a game's code.

## Registering the profile type, and the growable contract

A profile type carries the component bound plus **`Default`** — because a profile *load-or-defaults*: a
fresh install has no file, so it starts from `P::default()`. Every field also wants a serde default
(`#[serde(default)]` on the struct is the simplest form) — the **growable-profile contract**. Your save
type grows as the game grows, and a player's accumulated save must survive that drift:

```rust,ignore
use ludion::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The one persistent save, registered with `profile::<SaveState>()`. `#[serde(default)]` is the
/// growable contract: a field added in a later build fills from its default when an older save lacks
/// it, and a removed field is dropped — the save is never rejected for drifting.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone)]
#[serde(default)]
struct SaveState {
    unlocked_crossbow: bool,   // an unlock earned across runs
    runs: u32,                 // a lifetime stat
}

/// The scene's fighter; its starting weapon is derived from the profile at boot, so the
/// profile-at-start reaches the WorldHash through this ordinary hashed component.
#[derive(Serialize, Deserialize, JsonSchema, Default, Clone)]
#[serde(default)]
struct Fighter { weapon: String }

/// The whole pattern: read the profile to shape the run, then write it back when the run ends.
fn play_run(world: &mut World, ctx: &SystemCtx) {
    // (a) On the first tick, stamp each fighter's starting weapon from the profile-at-start.
    if ctx.frame.as_u64() == 0 {
        let unlocked = world.resource::<Profile<SaveState>>()
            .is_some_and(|p| p.get().unlocked_crossbow);
        let weapon = if unlocked { "crossbow" } else { "fists" };
        let entities: Vec<EntityId> = world.entities().collect();
        for e in entities {
            if let Some(fighter) = world.component_mut::<Fighter>(e) {
                fighter.weapon = weapon.to_string();
            }
        }
    }
    // (b) At a run-end condition, record the run and request a save — once (idempotent within a frame).
    if ctx.frame.as_u64() == 90
        && let Some(profile) = world.resource_mut::<Profile<SaveState>>()
    {
        let save = profile.get_mut();
        save.runs += 1;
        save.unlocked_crossbow = true;
        profile.save();
    }
}

fn game() -> EngineBuilder {
    Engine::builder()
        .components(|reg| reg.register::<Fighter>("Fighter"))
        .profile::<SaveState>()
        .system("play_run", play_run)
}
```

Read the profile with `world.resource::<Profile<SaveState>>()` and its `.get()`, mutate it with
`world.resource_mut::<…>()` and `.get_mut()`. Mutating alone does **not** persist — call
`profile.save()` to request a write; the engine drains the request at the frame boundary (like an audio
event). Several `save()` calls in one frame collapse into one write. A save is crash-durable, so a
power loss leaves a whole save; it costs a disk flush on that frame, so save at milestones rather
than every frame. A failed save (`L1122`) keeps the value in memory until the next `save()`; a
`scene.load` discards it, a scene switch does not. The runnable version of this
pattern — two runs on one save directory, the second booting on what the first wrote — is
`crates/ludion/examples/player_profile.rs` (`cargo run -p ludion --example player_profile`).

## Lenient migration: never rejects, never destroys

Loading a profile always succeeds and changes nothing on disk that is not first kept: a persisting
host backs a file up before a `save()` replaces bytes it could not load or fields it dropped. A value
serde accepts but changes (a rounded number, a catch-all enum variant) is not detected. The
migration report (`Engine::profile_migration()`, printed to stderr by `ludion::run` at boot) tells
you what the load did:

- **Fields the type gained** (the file lacked them) are filled from their defaults — reported, not an
  error.
- **Fields the type lost** (the file still had them) are dropped — reported, not an error. The load
  writes nothing; the next `save()` first copies the file to `save/profile.yaml.bak.<hash>`. If the
  copy fails, nothing is written and `L1122` names the path.
- Both lists name a nested field by its dotted path (`inner.b`), and a field of a list element as
  `weapons[].level`. A list that lost elements is dropped as a whole; a list that only came
  back in another order is no loss, though a very long one may still be reported, which costs one
  extra copy. An object or a list that comes back as something else (`null`, a plain value) is
  dropped too, also when only its form changed, at the cost of one extra copy.
- **A file that cannot be honored at all** — a malformed envelope, a field whose *type* changed so it no
  longer deserializes, or a `format:` newer than this build reads — is **backed up** to a content-hashed
  sibling `save/profile.yaml.bak.<hash>` and a fresh `P::default()` starts, with an `L1121` warning. The
  player's bytes are preserved in the backup; the game always boots. (`ludion explain L1121`.) The
  backup happens in a persisting host (`ludion::run`); a test or replay reports the same `L1121` with an
  empty `backup` and leaves the file in place. A file that cannot be read stays where it is at load; the
  next `save()` moves it aside before writing (to `.bak.<hash>` if it reads by then, else to
  `profile.yaml.bak.unread-<n>`). A folder at that path is never moved. If the
  backup itself fails, the file is left in place and nothing replaces it: each `save()` retries the
  backup first and reports `L1122`, naming the path to move away, until it succeeds.
  A file that appears after the start (a synced folder still arriving) is moved to `.bak.<hash>`
  before the first save. So is a file another program replaced after the game read or wrote it,
  once per session and file: with two running copies the last writer wins, and each keeps at most
  one replaced file.
  A start waits about 250 ms in all for player files another program holds locked (a scanner, a
  sync client); a later load that reads one waits about 250 ms of its own.

`format:` is the engine's envelope version: it protects a save from an older **engine**, not from an
older build of your game, which loads a newer save by dropping what it does not know (and copying
the file before it saves).

This is the one place a profile deliberately diverges from a data-doc: an authored doc that drifts is a
hard `L1119`/`L1120` an agent must fix, but a *player's* save must migrate, not brick the game.

### Renaming a field or a variant

Keep the old name readable with `#[serde(alias = "…")]`:

```rust,ignore
#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(default)]
struct SaveState {
    #[serde(alias = "coins")]
    gold: u32,
}
```

The value is kept and written back as `gold`. The report still lists `coins` as dropped and `gold`
as filled, so the file is copied before the first save.

### Telling the player

`world.resource::<ProfileLoad>()` holds the report of the last load from disk, as
`migration().entries`. A restore or a scene switch keeps it. A replay sees an empty report, so read
it before a recording starts.

## Infinite floats and NaN

A save writes one as `null`. A field whose type reads that `null` back as the same value (its own
`deserialize_with` turns `null` into `+inf`, say) holds it like any other value. The rest is about a
value that the type does not read back from its own save:

- **A save waits.** While any field holds one, `save()` writes nothing and the file stays as it was.
  `L1122` names each field once, and `Engine::profile_save_error()` stays set until a save succeeds.
- **The game keeps it.** The value rides scene switches, restarts, checkpoint restores and playbacks.
- **A recording, snapshot or suspended run cannot.** It loses the value, so a replay can part from
  the run, and a resume holds the default (`None` for an `Option`) that the next save writes.
  Starting a recording warns, naming the fields; so does `suspend()`, once per field.
- **A default may not hold one:** the engine refuses to build (`L1326`). For "no record yet", use
  `Option<f32>` and `None`.
- **A load gives up that value alone.** A number too large for its field (`1e39` in an `f32`), or a
  `null` where the type wants a float, takes the default's value, listed as filled; the file is
  copied to `.bak.<hash>` before it is next written. A value inside a list or map that the default
  lacks has nothing to take, so the whole file is backed up and reset (`L1121`).
- A `null` in an `Option<f32>` stays `None`: a file written by an older build may have lost an
  infinity that way.

A `#[serde(skip)]` field is in no save, recording or snapshot, so what the simulation reads must not
depend on it.

## Location and the save envelope

The profile lives at `<save_root>/save/profile.yaml`. The save root defaults to the project root —
the scene's own directory, the same root every asset resolves against — but
`EngineBuilder::save_root(path)` moves it, so a read-only content directory and a writable save
directory can be separate. `profile_path` stays relative to the save root; override it with
`EngineBuilder::profile_path("saves/slot.yaml")`. The file is the canonical `kind:` envelope every
data-doc uses, with `kind: profile`. A profile type with a top-level `format` or `kind` field is
refused when the engine is built (`L1257`) — rename it:

```yaml
# checksum: fe8ca1a23bc30398
format: 1
kind: profile
unlocked_crossbow: true
runs: 7
```

A file that does not match its first line (edited, cut short, damaged) loads what can be read, reports
`ProfileMigrationEntry::ChecksumMismatch` (`L4344`), and is copied to `.bak.<hash>` before the next
save. To edit by hand without the report, delete that line. A tool that rewrites the file may drop it:
the file then loads unchecked and the next save writes a new one.

`profile` is an **engine-owned** kind: the content-root doc walk and `--check-docs` skip it (the profile
loader owns it, exactly as the asset cache owns `mesh`/`voxel`), so a game with a saved profile beside
its data-docs still validates clean.

## Reproducibility: a run is `(seed, profile-at-start, inputs)`

A profile reaches the `WorldHash` only through the components your systems derive from it — but that is
enough to change the whole run, so a replay must reproduce the *exact* profile the recording started on.
It does: the **profile-at-start travels inside the recording** (the `.lrp` header) and inside every
snapshot keyframe, so a committed session reproduces its trace bit-for-bit on a machine whose on-disk
`save/profile.yaml` differs or is absent — the embedded profile wins over disk. `save()` requests are a
pure function of the sim, so a replay *regenerates* the identical save log and it is **never recorded**
(the audio contract), and a `ludion dev` snapshot→restore preserves unsaved in-memory profile changes
exactly. Disk writes happen in **exactly one mode** — a live host run (`ludion::run`, including
`--record`); a replay, `--check-docs`, `--profile`, or a test leaves persistence off, so none ever
clobbers your real save.

## Suspending a run

`Engine::builder().run_save()` installs a `RunSave` resource. A system calls `suspend()`, `resume()`
or `discard()`; `pending()` reports the `SuspendInfo` (frame, scene name, build stamp) read at boot
or just written, and `last_resume()` the `ResumeOutcome` (`Resumed` or `Refused`).

- **Drain order:** at the frame boundary, after the profile save and before a shutdown or scene
  switch: discard, then suspend, then resume. A suspend in a quit or switch frame captures the
  departing world. When the suspend fails, a resume of the same frame is refused (`Other`), with the
  suspend's cause in the reason.
- **The file:** `save/suspend.json`, written crash-durably, an envelope (format, build stamp,
  request frame, scene name) around the untouched `engine.snapshot` document. The stamp is the
  engine *version*, a prose-stripped hash of the registered component and data-doc schemas (the
  engine's built-ins included), and a hash of the builder's `ProjectileConfig` (none without a
  pool). Two engine revisions with the same version and schema are not told apart.
- **An engine update alone can refuse a run save:** a built-in component it changes is part of the
  stamp. `reason` names the components that changed, as the engine's or the game's, and lists the
  engine components only one build uses (a feature switched on or off) without blaming either (a
  file that holds no component hashes, or a change to a data doc or a default value, names none). A menu picks
  its words from `SuspendInfo::refusal` or `ResumeOutcome::Refused { kind, .. }`, not from `reason`.
- **Refused resume:** another engine version, a newer envelope format, a damaged or unreadable
  file, a run of another build that would lose something (under `DiskDrift::Refuse`, any), or no
  file refuses with `L1401`. Every loss refuses: a projectile pool the build cannot hold (none configured, or
  capacity below the snapshot's high-water mark) and solver state without physics settings
  included. Nothing is restored, the run continues, and `last_resume()` is `Refused { kind, reason }`.
  `kind` is `OtherBuild` (another build or a newer format), `Unreadable`, `MissingFiles`,
  `Recording` or `Other` (the file could not be set aside, changed while it was being resumed, or a
  suspend just failed). While the session is recorded (`--record` or a `RunRecording`) a resume is
  refused (`Recording`).
- **Across a game update:** the run of another game build of the same engine version resumes when
  nothing is lost, by the rules of checkpoint files (`ludion docs checkpoints` § Across a game
  update), and `last_migration()` names the filled fields. Checkpoints inside a run are converted
  with it, and one that cannot be refuses the run by name. A refused run is `OtherBuild` and keeps
  its name; the next `suspend()` or `discard()` backs it up first. A loss is found at the resume,
  not at boot: a later build is offered the file again. A game version from before this change
  moves a newer version's run to a `.bak` file when it resumes, suspends or discards. A resume
  takes the file, so a crash before the next suspend loses the run, and so does a quit the game asks
  for itself, or a close the game does not answer with a suspend.
- **When the player closes the game:** `suspend()` on `Shutdown::closing()`, only during a run
  (`ludion docs running` § Saving when the player closes the game).
- **Checkpoints in a run:** a game without `.checkpoints(..)` refuses a run that holds them
  (`OtherBuild`; the file is kept).
- **Missing files:** `resume()` first checks the files the saved world and its held checkpoints
  name. It is refused (`MissingFiles`, the files named) without a mesh a collider needs, a terrain,
  a playing sequence or a path something is moving along right now, or a texture, model or other
  drawn file that was there at the suspend. A path a later key of the sequence names counts as
  drawn. `missing_files` in the envelope lists the drawn files already absent; a save from an older
  build has no list, so a missing drawn file does not refuse it. The run keeps its name and stays on
  offer: put the files back and `resume()` again. A run nobody tried to load since the boot is
  checked once, before the first `suspend()` or `discard()` over it, and backed up if it would not
  load. It is refused the same way, the file and its error named, when a registered document, or a
  mesh or terrain the world stands on, does not read; a collider mesh already broken at the suspend
  makes the run wait for its repair. A run nobody tried to load gets no backup for a broken
  document. A load from disk reads each collider mesh the world stands on twice, so a large one
  makes it longer: roughly 0.4 to 0.8 s more per 10 MB (release build, 16-core desktop); the check
  before the first write over an unloaded run reads them once. Not checked: sounds, a mesh
  document's texture maps, fonts, and files only objects remembered from another scene need.
- **What happens to a refused file:** another engine version's, a garbled or a damaged one is
  renamed to `suspend.json.bak.<hash>`. Another game build's, a newer format or a file that cannot
  be read stays under its name. The boot reads it too: `L1401`, nothing moved, and
  `pending().refusal` says why (`pending()` is `None` when the envelope does not parse), so a menu
  can tell the player before offering to resume.
- **Trying a backup again:** close the game, move any `suspend.json` away, rename the backup to
  `suspend.json`, start the game. It loads only in a build that can read it, and a damaged file stays
  refused. The engine never deletes a backup, so they add up, each as large as the run: deleting old
  ones is up to the player or the game.
- **Never written over unkept:** `suspend()` and `discard()` first back up a file that is refused,
  unread, or changed since this session read or wrote it (a synced folder can bring one in). If the backup
  fails, nothing is written or deleted (`L1400`, naming the path to move away).
- **Checksums:** `body_hash` covers the bytes of `snapshot`, `head_hash` the envelope's `frame`,
  `scene` and `scene_path`; a mismatch reads as damaged. A file without one is not checked against
  it: to load a file edited by hand, remove both.
- **A resume restores in place:** the world is rebuilt as on `engine.restore`, held keys and pending
  injected input are cleared (the next key-down is a fresh press edge), the file is deleted and
  `pending()` is `None`: one suspend gives one resume. The file is renamed to
  `suspend.json.resuming` before the restore, so a failed delete cannot give a second resume. If
  what was renamed is not what was read (a synced folder replaced it), it goes back, not over a file
  there (without hard links, checked just before the rename), and the resume is refused; `resume()`
  again loads it. A `.resuming` found at a persisting boot is kept as
  `suspend.json.resuming.bak.<hash>`, with an `L1401`: a resume did not finish, its
  file could not be deleted afterwards, a run that changed mid-resume could not go back, or
  another copy of the game is resuming now. The host's run state (paused, stepping) and speed are kept, so a
  resume inside `sim.step` still ends after its ticks. A shutdown or scene switch requested in the same frame as a resume is
  dropped with the title world. Music and loops stop as on any rebuild; the game restarts them.
- **Persistence:** only a live host (`persist_profile`) reads, writes or deletes; a test or replay
  logs each request in `Engine::run_save_log` and a non-persisting resume changes nothing. A failed
  write or delete is `L1400` and the run continues. The new file is written in full before the old
  one moves, so a write that cannot be made leaves the old file in place. When the last rename
  fails after a backup, the old file is put back under its name. Only if that fails too, or another
  file has appeared there, is it in the backup alone, and `pending()` is `None`.
- **Profile:** the resume installs the snapshot's profile (the restore rule), so do not write the
  profile between a suspend and its resume; `discard()` when a new run starts. A resume that loses part
  of it (a dropped field, a value given up, a profile the game cannot read or no longer registers)
  first keeps the run file as `suspend.json.bak.<hash>` and warns (`L1121`); if that copy fails, the
  resume is refused (`RefusalKind::Other`) and the run stays.

To roll back to the last threshold after a death with the profile, frame and recording kept, use `Checkpoints` (`ludion docs checkpoints`), not a suspend.

Example: `cargo run -p ludion --example run_save`. A run recording across a suspend (it ends at the suspend; `resume()` while recording is refused) is `ludion docs replays`.

## Non-goals (and their triggers)

- **One slot.** There is a single `save/profile.yaml`, not save slots. Trigger to revisit: a second
  person plays the same install. Several saved worlds are a different thing:
  `ludion docs checkpoints` § Checkpoint files.
- **No cloud/Steam sync, no encryption/anti-cheat.** Text-is-truth applies to saves — a profile is
  plain canonical YAML you can read and diff. Trigger: none foreseen for the prototype (anti-cheat is a
  whole-engine non-goal).
- **No preserved-unknown-fields across a re-save.** Canonical emit writes only the current type's
  fields, so an older build that re-saves a newer file would drop the newer fields — which is why a
  newer `format:` is backed up rather than silently downgraded. Trigger: a real need to round-trip
  forward-compatible fields.

## Next

- `ludion docs replays` — recording a run in the game, playing it back, game identity.
- `ludion docs data-docs` — game data as validated text.
- `ludion docs scene-transitions` — moving between districts mid-run.
- `ludion docs verify-loop` — the `cargo test` verification loop.
- `ludion docs scene-format` — the strict-YAML scene document.
