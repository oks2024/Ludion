//! The engine snapshot document: capture (`engine.snapshot`) and restore (`engine.restore`).
//!
//! A snapshot is a self-describing JSON document carrying everything needed to reconstruct the exact
//! sim state (architecture §8): the canonical world serialization (live entities, each with its
//! `(index, generation)` and its registered components in registration order), the RNG state, the
//! frame index, the run-state, the speed, and the scene reference and seed. It doubles as the replay
//! keyframe format.
//!
//! **Restore is exact for the observable world:** the reconstructed world enumerates and hashes
//! identically to the one snapshotted (same live `(index, generation)` set, same components), and the
//! RNG continues from the same state. Held input **is** captured (the additive `input` field:
//! keys, buttons, cursor, sticks), and so are the **pending future-frame injected inputs** (the
//! additive `pending_input` field, the script's unapplied tail), so an `input.inject` addressed to a
//! later frame still fires after a restore (see
//! [`SimDriver::set_pending_input`](ludion_sim::SimDriver::set_pending_input)). The generational allocator **is** restored
//! with full fidelity — dead-slot generations and free-list order — via the additive `allocator`
//! field, but only when the live-entity set alone cannot reproduce it (a world with recycled or gap
//! slots); a clean snapshot omits the field and is byte-identical to before. This keeps id allocation
//! deterministic across a restore (a stale handle stays a reported error, and a replay seek's
//! post-restore spawns mint the same ids the uninterrupted run would). The allocator state is invisible
//! to the world hash.
//!
//! The session's live **data-doc reload log** rides the same additive precedent (the `doc_reloads`
//! field): a restore adopts it and re-applies each reload off-disk over the freshly-walked stores (the
//! way a scene switch does), so a replay-seek keyframe landing after a live reload — or a scene switch
//! performed after a restore — reproduces the reloaded docs instead of rebuilding from possibly-changed
//! disk (audit finding 2.1). The log holds one entry per document (latest text, reload count) and the
//! restore reproduces each store's `generation()`. A reload-free session omits the field and is byte-identical to before;
//! an older snapshot without it restores with the pre-fix clean-disk rebuild. Invisible to the world
//! hash (the `DocStore` it feeds is a resource).
//!
//! The **render extent** rides along (the `render_extent` field): it is sim input, so a restore, and
//! a replay seek landing on a keyframe, runs at the extent the capture had, bypassing the host's
//! render-scale check. An older snapshot without it leaves the host's extent alone.
//!
//! The **rigid-body solver state** rides the same precedent (the `physics` field), with one
//! difference: it is opaque text — base64 of a binary codec — because a structured JSON value cannot
//! hold every field the solver keeps, and `serde_json` would write raw bytes as an array of numbers.
//! A session with no physics world omits it and serializes byte-identically to before the field
//! existed; a restore into a session that *had* one, from a document without it, drops the world
//! rather than continuing with stale bodies. Invisible to the world hash — the solver is a resource,
//! and what reaches the hash is the pose and `Velocity` the mirror writes back into components.
//!
//! The session's **scene residue** — what each visited scene kept behind — rides the same precedent
//! (the `residue` field): a restore adopts it, so a return, or a replay-seek keyframe landing after
//! one, re-applies exactly what the snapshotted session had captured instead of arriving at a scene
//! that has forgotten every earlier visit. A game that marks nothing keeps an empty map, omits the
//! field, and serializes byte-identically to before; an older snapshot without it restores as no
//! residue. Invisible to the world hash — residue is session state, not world content.
//!
//! The `arrived_by_restart` fact of the `SceneSwitch` resource rides along (the field of that name):
//! a snapshot taken on the boundary a restart landed would otherwise restore it false, and a seek
//! would then run the next tick differently from the live session. Omitted when false, so existing
//! snapshots serialize byte-identically.
//!
//! The loaded scene's **`physics:` block** rides the same precedent (the `scene_physics` field,
//! additive and distinct from the solver-bytes `physics` field above): a restore adopts it and
//! rebuilds the schedule with it, so a `ludion dev` restart into a fresh engine that never loaded
//! the scene still steps physics, and a scene switch performed after a restore governs by the
//! arriving district's own block. A block-free session omits it and serializes byte-identically to
//! before the field existed; an older snapshot without it restores as no block. `SNAPSHOT_FORMAT`
//! stays 1.
//!
//! The live **spatial index** (`spatial_index`) rides it too, as its filed entries: a system scheduled
//! before `spatial_rebuild` reads the index the previous tick filed, from poses the snapshot no
//! longer holds, so only carrying the entries makes the first tick after a restore read what the
//! uninterrupted run read. A game that never ran the rebuild omits it; an older snapshot restores
//! with no index, which reads empty until the first rebuild. An entry whose center or shape is
//! non-finite (a game wrote a NaN pose onto a collider) is not carried: JSON has no such number,
//! and the whole restore would fail on it. A resource, invisible to the world hash.
//!
//! The **animation-event walk record** (`animation_walk`) rides the same precedent: where the last
//! `animation_events` walk stopped, so a restore resumes it instead of re-deriving a window. A
//! session that never ran the system omits it; an older snapshot restores with no record, which is
//! the walk's "already running when first seen" rule; one captured on an early starter's start tick
//! fires that clip's `t = 0` event again on the first walk after the restore. A resource,
//! invisible to the world hash.
//!
//! The **follower motions** (`follower_motions`) ride it too: a `speed: 0` path follower picks its
//! facing from last tick's `s`, so carrying the last tick's motions makes the first tick after a
//! restore face as the uninterrupted run did. A session with no posed follower omits it and
//! serializes byte-identically to before the field existed; an older snapshot restores with none.
//! A resource, invisible to the world hash.
//!
//! The **projectile pool** (`projectiles`) and the 3D **spatial index** (`spatial_index_3d`) ride it
//! the same way: the pool as its config plus a base64 blob of the pool and its last events (so a
//! reader scheduled before `projectiles_step` sees the same previous-tick events), the index as its
//! built items. A game without a pool, or that never ran `spatial3d_rebuild`, omits the field and
//! serializes byte-identically to before it existed. The pool is hashed (`WorldHash` rule 6); the
//! index is a resource, invisible to the hash.
//!
//! The **checkpoint store** (`checkpoints`) rides it as each held slot's own snapshot document plus
//! the last restore's outcome, so a replay keyframe, an `engine.restore` and a run-save resume
//! reinstall the slots a later restore asks for. A session restore replaces the engine's store with
//! it; a store-free session omits the field. The slot digest in the `WorldHash` covers the slot
//! metadata, not these documents.
//!
//! **Presentation entities** (`Plan/presentation-state.md`) ride the same way: the `presentation`
//! entity list and, only when the live set cannot reproduce it, `presentation_allocator`. A world
//! without presentation entities omits both and serializes byte-identically to before.

use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode};
use ludion_core::ids::EntityId;
use ludion_core::rng::DeterministicRng;
use ludion_core::time::{FrameIndex, GameClock};
use ludion_ecs::{ColumnCopy, Registry};
use ludion_physics::PhysicsWorld;
use ludion_protocol::command::RenderSizeParams;
use ludion_protocol::replay::{ReplayExtent, SceneRef};
use ludion_protocol::restore::{RestoreEntry, RestoreReport};
use ludion_scene::{SceneLayer, ScenePhysics, ScenePhysicsSpace, validate_physics};
use ludion_sim::actions::{ActionState, InputGesture, PhysicalInput};
use ludion_sim::{DriverRestore, InputScript, InputState, RunState, Speed};
use ludion_spatial::SpatialIndex;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use crate::animation_events::AnimationWalk;
use crate::checkpoints::{KeptMigration, KeptPlace, Slot, SlotBody};
use crate::engine::{Engine, RestoredWorld};
use crate::path_follow::{FollowerMotionEntry, FollowerMotions};
use crate::restore_observer::RestorePhase;

/// The snapshot document format version (bumped on any breaking shape change).
const SNAPSHOT_FORMAT: u32 = 1;

/// The full engine snapshot document (serde shape of the `snapshot` payload).
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct SnapshotDoc {
    /// Format version marker ([`SNAPSHOT_FORMAT`]).
    format: u32,
    /// The engine build that produced the snapshot.
    engine_version: String,
    /// The frame the snapshot was taken at.
    frame: u64,
    /// The run-state at snapshot time.
    run_state: RunState,
    /// The wall-clock pacing factor at snapshot time.
    speed: f64,
    /// The render extent at snapshot time. Sim input (a game reads it as `RenderExtent`), so a
    /// restore, and a replay seek landing on a keyframe, runs at the extent the capture had. Optional
    /// and additive: a snapshot without it leaves the host's extent alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    render_extent: Option<ReplayExtent>,
    /// The seed the world was instantiated with.
    seed: u64,
    /// The scene reference (path or inline), when one is loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene: Option<SceneRef>,
    /// The loaded scene's `name:` field (authoring metadata; not world content). Optional and
    /// additive, so a snapshot from a build that predates it still restores (as no scene name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene_name: Option<String>,
    /// The player profile at snapshot time, as canonical `kind: profile` text, or `None` if the game
    /// registered no profile. Optional and additive (the `scene_name` precedent), so a profile-free
    /// snapshot serializes byte-identically to before this field existed. On restore the profile is
    /// installed from **this** text, not re-read from disk — a restore is an exact continuation, so a
    /// `ludion dev` snapshot→restart→restore preserves unsaved in-memory changes and a replay seek
    /// (which reconstructs from a keyframe) installs the same profile-at-start (Phase 16 / E5,
    /// decision 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    /// The rigid-body solver state at snapshot time — base64 of the binary codec
    /// [`PhysicsWorld::to_bytes`] writes — or `None` when the session has no physics world. Optional
    /// and additive (the `profile` precedent), so a physics-free snapshot is byte-identical to what
    /// it was before this field existed and an older document restores as no solver.
    ///
    /// Opaque text rather than a structured field because the solver's state is closed by its own
    /// type: building a JSON value out of it fails on the narrow phase's 128-bit masks. That makes
    /// the blob readable only by a build with the same solver pin and codec major version, which is
    /// what `L3033` reports and why a pin move is a snapshot-format event
    /// (`Plan/physics.md` W1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    physics: Option<String>,
    /// The loaded scene's `physics:` block at snapshot time, or `None` for a bare engine or a
    /// scene that never declared one. Optional and additive (the `physics`/`profile` precedent), so
    /// a block-free snapshot is byte-identical to before this field existed, and an older document
    /// restores as no block — matching a scene that never opted in.
    ///
    /// Carried because restore rebuilds a world **without** re-reading scene text (`snapshot`/
    /// `restore` are text-free, unlike `scene.load`): the block is session configuration, and this
    /// is the only place it can ride across a restore, including a `ludion dev` restart into a
    /// fresh engine that never loaded the scene.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scene_physics: Option<ScenePhysicsDoc>,
    /// Where the last `animation_events` walk stopped, or `None` for a session that never ran it.
    /// Optional and additive (the `physics` precedent): a restore resumes the same walk, so a `t: 0`
    /// event is neither lost nor fired twice across it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    animation_walk: Option<AnimationWalk>,
    /// The spatial index's filed entries, or `None` for a session that never ran
    /// `spatial_rebuild`. Optional and additive (the `animation_walk` precedent): a restore refiles
    /// them, so a reader scheduled before the rebuild sees the index it saw uninterrupted.
    /// `Some(vec![])` stays distinct from `None` — the unrun-collider report keys on the resource.
    /// An entry with a non-finite center or shape is left out (JSON has no such number, so it
    /// would fail the whole restore); the next `spatial_rebuild` files it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spatial_index: Option<Vec<ludion_spatial::Entry>>,
    /// The last `path_follow` tick's per-follower motions, or `None` when no follower has been
    /// posed. Optional and additive (the `animation_walk` precedent): a `speed: 0` follower picks
    /// its facing from last tick's `s`, so the first tick after a restore needs it to match the
    /// uninterrupted run. An entry with a non-finite float is left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    follower_motions: Option<Vec<FollowerMotionEntry>>,
    /// The projectile pool, or `None` for a game that configured none. Optional and additive (the
    /// `physics` precedent): a restore re-creates the pool slot for slot, so in-flight shots, their
    /// generations and the free list continue as in the uninterrupted run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    projectiles: Option<ProjectilesDoc>,
    /// The `spatial3d` index's built items, or `None` for a session that never ran
    /// `spatial3d_rebuild`. Optional and additive (the `spatial_index` precedent): a reader
    /// scheduled before the rebuild sees the index it saw uninterrupted. Items are finite by
    /// construction, so none is filtered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spatial_index_3d: Option<Vec<ludion_spatial::spatial3d::Item>>,
    /// The RNG state — restored verbatim so the sequence continues identically.
    rng: DeterministicRng,
    /// The gameplay clock — how much of the frame count the game had held out of its own time, and
    /// whether the captured frame itself was held. Restored verbatim (the `rng` precedent): a
    /// session captured mid-freeze resumes frozen, with gameplay time exactly where it stopped.
    /// Omitted from the document entirely when it holds nothing, so every snapshot of a game that
    /// never freezes — which is every snapshot written before this field existed — is byte-identical
    /// to what it was, and an older document restores as an unheld clock.
    #[serde(default, skip_serializing_if = "GameClock::is_zero")]
    game_clock: GameClock,
    /// The held input at capture — keys, buttons, cursor and sticks. Restored verbatim (the
    /// `game_clock` precedent), so a restore or seek continues with the input the capture had
    /// instead of releasing everything. Omitted when idle, so a snapshot of an untouched session —
    /// every snapshot written before this field existed — is byte-identical to what it was, and an
    /// older document restores idle. Never hashed: the state is a resource.
    #[serde(default, skip_serializing_if = "InputState::is_idle")]
    input: InputState,
    /// The injected events addressed to frames the snapshot has not run — the driver's script past
    /// its cursor. Restored verbatim (the `input` precedent), so an `input.inject` for a later frame
    /// survives a restore or a `ludion dev` restart. Omitted when empty, so every snapshot written
    /// before this field existed is byte-identical to what it was, and an older document restores
    /// with no pending events. Never hashed.
    #[serde(default, skip_serializing_if = "InputScript::is_empty")]
    pending_input: InputScript,
    /// The live `Actions` gesture state — every input mid-hold, mid-double-tap or latched. Restored
    /// by `engine.restore` and a replay seek (the `input` precedent), so a hold keeps going instead
    /// of latching until a fresh press. Omitted when idle, so a snapshot of a session with no
    /// gesture in flight is byte-identical to before this field existed, and an older document
    /// restores idle. Never in a checkpoint slot, never hashed: the state is a resource.
    #[serde(default, skip_serializing_if = "ActionState::is_idle")]
    #[schemars(with = "Vec<(PhysicalInput, InputGesture)>")]
    actions: ActionState,
    /// The player's input-binding overrides as canonical `kind: input-bindings` text, present only
    /// when they differ from the at-start overrides (the `profile` precedent). Absent restores the
    /// at-start overrides. Never in a checkpoint slot, never hashed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    input_bindings: Option<String>,
    /// The settings the `SettingsView` shows as canonical `kind: settings` text, present only when
    /// they differ from the defaults. A restore installs the view only — never quality,
    /// anti-aliasing, the window or the disk. Never in a checkpoint slot, never hashed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings: Option<String>,
    /// A key capture in progress and the last one's result, present only when a capture is open or
    /// the result is not `Idle`. Restored only by `engine.restore` and a replay seek; a run-save
    /// resume keeps an open one as cancelled, and a checkpoint restores none. Never hashed, and
    /// left out of the wire schema: opaque to clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    input_capture: Option<Value>,
    /// The level file the world came from, present only in a recording's keyframe
    /// ([`capture_keyframe`]): `engine.restore` of one adopts it, so the world hashes as the
    /// run's did. Left out of the wire schema: opaque to clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    scene_path: Option<String>,
    /// That the world holds no own edit of its based scene ([`Engine::base_unedited_mark`]),
    /// present only in an `engine.snapshot` ([`capture_for_client`]). Any value is accepted, so an
    /// unreadable one never refuses a restore. Left out of the wire schema: opaque to clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    base_unedited: Option<Value>,
    /// The scene file the world came from: the one the session holds its `base:` record of, else
    /// a plain scene's. Under the same terms as `base_unedited`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    base_scene: Option<Value>,
    /// The nav settings, present only when they differ from the builder's: a setting the game
    /// changed at run time. Absent restores the builder's. Left out of the wire schema: opaque to
    /// clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    nav_config: Option<Value>,
    /// The cover settings, as [`nav_config`](Self::nav_config).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    cover_config: Option<Value>,
    /// The perception settings, as [`nav_config`](Self::nav_config).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    perception_config: Option<Value>,
    /// The live entities, in ascending slot-index order, with their components.
    entities: Vec<EntityDoc>,
    /// The full generational-allocator state (dead-slot generations + free-list order), present
    /// **only when** the live-entity list cannot reproduce it — i.e. a world with recycled or gap
    /// slots. Optional and additive (the `scene_name`/`profile` precedent): a clean snapshot omits it
    /// and serializes byte-identically to before this field existed, and an older snapshot that
    /// predates it restores via the live-set fallback ([`ludion_ecs::World::restore_entities`]).
    ///
    /// This is what makes id allocation deterministic across a restore: without it, a slot recycled
    /// before the snapshot comes back re-issuable at generation 0, so the next spawn mints an
    /// `EntityId` bit-identical to a pre-restore stale handle (a silent alias). With it, a replay
    /// seek's post-restore spawns mint exactly the ids the uninterrupted run would. Excluded from
    /// `WorldHash` by construction (the hash visits only live slots).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allocator: Option<ludion_ecs::AllocatorState>,
    /// The live sim slot indices, earliest spawn first, present **only when** that order differs
    /// from slot order (a slot reused after a despawn). Optional and additive (the `allocator`
    /// precedent): a clean snapshot omits it, and an older snapshot restores in slot order. Physics
    /// feeds its solver in this order, so it must survive a restore. Never hashed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spawn_order: Option<Vec<u32>>,
    /// The live presentation entities (`Plan/presentation-state.md`), in ascending slot-index
    /// order, with their components. Optional and additive (the `doc_reloads` precedent): a world
    /// with none omits it and serializes byte-identically to before this field existed, and an
    /// older snapshot restores with no presentation entities.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    presentation: Vec<EntityDoc>,
    /// The presentation allocator's exact state, present only when `presentation` cannot reproduce
    /// it (the `allocator` precedent), in indices relative to the presentation range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    presentation_allocator: Option<ludion_ecs::AllocatorState>,
    /// This session's game data-doc reloads applied before the snapshot, one entry per document in
    /// first-appearance order with its latest text and reload count. Carried
    /// so a restore re-applies them off-disk (the way a scene switch does) rather than rebuilding the
    /// `DocStore`s from possibly-changed disk: a replay-seek keyframe landing after a live reload, or a
    /// scene switch after a restore, then reproduces the reloaded docs cross-machine (audit finding
    /// 2.1). Optional and additive (the `allocator`/`profile` precedent): a session with no live reload
    /// omits it and serializes byte-identically to before this field existed, and an older snapshot
    /// without it restores with the pre-fix behavior (a clean disk rebuild). Never hashed — the
    /// `DocStore` it feeds is a resource.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    doc_reloads: Vec<DocReloadDoc>,
    /// What each scene visited this session kept behind, in ascending scene-key order — carried so a
    /// restore (or a replay-seek keyframe) landing *after* a return reproduces the residue the
    /// snapshotted session had captured, rather than returning to a scene that has forgotten every
    /// earlier visit. Optional and additive (the `doc_reloads` precedent): a residue-free session — a
    /// game that marks nothing — omits it and serializes byte-identically to before this field
    /// existed, and an older snapshot without it restores as empty residue. Never hashed: residue is
    /// session state, not world content (the arriving world it rebuilds *is* hashed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    residue: Vec<SceneResidueDoc>,
    /// Whether the world was rebuilt by a scene restart on the boundary this snapshot was taken at
    /// (`SceneSwitch::arrived_by_restart`). Additive (the `residue` precedent): omitted when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    arrived_by_restart: bool,
    /// The checkpoint store: every held slot as its own snapshot document, and what the last
    /// restore did. Additive (the `residue` precedent): omitted with no slot and no last restore,
    /// and never present inside a slot's own document. A session restore installs it over the
    /// engine's store; an older snapshot without it restores as an empty store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    checkpoints: Option<crate::checkpoints::CheckpointsDoc>,
    /// The host's `sequence.seek` stash: the last `sequence.play`'s player and the snapshot taken
    /// right after it spawned. Additive (the `checkpoints` precedent): omitted with no play, and
    /// never present inside the stash itself or a checkpoint slot. A session restore installs it;
    /// an older snapshot without it restores with no stash. Never hashed: host session state
    /// derived from the world at the play frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sequence_seek: Option<SequenceSeekDoc>,
    /// Top-level fields this build does not define, kept only so a restore can report them. Never
    /// written: capture leaves it empty, so the document stays byte-identical.
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(skip)]
    unknown: BTreeMap<String, Value>,
}

/// The snapshot's `sequence_seek` field: a played sequence and the world it started from.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct SequenceSeekDoc {
    /// The player entity the play returned.
    player: ludion_core::ids::EntityId,
    /// The engine snapshot taken right after the player spawned.
    snapshot: Value,
}

/// The snapshot's `projectiles` field: the pool's config and its bytes.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct ProjectilesDoc {
    config: crate::ProjectileConfig,
    /// Base64 of the pool's codec bytes followed by the last tick's events' bytes.
    state: String,
}

/// The snapshot's `scene_physics` field: the serde shape of a loaded scene's `physics:` block
/// ([`ScenePhysics`]), which carries no serde derive of its own (`ludion-scene` boundary rule —
/// see the crate docs).
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct ScenePhysicsDoc {
    space: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gravity: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    solver_iterations: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stabilization_iterations: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sleep_after_ticks: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    layers: Vec<SceneLayerDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    surfaces: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_surface: Option<String>,
}

/// One `physics.layers` entry in the snapshot's `scene_physics` field.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct SceneLayerDoc {
    name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ignores: Vec<String>,
}

impl From<&ScenePhysics> for ScenePhysicsDoc {
    fn from(physics: &ScenePhysics) -> Self {
        ScenePhysicsDoc {
            space: physics.space.as_str().to_string(),
            gravity: physics.gravity,
            solver_iterations: physics.solver_iterations,
            stabilization_iterations: physics.stabilization_iterations,
            sleep_after_ticks: physics.sleep_after_ticks,
            layers: physics
                .layers
                .iter()
                .map(|layer| SceneLayerDoc {
                    name: layer.name.clone(),
                    ignores: layer.ignores.clone(),
                })
                .collect(),
            surfaces: physics.surfaces.clone(),
            default_surface: physics.default_surface.clone(),
        }
    }
}

impl TryFrom<ScenePhysicsDoc> for ScenePhysics {
    type Error = Diagnostic;

    fn try_from(doc: ScenePhysicsDoc) -> Result<Self, Diagnostic> {
        let space = match doc.space.as_str() {
            "free" => ScenePhysicsSpace::Free,
            "planar" => ScenePhysicsSpace::Planar,
            other => {
                return Err(Diagnostic::new(
                    code::PROTOCOL_SNAPSHOT_INVALID,
                    format!("snapshot `scene_physics.space` `{other}` is not `free` or `planar`"),
                ));
            }
        };
        Ok(ScenePhysics {
            space,
            gravity: doc.gravity,
            solver_iterations: doc.solver_iterations,
            stabilization_iterations: doc.stabilization_iterations,
            sleep_after_ticks: doc.sleep_after_ticks,
            layers: doc
                .layers
                .into_iter()
                .map(|layer| SceneLayer {
                    name: layer.name,
                    ignores: layer.ignores,
                })
                .collect(),
            surfaces: doc.surfaces,
            default_surface: doc.default_surface,
        })
    }
}

/// One data-doc of the reload log carried in a snapshot: the registered `kind`, the store `key`
/// (slash-normalized content-root-relative path), the latest canonical document text, and how many
/// times it was reloaded. `applied` is omitted when 1, so a session with no repeated reload
/// serializes as it always did; an older snapshot may repeat a document, which the read folds
/// (summed counts, last text).
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct DocReloadDoc {
    kind: String,
    key: String,
    document: String,
    #[serde(default = "one", skip_serializing_if = "is_one")]
    applied: u64,
}

fn one() -> u64 {
    1
}

fn is_one(n: &u64) -> bool {
    *n == 1
}

/// One scene's residue carried in a snapshot: the scene's `name:` key and the records captured the
/// last time the session left it — the serde shape of one entry in the session's residue map.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct SceneResidueDoc {
    scene: String,
    /// The frame the session last left this scene on — the eviction key
    /// ([`ludion_engine::RESIDUE_MAX_SCENES`](crate::RESIDUE_MAX_SCENES)), carried so a restore
    /// evicts the same scene the uninterrupted run would. Optional and additive (the `doc_reloads`
    /// precedent): an older snapshot that predates the field restores every scene at frame 0 — all
    /// equally old, so eviction falls back on the ascending-scene-key tie break.
    #[serde(default, skip_serializing_if = "is_frame_zero")]
    last_visit: u64,
    records: Vec<ResidueRecordDoc>,
}

/// `skip_serializing_if` for [`SceneResidueDoc::last_visit`]: frame 0 is what `#[serde(default)]`
/// reads a document written before the field back as, so writing it is writing the absence.
fn is_frame_zero(frame: &u64) -> bool {
    *frame == 0
}

/// One captured entity inside a [`SceneResidueDoc`]: its `Name` (the identity a return matches on) or
/// none for an anonymous record, and its component bag as `(registered name, value)` minus `Name` —
/// the same pair [`crate::transition`]'s `ResidueRecord` holds.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct ResidueRecordDoc {
    /// Absent for an anonymous record, so those serialize lean.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Whether the scene document authored the entity this record was captured from — what tells a
    /// return that a missing counterpart was *renamed* (drop the record) rather than never authored
    /// (respawn it). Optional and additive (the `last_visit` precedent), and absent for the common
    /// `false`: a snapshot written before the field restores every record as code-spawned, which
    /// respawns exactly as it did before the field existed.
    #[serde(default, skip_serializing_if = "is_false")]
    authored: bool,
    bag: Vec<(String, Value)>,
    /// The entity references in `bag`, by the identity each is resolved by on return. Optional and
    /// additive (the `authored` precedent), absent when empty: a snapshot written before the field
    /// restores with no refs, so its bags apply verbatim as they did before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    refs: Vec<crate::transition::ResidueRef>,
}

/// `skip_serializing_if` for [`ResidueRecordDoc::authored`]: `false` is what `#[serde(default)]` reads
/// a document written before the field back as, so writing it is writing the absence.
fn is_false(flag: &bool) -> bool {
    !*flag
}

/// One live entity in a snapshot: its identity and its components (registry order).
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct EntityDoc {
    /// The entity's storage slot index.
    index: u32,
    /// The entity's generation.
    generation: u32,
    /// Component name → value, in registration order (`preserve_order` keeps insertion order).
    components: Map<String, Value>,
}

/// The JSON Schema of the snapshot document, which a replay header's content hash covers.
pub(crate) fn snapshot_schema() -> Value {
    ludion_protocol::schema::schema_of::<SnapshotDoc>()
}

/// Captures the engine's full state as a snapshot document.
///
/// # Errors
/// Propagates a component serialization failure (`L0007`) or a missing RNG resource (`L3008`).
pub(crate) fn capture(engine: &Engine) -> Result<Value, Diagnostic> {
    snapshot_value(&engine_doc(engine)?)
}

/// [`capture`] for `engine.snapshot`, which also carries the own-edits mark and names the scene
/// the world came from.
pub(crate) fn capture_for_client(engine: &Engine) -> Result<Value, Diagnostic> {
    let mut doc = engine_doc(engine)?;
    doc.base_unedited = engine.base_unedited_mark().map(Value::String);
    doc.base_scene = engine.named_scene().map(Value::String);
    snapshot_value(&doc)
}

/// The own-edits mark a snapshot carries, if it reads as one.
pub(crate) fn base_unedited(snapshot: &Value) -> Option<String> {
    Some(snapshot.get("base_unedited")?.as_str()?.to_string())
}

/// The scene a snapshot names as its record's, whatever the document holds there.
pub(crate) fn base_scene(snapshot: &Value) -> Option<Value> {
    snapshot.get("base_scene").cloned()
}

/// A level path as a file that may leave this machine carries it: `None` for one that leaves the
/// project.
pub(crate) fn project_path(path: &str) -> Option<String> {
    ludion_core::paths::content_refusal(path)
        .is_none()
        .then(|| path.replace('\\', "/"))
}

/// [`capture`] as a recording's keyframe, which also names the level file.
pub(crate) fn capture_keyframe(engine: &Engine) -> Result<Value, Diagnostic> {
    let mut doc = engine_doc(engine)?;
    doc.scene_path = engine.current_scene_path().and_then(project_path);
    snapshot_value(&doc)
}

/// The level file a snapshot names, if it is a keyframe and the path stays inside the project.
pub(crate) fn level_path(snapshot: &Value) -> Option<&str> {
    snapshot
        .get("scene_path")?
        .as_str()
        .filter(|path| ludion_core::paths::content_refusal(path).is_none())
}

fn engine_doc(engine: &Engine) -> Result<SnapshotDoc, Diagnostic> {
    let mut doc = session_doc(engine)?;
    doc.checkpoints = engine.checkpoints_doc()?;
    doc.sequence_seek = engine.sequence_seek.as_ref().map(|stash| SequenceSeekDoc {
        player: stash.player,
        snapshot: Value::clone(&stash.snapshot),
    });
    Ok(doc)
}

/// Captures the world the way a `sequence.seek` stash holds it: a session snapshot with neither a
/// checkpoint store nor a stash, which the seek's restore leaves to the engine.
///
/// # Errors
/// As [`capture`].
pub(crate) fn capture_stash(engine: &Engine) -> Result<Value, Diagnostic> {
    snapshot_value(&session_doc(engine)?)
}

fn session_doc(engine: &Engine) -> Result<SnapshotDoc, Diagnostic> {
    let mut doc = capture_doc(engine, true)?;
    let world = engine.world();
    doc.actions = world
        .resource::<ludion_sim::actions::Actions>()
        .map(|actions| {
            // A frame 0 layer is restored fresh, so its snapshot needs no latches.
            world
                .resource::<InputState>()
                .filter(|_| engine.frame().as_u64() > 0)
                .map_or_else(|| actions.state(), |input| actions.snapshot_state(input))
        })
        .unwrap_or_default();
    doc.input_bindings = engine.input_bindings_snapshot_text();
    doc.settings = engine.settings_snapshot_text();
    doc.input_capture = world
        .resource::<ludion_sim::actions::Actions>()
        .and_then(ludion_sim::actions::Actions::capture_state);
    Ok(doc)
}

/// The engine's state as a typed document, without the checkpoint store: a slot never nests
/// another. With `components` false each entity list holds only the ids (`index`, `generation`) and
/// an empty component map, and `physics` is `None`: the component values ride a column copy and the
/// solver rides as raw bytes instead ([`capture_structured`]).
fn capture_doc(engine: &Engine, components: bool) -> Result<SnapshotDoc, Diagnostic> {
    let (entities, presentation) = if components {
        (
            entity_docs(engine.registry(), engine.world(), engine.world().entities())?,
            entity_docs(
                engine.registry(),
                engine.world(),
                engine.world().presentation_entities(),
            )?,
        )
    } else {
        (
            id_docs(engine.world().entities()),
            id_docs(engine.world().presentation_entities()),
        )
    };

    let doc = SnapshotDoc {
        format: SNAPSHOT_FORMAT,
        engine_version: crate::engine::ENGINE_VERSION.to_string(),
        frame: engine.frame().as_u64(),
        run_state: engine.run_state(),
        speed: engine.speed().factor(),
        render_extent: Some({
            let (width, height) = engine.render_size();
            ReplayExtent { width, height }
        }),
        seed: engine.seed(),
        scene: engine.scene_ref().cloned(),
        scene_name: engine.scene_name().map(str::to_string),
        profile: engine.emit_profile_text(),
        physics: if components {
            capture_physics(engine)?
        } else {
            None
        },
        scene_physics: engine.scene_physics().map(ScenePhysicsDoc::from),
        animation_walk: engine.world().resource::<AnimationWalk>().cloned(),
        spatial_index: engine.world().resource::<SpatialIndex>().map(|index| {
            let mut entries = index.filed_entries();
            entries.retain(round_trips);
            entries
        }),
        follower_motions: engine
            .world()
            .resource::<FollowerMotions>()
            .map(FollowerMotions::entries)
            .filter(|entries| !entries.is_empty()),
        projectiles: engine
            .world()
            .resource::<crate::Projectiles>()
            .map(capture_projectiles),
        spatial_index_3d: engine
            .world()
            .resource::<ludion_spatial::spatial3d::Index3d>()
            .map(|index| index.items().to_vec()),
        rng: *engine.rng()?,
        game_clock: engine
            .world()
            .resource::<GameClock>()
            .copied()
            .unwrap_or_default(),
        input: engine
            .world()
            .resource::<InputState>()
            .cloned()
            .unwrap_or_default(),
        pending_input: engine.pending_input(),
        actions: ActionState::default(),
        input_bindings: None,
        settings: None,
        input_capture: None,
        scene_path: None,
        base_unedited: None,
        base_scene: None,
        nav_config: engine.world().resource::<crate::Nav>().and_then(|nav| {
            let builder = engine.nav_config.as_ref().map(comparable_nav);
            changed_setting(&comparable_nav(nav.config()), builder.as_ref(), |c| {
                c.validate().is_ok()
            })
        }),
        cover_config: engine.world().resource::<crate::Cover>().and_then(|cover| {
            changed_setting(cover.config(), engine.cover_config.as_ref(), |c| {
                c.validate().is_ok()
            })
        }),
        perception_config: engine
            .world()
            .resource::<crate::PerceptionConfig>()
            .and_then(|config| {
                changed_setting(config, engine.perception_config.as_ref(), |c| {
                    c.validate().is_ok()
                })
            }),
        entities,
        allocator: engine.world().allocator_state(),
        spawn_order: engine.world().spawn_order(),
        presentation,
        presentation_allocator: engine.world().presentation_allocator_state(),
        doc_reloads: engine
            .session_doc_reloads()
            .iter()
            .map(|reload| DocReloadDoc {
                kind: reload.kind.clone(),
                key: reload.key.clone(),
                document: reload.document.clone(),
                applied: reload.applied,
            })
            .collect(),
        // The session map is sorted by scene key, so the emitted order is deterministic for free.
        residue: engine
            .session_residue()
            .iter()
            .map(|(scene, residue)| SceneResidueDoc {
                scene: scene.clone(),
                last_visit: residue.last_visit.as_u64(),
                records: residue
                    .records
                    .iter()
                    .map(|record| ResidueRecordDoc {
                        name: record.name.clone(),
                        authored: record.authored,
                        bag: record.bag.clone(),
                        refs: record.refs.clone(),
                    })
                    .collect(),
            })
            .collect(),
        arrived_by_restart: engine
            .world()
            .resource::<crate::SceneSwitch>()
            .is_some_and(crate::SceneSwitch::arrived_by_restart),
        checkpoints: None,
        sequence_seek: None,
        unknown: BTreeMap::new(),
    };
    Ok(doc)
}

/// The value a snapshot carries for a setting: the live one, when the game changed it at run time.
/// One that `valid` refuses is left out: JSON has no non-finite number, and no restore would take
/// it.
fn changed_setting<T: Serialize + PartialEq>(
    live: &T,
    builder: Option<&T>,
    valid: impl FnOnce(&T) -> bool,
) -> Option<Value> {
    if Some(live) == builder || !valid(live) {
        return None;
    }
    serde_json::to_value(live).ok()
}

/// With `classes`, the single-agent fields are ignored and unchecked, but a non-finite one never
/// equals itself and is written as `null`: the default stands in.
fn comparable_nav(config: &crate::NavConfig) -> crate::NavConfig {
    let mut config = config.clone();
    if config.classes.is_empty() {
        return config;
    }
    let default = crate::NavConfig::default();
    for (field, default) in [
        (&mut config.agent_radius, default.agent_radius),
        (&mut config.agent_height, default.agent_height),
        (&mut config.max_step, default.max_step),
        (&mut config.max_slope_deg, default.max_slope_deg),
    ] {
        if !field.is_finite() {
            *field = default;
        }
    }
    config.max_water_depth = config.max_water_depth.filter(|depth| depth.is_finite());
    config
}

/// Decodes and validates a setting a snapshot carries; the diagnostic points into `/{field}`.
fn read_setting<T: DeserializeOwned>(
    value: &Value,
    field: &str,
    code: DiagnosticCode,
    validate: fn(&T) -> Result<(), Diagnostic>,
) -> Result<T, Diagnostic> {
    let config: T = serde_json::from_value(value.clone()).map_err(|error| {
        Diagnostic::new(code, format!("snapshot `{field}` does not decode: {error}"))
            .with_path(format!("/{field}"))
    })?;
    validate(&config).map_err(|mut diagnostic| {
        diagnostic.message = format!("snapshot `{field}`: {}", diagnostic.message);
        diagnostic.path = Some(format!(
            "/{field}{}",
            diagnostic.path.as_deref().unwrap_or_default()
        ));
        diagnostic
    })?;
    Ok(config)
}

fn read_nav_config(value: &Value) -> Result<crate::NavConfig, Diagnostic> {
    read_setting(
        value,
        "nav_config",
        code::NAV_CONFIG_INVALID,
        crate::NavConfig::validate,
    )
}

fn read_cover_config(value: &Value) -> Result<crate::CoverConfig, Diagnostic> {
    read_setting(
        value,
        "cover_config",
        code::COVER_CONFIG_INVALID,
        crate::CoverConfig::validate,
    )
}

fn read_perception_config(value: &Value) -> Result<crate::PerceptionConfig, Diagnostic> {
    read_setting(
        value,
        "perception_config",
        code::PERCEPTION_CONFIG_INVALID,
        crate::PerceptionConfig::validate,
    )
}

/// Replaces the builder's value in `config` with the snapshot's. A value that does not read
/// refuses a strict restore; otherwise the builder's stays and `invalid` says why.
fn restore_setting<T>(
    config: &mut Option<T>,
    stored: Option<Value>,
    read: fn(&Value) -> Result<T, Diagnostic>,
    policy: DriftPolicy,
    invalid: &mut Vec<Diagnostic>,
) -> Result<(), Diagnostic> {
    let Some(value) = stored else {
        return Ok(());
    };
    match read(&value) {
        Ok(stored) => *config = Some(stored),
        Err(refused) if refuses_loss(policy) => {
            return Err(Diagnostic::new(
                code::RUN_SAVE_RESUME_REFUSED,
                format!(
                    "restoring would lose a run-time setting: {}",
                    refused.message
                ),
            ));
        }
        Err(warning) => invalid.push(warning),
    }
    Ok(())
}

fn snapshot_value(doc: &SnapshotDoc) -> Result<Value, Diagnostic> {
    serde_json::to_value(doc).map_err(|error| {
        Diagnostic::new(
            code::PROTOCOL_SNAPSHOT_INVALID,
            format!("could not serialize the engine snapshot: {error}"),
        )
    })
}

/// An in-memory checkpoint body: the typed document with id-only entity lists, plus one column copy
/// per registered component, aligned with `registry.iter()`, plus the solver bytes. Nothing in it is
/// JSON except the opaque projectile bytes already inside the document.
pub(crate) struct StructuredSnapshot {
    doc: SnapshotDoc,
    columns: Vec<Option<ColumnCopy>>,
    /// The solver bytes, base64 only in the rendered document; `doc.physics` stays `None`.
    physics: Option<Vec<u8>>,
    /// The document [`structured_document`] renders, kept once it succeeds: a recording renders
    /// each slot once, not at every keyframe.
    rendered: OnceLock<Arc<Value>>,
}

impl StructuredSnapshot {
    /// The cached rendered document, or `render`'s result, cached on success.
    pub(crate) fn rendered_or_else(
        &self,
        render: impl FnOnce() -> Result<Arc<Value>, Diagnostic>,
    ) -> Result<Arc<Value>, Diagnostic> {
        if let Some(doc) = self.rendered.get() {
            return Ok(Arc::clone(doc));
        }
        let doc = render()?;
        Ok(Arc::clone(self.rendered.get_or_init(|| doc)))
    }

    /// The solver buffer, for a later capture to write into.
    pub(crate) fn into_physics_buffer(self) -> Option<Vec<u8>> {
        self.physics
    }
}

impl std::fmt::Debug for StructuredSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StructuredSnapshot")
            .field("frame", &self.doc.frame)
            .field("columns", &self.columns.iter().flatten().count())
            .field("physics_bytes", &self.physics.as_ref().map(Vec::len))
            .finish()
    }
}

/// Captures the engine's state as a [`StructuredSnapshot`]. No component is serialized, so no value
/// is inspected: a non-finite float surfaces when the slot is rendered as a document. The solver is
/// written into `physics_buffer`, reusing its capacity.
///
/// # Errors
/// A missing RNG resource (`L3008`) or a solver or projectile encode failure (`L3033`).
pub(crate) fn capture_structured(
    engine: &Engine,
    physics_buffer: Vec<u8>,
) -> Result<StructuredSnapshot, Diagnostic> {
    let doc = capture_doc(engine, false)?;
    let physics = physics_bytes(engine, physics_buffer)?;
    let columns = engine
        .registry()
        .iter()
        .map(|info| info.copy_column(engine.world()))
        .collect();
    Ok(StructuredSnapshot {
        doc,
        columns,
        physics,
        rendered: OnceLock::new(),
    })
}

/// The snapshot document `snapshot.capture` would have produced at the moment `s` was captured,
/// byte for byte: the ids rebuild a scratch world, the columns install into it, and the components
/// are serialized from there.
///
/// # Errors
/// As [`capture`], plus the `L0007` for a component holding a non-finite float, and the
/// allocator errors of a restore.
pub(crate) fn structured_document(
    engine: &Engine,
    s: &StructuredSnapshot,
) -> Result<Value, Diagnostic> {
    let registry = engine.registry();
    let mut world = rebuild_ids(&s.doc)?;
    install_columns(registry, &mut world, &s.columns)?;
    let mut doc = s.doc.clone();
    doc.physics = s.physics.as_deref().map(base64::encode);
    doc.entities = entity_docs(registry, &world, world.entities())?;
    doc.presentation = entity_docs(registry, &world, world.presentation_entities())?;
    snapshot_value(&doc)
}

/// Installs every present column into `world`, whose entities are already rebuilt.
fn install_columns(
    registry: &Registry,
    world: &mut ludion_ecs::World,
    columns: &[Option<ColumnCopy>],
) -> Result<(), Diagnostic> {
    if columns.len() != registry.len() {
        return Err(Diagnostic::new(
            code::PROTOCOL_SNAPSHOT_INVALID,
            format!(
                "a checkpoint holds {} component columns but the registry has {} components",
                columns.len(),
                registry.len()
            ),
        ));
    }
    for (info, column) in registry.iter().zip(columns) {
        if let Some(column) = column {
            info.install_column(world, column)?;
        }
    }
    Ok(())
}

/// The per-entity component documents of `ids`, in the order given.
///
/// # Errors
/// Propagates a component serialization failure (`L0007`), including a component holding a NaN or
/// infinite float: JSON writes it as `null`, which restore would drop along with the whole component.
fn entity_docs(
    registry: &Registry,
    world: &ludion_ecs::World,
    ids: impl Iterator<Item = EntityId>,
) -> Result<Vec<EntityDoc>, Diagnostic> {
    let mut docs = Vec::new();
    for id in ids {
        let mut components = Map::new();
        for info in registry.iter() {
            let Some(erased) = info.serialize_erased(world, id)? else {
                continue;
            };
            let non_finite = ludion_sim::non_finite_count(erased)
                .map_err(|error| info.serialize_failed(id, &error))?;
            if non_finite > 0 {
                return Err(Diagnostic::new(
                    code::COMPONENT_SERIALIZE_FAILED,
                    format!(
                        "component `{}` on entity {id} holds {non_finite} non-finite float(s) \
                         (NaN or ±inf), which a snapshot cannot store",
                        info.name()
                    ),
                )
                .with_help(
                    "find the system that wrote the NaN or infinity and fix it (`ludion explain L4024`)",
                ));
            }
            if let Some(value) = info.serialize(world, id)? {
                components.insert(info.name().to_string(), value);
            }
        }
        docs.push(EntityDoc {
            index: id.index(),
            generation: id.generation(),
            components,
        });
    }
    Ok(docs)
}

/// The entity documents of `ids` with no components (see [`capture_doc`]).
fn id_docs(ids: impl Iterator<Item = EntityId>) -> Vec<EntityDoc> {
    ids.map(|id| EntityDoc {
        index: id.index(),
        generation: id.generation(),
        components: Map::new(),
    })
    .collect()
}

/// Whether a filed entry survives a JSON round trip: a non-finite float serializes as `null`, which
/// the entry's `f32` fields refuse on restore.
fn round_trips(entry: &ludion_spatial::Entry) -> bool {
    let finite = |v: &f32| v.is_finite();
    entry.center.iter().all(finite)
        && match &entry.shape {
            ludion_spatial::Shape::Circle { radius } => radius.is_finite(),
            ludion_spatial::Shape::Aabb { half_extents } => half_extents.iter().all(finite),
            _ => true,
        }
}

/// The live solver state as the snapshot's `physics` field: base64 of [`PhysicsWorld::to_bytes`], or
/// `None` when the session has no physics world (which is every session until the loaded scene
/// declares a `physics:` block and a rigid body claims something).
///
/// # Errors
/// `L3033` if the solver state cannot be encoded.
fn capture_physics(engine: &Engine) -> Result<Option<String>, Diagnostic> {
    Ok(physics_bytes(engine, Vec::new())?.map(|bytes| base64::encode(&bytes)))
}

/// The live solver state written into `out` (see [`PhysicsWorld::write_bytes`]), or `None` when the
/// session has no physics world.
///
/// # Errors
/// `L3033` if the solver state cannot be encoded.
fn physics_bytes(engine: &Engine, mut out: Vec<u8>) -> Result<Option<Vec<u8>>, Diagnostic> {
    let Some(physics) = engine.world().resource::<PhysicsWorld>() else {
        return Ok(None);
    };
    physics.write_bytes(&mut out).map_err(|error| {
        Diagnostic::new(
            code::PHYSICS_SNAPSHOT_INVALID,
            format!("physics snapshot could not be encoded: {error}"),
        )
    })?;
    Ok(Some(out))
}

/// The live pool as the snapshot's `projectiles` field.
fn capture_projectiles(projectiles: &crate::Projectiles) -> ProjectilesDoc {
    let mut bytes = Vec::new();
    projectiles.pool().encode(&mut bytes);
    projectiles.events().encode(&mut bytes);
    ProjectilesDoc {
        config: projectiles.config().clone(),
        state: base64::encode(bytes),
    }
}

/// What a snapshot's `projectiles` field restores into.
enum RestoredPool {
    /// The pool, under the builder's config.
    Pool(Box<crate::Projectiles>),
    /// The builder configured no pool: nothing is restored.
    Dropped,
    /// The builder's capacity is below the snapshot's high-water mark: nothing is restored (the
    /// engine installs a fresh builder pool) and this warning is reported.
    Refused(Diagnostic),
}

/// Rebuilds the pool resource from a snapshot's `projectiles` field under the **builder's**
/// `ProjectileConfig`: the snapshot's own config is validated but not used, so a restart that
/// changed gravity, capacity or targeting takes the new settings (the pool is resized).
///
/// # Errors
/// `L3008` if the config is invalid or the blob does not decode.
fn restore_projectiles(
    doc: &ProjectilesDoc,
    builder: Option<&crate::ProjectileConfig>,
) -> Result<RestoredPool, Diagnostic> {
    let invalid = |why: String| {
        Diagnostic::new(
            code::PROTOCOL_SNAPSHOT_INVALID,
            format!("snapshot `projectiles` is invalid: {why}"),
        )
        .with_path("/projectiles")
        .with_help("record the snapshot again with the current engine")
    };
    doc.config.validate().map_err(|d| invalid(d.message))?;
    let bytes = base64::decode(&doc.state).map_err(|error| invalid(format!("`state`: {error}")))?;
    let mut cursor = bytes.as_slice();
    let mut pool = ludion_projectiles::ProjectilePool::decode(&mut cursor)
        .map_err(|error| invalid(error.to_string()))?;
    let events = ludion_projectiles::StepEvents::decode(&mut cursor)
        .map_err(|error| invalid(error.to_string()))?;
    if !cursor.is_empty() {
        return Err(invalid("trailing bytes after the events".to_string()));
    }
    if pool.capacity() != doc.config.capacity as usize {
        return Err(invalid("pool capacity differs from the config".to_string()));
    }
    let Some(builder) = builder else {
        return Ok(RestoredPool::Dropped);
    };
    if !pool.resize(builder.capacity as usize) {
        return Ok(RestoredPool::Refused(
            Diagnostic::new(
                code::PROJECTILE_RESTORE_CAPACITY,
                format!(
                    "the snapshot's projectile pool has used {} slots but the build's \
                     `ProjectileConfig::capacity` is {}; the pool was not restored and starts empty",
                    pool.high_water(),
                    builder.capacity
                ),
            )
            .with_path("/projectiles")
            .with_help(format!(
                "raise `ProjectileConfig::capacity` to at least {}, or restore with the old build",
                pool.high_water()
            )),
        ));
    }
    Ok(RestoredPool::Pool(Box::new(crate::Projectiles::with_pool(
        builder.clone(),
        pool,
        events,
    ))))
}

/// The solver bytes of a snapshot document's `physics` field.
///
/// # Errors
/// `L3033` if the text is not base64.
fn decode_physics(blob: &str) -> Result<Vec<u8>, Diagnostic> {
    base64::decode(blob).map_err(undecodable_physics)
}

/// Decodes a snapshot's solver bytes back into a solver state at `tick_rate`.
///
/// The caller inserts the result into the freshly rebuilt world; an absent field inserts nothing,
/// and since restore builds a new world from scratch, a session that *had* a solver and restores
/// from a document without one is left with no bodies rather than stale ones.
///
/// # Errors
/// `L3033` if the bytes are not a state this build can read.
fn restore_physics(
    bytes: &[u8],
    tick_rate: ludion_core::time::TickRate,
) -> Result<PhysicsWorld, Diagnostic> {
    PhysicsWorld::from_bytes(bytes, tick_rate).map_err(undecodable_physics)
}

fn undecodable_physics(error: impl std::fmt::Display) -> Diagnostic {
    Diagnostic::new(
        code::PHYSICS_SNAPSHOT_INVALID,
        format!("physics snapshot could not be decoded: {error}"),
    )
    .with_help(concat!(
        "the snapshot was written by a different rapier/bincode version or is corrupt; ",
        "re-record it"
    ))
}

/// Checks that the rebuilt allocator's live slots are exactly the snapshot's `entities` list, so a
/// hand-edited `allocator` field cannot leave component rows on slots that are free (or live slots
/// with no row). The list is compared sorted by slot index, as a full sequence.
///
/// # Errors
/// `L3041` naming the first differing position.
fn check_live_set(
    live: &[EntityId],
    actual: &[EntityId],
    list_field: &str,
    allocator_field: &str,
) -> Result<(), Diagnostic> {
    let mut expected = live.to_vec();
    expected.sort_by_key(|entity| entity.index);
    let describe =
        |entity: Option<&EntityId>| entity.map_or("none".to_string(), ToString::to_string);
    let Some(position) = (0..expected.len().max(actual.len()))
        .find(|&position| expected.get(position) != actual.get(position))
    else {
        return Ok(());
    };
    Err(Diagnostic::new(
        code::RESTORE_ENTITIES_MISMATCH,
        format!(
            "snapshot `{list_field}` lists {} but its `{allocator_field}` state has {} live at position {position} (slot order)",
            describe(expected.get(position)),
            describe(actual.get(position)),
        ),
    )
    .with_path(format!("/{list_field}"))
    .with_help(format!(
        "re-take the snapshot with engine.snapshot, or delete the `{allocator_field}` field to restore from `{list_field}` alone"
    )))
}

/// The highest frame a restore accepts: headroom for the `+ 1` of every tick and for
/// `last_keyframe + keyframe_interval`, which a frame near `u64::MAX` would overflow.
const MAX_RESTORE_FRAME: u64 = u64::MAX / 2;

/// What [`restore_into`] does with component-schema drift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DriftPolicy {
    /// Migrate over it and report it (the dev loop's `engine.restore`).
    Migrate,
    /// Refuse a snapshot that would restore only with drift (a resumed run).
    Refuse,
    /// Migrate, but refuse any drift that loses state (a checkpoint from another game build): a
    /// component must restore value for value, apart from the fields it gained.
    Lossless,
}

/// The help of a [`DriftPolicy::Lossless`] refusal for a missing key or a changed value: what a
/// developer who meant to keep old saves loading has to know.
pub(crate) const FIELD_RULE: &str = "a renamed field counts as lost even with a serde alias, and \
    an integer turned into a float counts as changed; keep the old field, or its type, beside the \
    new one";

/// Whether `policy` refuses a restore that would drop state outside the components: solver state
/// without settings, or the projectiles in flight.
fn refuses_loss(policy: DriftPolicy) -> bool {
    matches!(policy, DriftPolicy::Refuse | DriftPolicy::Lossless)
}

/// Whether `entry` reports snapshot state the restored world does not hold.
fn is_lossy(entry: &RestoreEntry) -> bool {
    match entry {
        RestoreEntry::ComponentUnregistered { .. }
        | RestoreEntry::ComponentUndeserializable { .. }
        | RestoreEntry::SnapshotFieldUnknown { .. } => true,
        RestoreEntry::ComponentMigrated { removed, .. } => !removed.is_empty(),
        RestoreEntry::EngineVersionDiffers { .. } => false,
    }
}

/// A fresh world holding exactly the entities `doc` lists, in both id ranges: the allocator state
/// when the document carries it, the live-set fallback otherwise, then the spawn order and the
/// presentation range. Holds no component.
fn rebuild_ids(doc: &SnapshotDoc) -> Result<ludion_ecs::World, Diagnostic> {
    let live: Vec<EntityId> = doc
        .entities
        .iter()
        .map(|entity| EntityId::new(entity.index, entity.generation))
        .collect();
    let mut world = ludion_ecs::World::new();
    // Full allocator fidelity when the snapshot carries it (dead-slot generations + free-list order,
    // so recycled slots never re-issue a stale handle and post-restore spawns stay deterministic);
    // otherwise the live-set fallback, which also covers snapshots that predate the `allocator` field.
    let (rebuilt, root) = match &doc.allocator {
        Some(state) => (world.restore_allocator(state), "/allocator"),
        None => (world.restore_entities(&live), "/entities"),
    };
    rebuilt.map_err(|mut diagnostic| {
        diagnostic.path = Some(format!(
            "{root}{}",
            diagnostic.path.as_deref().unwrap_or_default()
        ));
        diagnostic
    })?;
    check_live_set(
        &live,
        &world.entities().collect::<Vec<_>>(),
        "entities",
        "allocator",
    )?;
    if let Some(order) = &doc.spawn_order {
        world.restore_spawn_order(order).map_err(|mut diagnostic| {
            diagnostic.path = Some(format!(
                "/spawn_order{}",
                diagnostic.path.as_deref().unwrap_or_default()
            ));
            diagnostic
        })?;
    }
    let presentation_live: Vec<EntityId> = doc
        .presentation
        .iter()
        .map(|entity| EntityId::new(entity.index, entity.generation))
        .collect();
    let presentation_root = if doc.presentation_allocator.is_some() {
        "/presentation_allocator"
    } else {
        "/presentation"
    };
    world
        .restore_presentation(&presentation_live, doc.presentation_allocator.as_ref())
        .map_err(|mut diagnostic| {
            diagnostic.path = Some(format!(
                "{presentation_root}{}",
                diagnostic.path.as_deref().unwrap_or_default()
            ));
            diagnostic
        })?;
    check_live_set(
        &presentation_live,
        &world.presentation_entities().collect::<Vec<_>>(),
        "presentation",
        "presentation_allocator",
    )?;
    Ok(world)
}

/// Rebuilds the engine's sim state from a snapshot document, installing it into `engine`, and returns
/// a [`RestoreReport`] of every component-schema drift the migration had to work around.
///
/// Restore is a **migration**, not a strict round-trip (architecture §8): the dev loop restores a
/// snapshot taken from one build into a freshly recompiled binary, so component drift is normal.
/// Rather than fail on it, this reconstructs the world as faithfully as it can, per entity per
/// component:
///
/// - a component this build no longer registers is **dropped** (report entry `L3015`);
/// - a value that no longer deserializes into its (still-registered) type is **dropped**, honestly —
///   default-filling a whole undeserializable component would hand a system invented state (entry
///   `L3016`, carrying the serde error);
/// - added fields fill from serde defaults inside deserialization; the filled/removed *field paths*
///   (dotted for nested fields) are computed by re-serializing the inserted value and diffing keys
///   against the snapshot's stored value, and reported as an informational entry;
/// - a value that deserializes but fails the component's schema (`L1014`) or semantic validator is
///   **kept**, exactly as captured — Rust code may legitimately hold a value outside its authored
///   range, and a restore must reproduce the live world — and each failure is reported into
///   `Diagnostics` with a path under `/entities/<i>/components/<Name>` (or `/presentation/<i>/…`).
///   The exception is a number above its field's `f32` range, in a component or the residue: held
///   as infinity it could not be written back, so it refuses the whole restore (`L1014`).
///
/// An empty report means a clean, lossless restore. Under [`DriftPolicy::Refuse`] any report entry
/// is instead an `L1401` error, raised before the engine is touched; under
/// [`DriftPolicy::Lossless`] only a dropped component or field is, or a component, live or in the
/// residue, that would not restore value for value apart from the fields it gained.
///
/// # Errors
/// `L3008` for a genuinely malformed snapshot document — a wrong envelope shape, an unparseable
/// body, an unsupported `format`, an invalid speed, a `frame` past `MAX_RESTORE_FRAME`, or a
/// `pending_input` event addressed to a frame before the snapshot's; `L0025` for an entity allocator state or a `spawn_order` that
/// is inconsistent; `L3041` when the `allocator` field's live slots differ from the `entities`
/// list. All are raised before the engine is touched. Per-component drift never errors; it lands in
/// the returned report.
pub(crate) fn restore_into(
    engine: &mut Engine,
    value: &Value,
    policy: DriftPolicy,
) -> Result<RestoreReport, Diagnostic> {
    let (report, _) = restore_with(engine, value, RestoreMode::Session(policy))?;
    Ok(report)
}

/// Restores a run-save snapshot into the live session ([`Session`](RestoreMode::Session) under
/// `policy`, keeping the engine's own settings and input overrides).
///
/// # Errors
/// The same document errors as [`restore_into`], plus `L1401` for drift.
pub(crate) fn resume_into(
    engine: &mut Engine,
    value: &Value,
    policy: DriftPolicy,
) -> Result<(RestoreReport, Vec<KeptMigration>), Diagnostic> {
    restore_with(engine, value, RestoreMode::Resume(policy))
}

/// How [`restore_with`] installs the world it decoded.
enum RestoreMode<'a> {
    /// An exact continuation of a snapshotted session ([`restore_into`]).
    Session(DriftPolicy),
    /// A run-save resume: a [`Session`](RestoreMode::Session) that keeps the engine's own
    /// settings and input overrides — player preferences are per machine and may have changed since
    /// the suspend — so the snapshot's `settings` and `input_bindings` are never read.
    /// The policy is strict except for a run another game build wrote.
    Resume(DriftPolicy),
    /// A checkpoint slot inside the live session: the driver is built at the engine's own frame, run
    /// state and speed, and the world goes in through [`Engine::install_checkpoint`]. The slot's
    /// frame, input, gesture state, input overrides, settings, profile and render extent are never read.
    /// The policy is strict except for a disk file from another game build.
    Checkpoint(&'a crate::checkpoints::Slot, DriftPolicy),
}

/// Restores a checkpoint `slot` into the live session; the engine is untouched on `Err`.
///
/// # Errors
/// The same document errors as [`restore_into`], plus `L1401` for drift `policy` refuses.
pub(crate) fn restore_checkpoint(
    engine: &mut Engine,
    slot: &crate::checkpoints::Slot,
    policy: DriftPolicy,
) -> Result<(RestoreReport, Vec<KeptMigration>), Diagnostic> {
    match &slot.body {
        SlotBody::Document(value) => {
            restore_with(engine, value, RestoreMode::Checkpoint(slot, policy))
        }
        SlotBody::Structured(s) => {
            engine.restore_begin(RestorePhase::DocClone);
            let doc = s.doc.clone();
            engine.restore_end(RestorePhase::DocClone);
            restore_decoded(
                engine,
                doc,
                Some(&s.columns),
                s.physics.as_deref(),
                RestoreMode::Checkpoint(slot, policy),
            )
        }
    }
}

fn restore_with(
    engine: &mut Engine,
    value: &Value,
    mode: RestoreMode<'_>,
) -> Result<(RestoreReport, Vec<KeptMigration>), Diagnostic> {
    restore_decoded(engine, parse_document(value)?, None, None, mode)
}

fn parse_document(value: &Value) -> Result<SnapshotDoc, Diagnostic> {
    serde_json::from_value(value.clone()).map_err(|error| {
        Diagnostic::new(
            code::PROTOCOL_SNAPSHOT_INVALID,
            format!("snapshot document is not a valid engine snapshot: {error}"),
        )
        .with_help("restore only from a document produced by this engine build's engine.snapshot")
    })
}

/// A snapshot turned into the world it describes, with the engine not yet touched.
struct Decoded {
    restored: RestoredWorld,
    entries: Vec<RestoreEntry>,
    invalid: Vec<Diagnostic>,
    missing_settings: bool,
    frame: u64,
    kept: Vec<KeptMigration>,
}

/// Installs a decoded snapshot: [`decode`], then [`install`]. Everything is checked before the
/// engine is touched.
fn restore_decoded(
    engine: &mut Engine,
    doc: SnapshotDoc,
    columns: Option<&[Option<ColumnCopy>]>,
    physics_bytes: Option<&[u8]>,
    mode: RestoreMode<'_>,
) -> Result<(RestoreReport, Vec<KeptMigration>), Diagnostic> {
    let mut decoded = decode(engine, doc, columns, physics_bytes, &mode)?;
    // A run of another game build: its checkpoints are converted with it.
    if matches!(mode, RestoreMode::Resume(DriftPolicy::Lossless)) {
        convert_held(engine, &mut decoded)?;
    }
    install(engine, decoded, mode)
}

/// Tries each checkpoint the run holds and writes it in this build's component shapes, which its
/// strict restore later asks for. One that would lose something refuses the whole run.
fn convert_held(engine: &mut Engine, decoded: &mut Decoded) -> Result<(), Diagnostic> {
    let Some((slots, _)) = &mut decoded.restored.checkpoints else {
        return Ok(());
    };
    for (name, slot) in slots {
        convert_slot(engine, name, slot, &mut decoded.kept).map_err(|mut refusal| {
            refusal.message = format!("checkpoint `{name}` held in the run: {}", refusal.message);
            refusal
        })?;
    }
    Ok(())
}

fn convert_slot(
    engine: &mut Engine,
    name: &str,
    slot: &mut Slot,
    kept: &mut Vec<KeptMigration>,
) -> Result<(), Diagnostic> {
    let SlotBody::Document(document) = slot.body.clone() else {
        return Ok(());
    };
    let mut tried = try_slot(engine, slot, &document, DriftPolicy::Lossless)?;
    // A restore of the slot reads its reloaded documents again.
    let reloads = &tried.restored.doc_reloads;
    engine
        .prepare_docs_for(tried.restored.driver.world_mut(), reloads)
        .map_err(crate::commands::collapse)?;
    let world = tried.restored.driver.world();
    for entry in &tried.entries {
        if let RestoreEntry::ComponentMigrated {
            entity,
            component,
            filled,
            ..
        } = entry
            && !filled.is_empty()
        {
            let named = engine.registry().serialize("Name", world, *entity);
            kept.push(KeptMigration {
                place: KeptPlace::Checkpoint {
                    name: name.to_string(),
                    scene: None,
                },
                name: named
                    .ok()
                    .flatten()
                    .and_then(|v| v.as_str().map(str::to_string)),
                component: component.clone(),
                filled: filled.clone(),
            });
        }
    }
    kept.extend(tried.kept.into_iter().map(|mut held| {
        if let KeptPlace::Scene(scene) = held.place {
            held.place = KeptPlace::Checkpoint {
                name: name.to_string(),
                scene: Some(scene),
            };
        }
        held
    }));
    if let Some(rewritten) =
        crate::checkpoints::rewrite_document(engine.registry(), world, &document, &tried.entries)
    {
        // Any drift left means this build cannot write the slot exactly.
        try_slot(engine, slot, &rewritten, DriftPolicy::Refuse)?;
        slot.body = SlotBody::Document(Arc::new(rewritten));
    }
    Ok(())
}

/// [`decode`] of a held slot's document, as its restore would.
fn try_slot(
    engine: &mut Engine,
    slot: &Slot,
    document: &Value,
    policy: DriftPolicy,
) -> Result<Decoded, Diagnostic> {
    let doc = parse_document(document)?;
    decode(
        engine,
        doc,
        None,
        None,
        &RestoreMode::Checkpoint(slot, policy),
    )
}

/// Builds the world a snapshot describes. `columns` carries the component values of a structured
/// slot (installed in bulk after the entities are rebuilt); `None` restores them from the
/// document's per-entity maps. `physics_bytes` is a structured slot's solver state, taking the
/// place of the document's `physics` field.
fn decode(
    engine: &mut Engine,
    mut doc: SnapshotDoc,
    columns: Option<&[Option<ColumnCopy>]>,
    physics_bytes: Option<&[u8]>,
    mode: &RestoreMode<'_>,
) -> Result<Decoded, Diagnostic> {
    engine.restore_begin(RestorePhase::Decode);
    let policy = match mode {
        RestoreMode::Session(policy)
        | RestoreMode::Resume(policy)
        | RestoreMode::Checkpoint(_, policy) => *policy,
    };

    if doc.format != SNAPSHOT_FORMAT {
        return Err(Diagnostic::new(
            code::PROTOCOL_SNAPSHOT_INVALID,
            format!(
                "snapshot format version {} is not supported (this engine reads version {SNAPSHOT_FORMAT})",
                doc.format
            ),
        ));
    }

    let speed = Speed::new(doc.speed).map_err(|_| {
        Diagnostic::new(
            code::PROTOCOL_SNAPSHOT_INVALID,
            format!("snapshot speed {} is not a valid pacing factor", doc.speed),
        )
    })?;

    let render_extent = doc
        .render_extent
        .take()
        .map(|extent| {
            crate::commands::render::requested_extent(&RenderSizeParams {
                width: Some(extent.width),
                height: Some(extent.height),
            })
            .map(|checked| checked.unwrap_or_default())
            .map_err(|diagnostic| {
                Diagnostic::new(
                    code::PROTOCOL_SNAPSHOT_INVALID,
                    format!(
                        "snapshot render extent {}x{} is not a valid extent: {}",
                        extent.width, extent.height, diagnostic.message
                    ),
                )
                .with_path("/render_extent")
                .with_help("re-take the snapshot from a real session")
            })
        })
        .transpose()?;

    if doc.frame > MAX_RESTORE_FRAME {
        return Err(Diagnostic::new(
            code::PROTOCOL_SNAPSHOT_INVALID,
            format!(
                "snapshot frame {} is past the highest restorable frame {MAX_RESTORE_FRAME}",
                doc.frame
            ),
        )
        .with_path("/frame")
        .with_help("a run never reaches this frame; re-take the snapshot from a real session"));
    }

    if let Some((i, event)) = doc
        .pending_input
        .events()
        .iter()
        .enumerate()
        .find(|(_, event)| event.frame.as_u64() < doc.frame)
    {
        return Err(Diagnostic::new(
            code::PROTOCOL_SNAPSHOT_INVALID,
            format!(
                "snapshot input event {i} is addressed to frame {}, before the snapshot's frame {}",
                event.frame.as_u64(),
                doc.frame
            ),
        )
        .with_path(format!("/pending_input/{i}/frame"))
        .with_help(
            "a pending input is addressed to a frame the snapshot has not run yet; re-take the snapshot",
        ));
    }

    // Decoded before the schedule: the schedule needs it, and a malformed `space` is the same
    // "genuinely malformed document" class as the rest of this function's up-front checks.
    let scene_physics: Option<ScenePhysics> = doc
        .scene_physics
        .take()
        .map(ScenePhysicsDoc::try_into)
        .transpose()?;

    // Re-runs the scene parser's own value checks (an out-of-range iteration count, a gravity
    // component that does not fit f32) over the decoded struct: a hand-edited or foreign snapshot
    // can carry a value the parser never validated, and restore must reject it before the schedule
    // or the world is touched, exactly as a scene load would.
    if let Some(physics) = &scene_physics
        && let Some(diagnostic) = validate_physics(physics, "/scene_physics")
            .into_iter()
            .next()
    {
        return Err(diagnostic);
    }

    // Captured before `scene_physics` moves into `RestoredWorld` below: solver state with nothing
    // to install the write/step/mirror triple from means physics silently stops stepping.
    let missing_settings =
        (physics_bytes.is_some() || doc.physics.is_some()) && scene_physics.is_none();
    if missing_settings && refuses_loss(policy) {
        return Err(Diagnostic::new(
            code::RUN_SAVE_RESUME_REFUSED,
            "restoring would lose physics: the snapshot carries solver state but no scene physics \
             settings, so physics would not step",
        ));
    }

    // Reconstruct the world's live entities exactly, then re-insert their components, migrating each
    // rather than hard-failing.
    engine.restore_end(RestorePhase::Decode);
    engine.restore_begin(RestorePhase::Entities);
    let mut world = rebuild_ids(&doc)?;
    engine.restore_end(RestorePhase::Entities);
    engine.restore_begin(RestorePhase::Components);
    // Document-level warnings come first: the restore goes ahead either way, but a snapshot from
    // another build or carrying fields this one does not read may not restore everything it held.
    let mut entries = Vec::new();
    if doc.engine_version != crate::engine::ENGINE_VERSION {
        entries.push(RestoreEntry::EngineVersionDiffers {
            snapshot_version: doc.engine_version.clone(),
            engine_version: crate::engine::ENGINE_VERSION.to_string(),
        });
    }
    for field in doc.unknown.keys() {
        entries.push(RestoreEntry::SnapshotFieldUnknown {
            field: field.clone(),
        });
    }
    let mut invalid: Vec<Diagnostic> = Vec::new();
    // A preference never refuses a snapshot: what cannot be honored defaults and is reported.
    let preferences = match mode {
        RestoreMode::Session(_) => crate::engine::Preferences {
            input_bindings: doc.input_bindings.take().map(|text| {
                let (parsed, warnings) = crate::input_bindings::parse_text(&text);
                invalid.extend(warnings);
                parsed
            }),
            settings: Some(match doc.settings.take() {
                Some(text) => {
                    let (parsed, warnings) = crate::settings::parse_text(&text);
                    invalid.extend(warnings);
                    parsed
                }
                None => crate::settings::SettingsDoc::default(),
            }),
        },
        // A resume keeps the machine's own, which the rebuild carries across.
        RestoreMode::Resume(_) | RestoreMode::Checkpoint(..) => {
            crate::engine::Preferences::default()
        }
    };
    let mut configs = engine.builder_configs();
    restore_setting(
        &mut configs.nav,
        doc.nav_config.take(),
        read_nav_config,
        policy,
        &mut invalid,
    )?;
    restore_setting(
        &mut configs.cover,
        doc.cover_config.take(),
        read_cover_config,
        policy,
        &mut invalid,
    )?;
    restore_setting(
        &mut configs.perception,
        doc.perception_config.take(),
        read_perception_config,
        policy,
        &mut invalid,
    )?;
    let actions = match mode {
        RestoreMode::Session(_) => Some(std::mem::take(&mut doc.actions)),
        RestoreMode::Resume(_) | RestoreMode::Checkpoint(..) => None,
    };
    let input_capture = match mode {
        // A resumed run's holds only the end of one that was open.
        RestoreMode::Session(_) | RestoreMode::Resume(_) => doc.input_capture.take(),
        RestoreMode::Checkpoint(..) => None,
    };
    let listed = doc
        .entities
        .iter()
        .enumerate()
        .map(|(i, entity)| (entity, format!("/entities/{i}")))
        .chain(
            doc.presentation
                .iter()
                .enumerate()
                .map(|(i, entity)| (entity, format!("/presentation/{i}"))),
        );
    let lossless = policy == DriftPolicy::Lossless;
    let mut lost = Vec::new();
    for (entity, doc_path) in listed {
        let id = EntityId::new(entity.index, entity.generation);
        for (name, snapshot_value) in &entity.components {
            migrate_component(
                engine.registry(),
                &mut world,
                id,
                name,
                snapshot_value,
                &doc_path,
                &mut entries,
                &mut invalid,
                lossless,
                &mut lost,
            )?;
        }
    }
    engine.restore_end(RestorePhase::Components);
    engine.restore_begin(RestorePhase::Columns);
    if let Some(columns) = columns {
        install_columns(engine.registry(), &mut world, columns)?;
    }
    engine.restore_end(RestorePhase::Columns);
    check_residue_numbers(engine.registry(), &doc.residue)?;
    // Whether a value was read and came back another: the case the field rule is about.
    let mut changed = !lost.is_empty();
    let mut kept = Vec::new();
    if lossless {
        changed |= check_residue(engine.registry(), &doc.residue, &mut lost, &mut kept);
    }
    let mut blocking = entries.iter().filter(|entry| match policy {
        DriftPolicy::Migrate => false,
        DriftPolicy::Refuse => true,
        DriftPolicy::Lossless => is_lossy(entry),
    });
    // A field that is gone, as a renamed one is.
    let gone = lossless
        && entries.iter().any(|entry| {
            matches!(entry, RestoreEntry::ComponentMigrated { removed, .. } if !removed.is_empty())
        });
    let by_rule = |refusal: Diagnostic, holds: bool| match holds {
        true => refusal.with_help(FIELD_RULE),
        false => refusal,
    };
    if let Some(first) = blocking.next() {
        let first = match first {
            RestoreEntry::SnapshotFieldUnknown { field } => {
                format!("unknown top-level snapshot field `{field}`")
            }
            other => format!("{other:?}"),
        };
        let refusal = Diagnostic::new(
            code::RUN_SAVE_RESUME_REFUSED,
            format!(
                "restoring would change the run: {} schema drift(s), first: {first}",
                1 + blocking.count()
            ),
        );
        return Err(by_rule(refusal, gone));
    }
    if let Some(first) = lost.first() {
        let refusal = Diagnostic::new(
            code::RUN_SAVE_RESUME_REFUSED,
            format!(
                "restoring would lose state: {} component value(s) changed, first: {first}",
                lost.len()
            ),
        );
        return Err(by_rule(refusal, changed));
    }

    // The tick rate the restored driver will run at, bound once so the solver's integration step and
    // the driver's timestep cannot disagree.
    let tick_rate = ludion_core::time::TickRate::DEFAULT;
    // The solver rides as an ordinary world resource, so it goes in before the driver takes the
    // world; an absent field inserts nothing, and the world is new, so there is nothing stale to
    // remove.
    engine.restore_begin(RestorePhase::Physics);
    let blob = match (physics_bytes, &doc.physics) {
        (Some(bytes), _) => Some(Cow::Borrowed(bytes)),
        (None, Some(text)) => Some(Cow::Owned(decode_physics(text)?)),
        (None, None) => None,
    };
    if let Some(blob) = blob {
        let mut physics = restore_physics(&blob, tick_rate)?;
        // The side table the write refills each tick; a layer-table drift below can wake partners
        // before that, and the wake order follows the restored spawn ranks.
        physics.sync_spawn_ranks(&world);
        physics.sync_query_layers(&world);
        physics.sync_surface_tags(&world);
        // The decoded solver has no layer table until the next physics write; a game system that
        // moves a character before then would ignore `physics.layers`.
        if let Some(scene) = &scene_physics {
            physics.apply_settings(&crate::scene_physics::settings(scene));
        }
        world.insert_resource(physics);
    }
    engine.restore_end(RestorePhase::Physics);
    engine.restore_begin(RestorePhase::Indices);
    if let Some(walk) = doc.animation_walk.clone() {
        world.insert_resource(walk);
    }
    if let Some(entries) = doc.spatial_index.take() {
        world.insert_resource(SpatialIndex::from_entries(entries));
    }
    if let Some(projectiles) = &doc.projectiles {
        match restore_projectiles(projectiles, engine.projectile_config.as_ref())? {
            RestoredPool::Pool(pool) => {
                world.insert_resource(*pool);
            }
            RestoredPool::Dropped if refuses_loss(policy) => {
                return Err(Diagnostic::new(
                    code::RUN_SAVE_RESUME_REFUSED,
                    "restoring would lose the projectiles in flight: this build configures no \
                     projectile pool",
                ));
            }
            RestoredPool::Dropped => {}
            RestoredPool::Refused(warning) if refuses_loss(policy) => {
                return Err(Diagnostic::new(
                    code::RUN_SAVE_RESUME_REFUSED,
                    format!(
                        "restoring would lose the projectiles in flight: {}",
                        warning.message
                    ),
                ));
            }
            RestoredPool::Refused(warning) => invalid.push(warning),
        }
    }
    if let Some(items) = doc.spatial_index_3d.take() {
        let mut index = ludion_spatial::spatial3d::Index3d::new();
        items.into_iter().for_each(|item| index.push(item));
        index.build();
        world.insert_resource(index);
    }
    if let Some(entries) = doc.follower_motions.take() {
        world.insert_resource(FollowerMotions::from_entries(entries));
    }
    engine.restore_end(RestorePhase::Indices);
    engine.restore_begin(RestorePhase::Schedule);

    // Rebuilt so a restored engine keeps running its systems — restore resets the world, but the
    // schedule is engine configuration that must survive it (the same fix as `scene.load`).
    let schedule = engine.build_schedule(scene_physics.as_ref());
    let (driver_frame, driver_run_state, driver_speed) = match mode {
        RestoreMode::Session(_) | RestoreMode::Resume(_) => {
            (FrameIndex::new(doc.frame), doc.run_state, speed)
        }
        // A disk slot can be ahead of a fresh boot; the frame never moves back.
        RestoreMode::Checkpoint(slot, _) => (
            engine.frame().max(slot.info.frame),
            engine.run_state(),
            engine.speed(),
        ),
    };
    let driver = ludion_sim::SimDriver::restore(
        world,
        schedule,
        DriverRestore {
            rng: doc.rng,
            // The snapshot has always carried the run's seed; the `WorldSeed` resource is rebuilt
            // from it rather than from a new snapshot field, so old snapshots restore unchanged.
            world_seed: doc.seed,
            frame: driver_frame,
            run_state: driver_run_state,
            speed: driver_speed,
            tick_rate,
        },
    );

    // Adopt the snapshot's reload log so the restore re-applies each reloaded doc off-disk (audit
    // finding 2.1); an empty log — including an older snapshot that predates the field — restores the
    // pre-fix clean-disk rebuild.
    let doc_reloads =
        crate::docs::DocReloadLog::from_entries(doc.doc_reloads.into_iter().map(|reload| {
            crate::docs::DocReload {
                kind: reload.kind,
                key: reload.key,
                document: reload.document,
                applied: reload.applied,
            }
        }));

    // Adopt the snapshot's scene residue for the same reason: a return performed after this restore
    // must re-apply what the snapshotted session kept, not arrive at a scene with no memory. An empty
    // set — a game that marks nothing, or an older snapshot predating the field — adopts nothing.
    let residue = doc
        .residue
        .into_iter()
        .map(|scene| {
            (
                scene.scene,
                crate::transition::SceneResidue {
                    records: scene
                        .records
                        .into_iter()
                        .map(|record| crate::transition::ResidueRecord {
                            name: record.name,
                            authored: record.authored,
                            bag: record.bag,
                            refs: record.refs,
                        })
                        .collect(),
                    last_visit: ludion_core::time::FrameIndex::new(scene.last_visit),
                },
            )
        })
        .collect();

    // A slot's own document has no store; only a session restore installs one.
    let checkpoints = match (mode, doc.checkpoints.take()) {
        (RestoreMode::Session(_) | RestoreMode::Resume(_), Some(store)) => {
            let from_save = matches!(mode, RestoreMode::Resume(_));
            Some(store.into_store(from_save).map_err(|reason| {
                Diagnostic::new(
                    code::PROTOCOL_SNAPSHOT_INVALID,
                    format!("snapshot document is not a valid engine snapshot: {reason}"),
                )
            })?)
        }
        _ => None,
    };

    let sequence_seek = match (mode, doc.sequence_seek.take()) {
        (RestoreMode::Session(_) | RestoreMode::Resume(_), Some(stash)) => {
            Some(crate::sequences::wire::SequenceSeek {
                player: stash.player,
                snapshot: std::sync::Arc::new(stash.snapshot),
            })
        }
        _ => None,
    };

    let frame = doc.frame;
    if matches!(mode, RestoreMode::Resume(_)) {
        // The save's device facts are another session's.
        doc.input.set_devices(engine.device_facts());
    }
    let restored = RestoredWorld {
        driver,
        seed: doc.seed,
        scene: doc.scene,
        scene_name: doc.scene_name,
        profile: doc.profile,
        scene_physics,
        doc_reloads,
        residue,
        game_clock: doc.game_clock,
        input: doc.input,
        pending_input: doc.pending_input,
        actions,
        input_capture,
        configs,
        preferences,
        arrived_by_restart: doc.arrived_by_restart,
        render_extent,
        checkpoints,
        sequence_seek,
    };
    engine.restore_end(RestorePhase::Schedule);
    Ok(Decoded {
        restored,
        entries,
        invalid,
        missing_settings,
        frame,
        kept,
    })
}

fn install(
    engine: &mut Engine,
    decoded: Decoded,
    mode: RestoreMode<'_>,
) -> Result<(RestoreReport, Vec<KeptMigration>), Diagnostic> {
    let Decoded {
        restored,
        entries,
        invalid,
        missing_settings,
        frame,
        kept,
    } = decoded;
    match mode {
        RestoreMode::Session(_) | RestoreMode::Resume(_) => engine.install_restored(restored),
        RestoreMode::Checkpoint(slot, _) => engine.install_checkpoint(restored, slot),
    }
    .map_err(crate::commands::collapse)?;

    for diagnostic in invalid {
        let key = format!(
            "restore@{frame} {} {}",
            diagnostic.path.as_deref().unwrap_or_default(),
            diagnostic.code.as_str()
        );
        crate::diagnostics::report_full(engine.world_mut(), key, diagnostic);
    }

    if missing_settings {
        crate::diagnostics::report(
            engine.world_mut(),
            code::PHYSICS_SNAPSHOT_NO_SETTINGS,
            format!("restore@{frame}"),
            "the snapshot carries solver state but no scene physics settings, so physics will not \
             step after this restore; re-take the snapshot from a session whose scene declares a \
             `physics:` block",
        );
    }

    Ok((RestoreReport { entries }, kept))
}

/// Names in `lost` each residue component this build would not give back value for value. They are
/// tried in a throwaway world: the restored one's ids and resources stay as they are. Says whether
/// one of them was read and came back another value.
fn check_residue(
    registry: &ludion_ecs::Registry,
    residue: &[SceneResidueDoc],
    lost: &mut Vec<String>,
    filled_in: &mut Vec<KeptMigration>,
) -> bool {
    let mut changed = false;
    let mut probe = ludion_ecs::World::new();
    for scene in residue {
        for record in &scene.records {
            let entity = probe.spawn();
            for (name, value) in &record.bag {
                let read = registry
                    .deserialize_insert(name, value, &mut probe, entity)
                    .is_ok();
                let after = read
                    .then(|| registry.serialize(name, &probe, entity).ok().flatten())
                    .flatten();
                let kept = after
                    .as_ref()
                    .is_some_and(|after| crate::field_diff::contains_cleared(after, value));
                if let Some(after) = after.filter(|_| kept) {
                    let (filled, _) = crate::field_diff::diff_fields(value, &after);
                    if !filled.is_empty() {
                        filled_in.push(KeptMigration {
                            place: KeptPlace::Scene(scene.scene.clone()),
                            name: record.name.clone(),
                            component: name.clone(),
                            filled,
                        });
                    }
                }
                if !kept {
                    changed |= read;
                    let why = retired_reason(registry, name, value)
                        .map(|why| format!(": {why}"))
                        .unwrap_or_default();
                    lost.push(format!("{name} kept by scene `{}`{why}", scene.scene));
                }
            }
        }
    }
    changed
}

/// The JSON pointer, below `document`, of the first number of it that `written`, the value it came
/// back as, holds `null` for: a number its field could not hold, kept as infinity.
fn lost_number(document: &Value, written: &Value) -> Option<String> {
    match (document, written) {
        (Value::Number(_), Value::Null) => Some(String::new()),
        (Value::Object(document), Value::Object(written)) => {
            written.iter().find_map(|(key, value)| {
                let below = lost_number(document.get(key)?, value)?;
                let key = key.replace('~', "~0").replace('/', "~1");
                Some(format!("/{key}{below}"))
            })
        }
        (Value::Array(document), Value::Array(written)) => document
            .iter()
            .zip(written)
            .enumerate()
            .find_map(|(i, (document, value))| {
                lost_number(document, value).map(|below| format!("/{i}{below}"))
            }),
        _ => None,
    }
}

/// [`refuse_infinity`]'s help for a number read from a saved document.
const WIDE_IN_DOCUMENT: &str =
    "correct the number in the document; the running world was not replaced";

/// Refuses component `name` of `entity` when a number of `document`, the value it was read from,
/// is held as infinity: every later snapshot of the session would fail. `written` is the component
/// serialized again. Only a document holding a number an `f32` cannot is looked at further, so a
/// restore of any other costs one scan of it. `at` is the pointer of `document`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn refuse_infinity(
    registry: &ludion_ecs::Registry,
    world: &ludion_ecs::World,
    entity: EntityId,
    name: &str,
    document: &Value,
    written: &Value,
    at: &str,
    help: &str,
) -> Result<(), Diagnostic> {
    if !holds_a_wide_number(document) {
        return Ok(());
    }
    let Some(info) = registry.get(name) else {
        return Ok(());
    };
    let Some(erased) = info.serialize_erased(world, entity)? else {
        return Ok(());
    };
    let non_finite = ludion_sim::non_finite_count(erased)
        .map_err(|error| info.serialize_failed(entity, &error))?;
    if non_finite == 0 {
        return Ok(());
    }
    let below = lost_number(document, written).unwrap_or_default();
    Err(Diagnostic::new(
        code::SCENE_COMPONENT_MISMATCH,
        format!("component `{name}` holds a number outside the f32 range (±3.4e38)"),
    )
    .with_path(format!("{at}{below}"))
    .with_help(help))
}

/// Whether `value` holds a number an `f32` cannot.
pub(crate) fn holds_a_wide_number(value: &Value) -> bool {
    match value {
        Value::Number(number) => number
            .as_f64()
            .is_some_and(|wide| wide.abs() > f64::from(f32::MAX)),
        Value::Array(items) => items.iter().any(holds_a_wide_number),
        Value::Object(fields) => fields.values().any(holds_a_wide_number),
        _ => false,
    }
}

/// [`refuse_infinity`] for the residue, which stays a document until its scene is loaded again.
/// Only a component holding a number an `f32` cannot is read, into a throwaway world.
fn check_residue_numbers(
    registry: &ludion_ecs::Registry,
    residue: &[SceneResidueDoc],
) -> Result<(), Diagnostic> {
    let mut probe = ludion_ecs::World::new();
    for (i, scene) in residue.iter().enumerate() {
        for (j, record) in scene.records.iter().enumerate() {
            for (k, (name, value)) in record.bag.iter().enumerate() {
                if !holds_a_wide_number(value) {
                    continue;
                }
                let entity = probe.spawn();
                if registry
                    .deserialize_insert(name, value, &mut probe, entity)
                    .is_ok()
                    && let Ok(Some(written)) = registry.serialize(name, &probe, entity)
                {
                    let at = format!("/residue/{i}/records/{j}/bag/{k}/1");
                    refuse_infinity(
                        registry,
                        &probe,
                        entity,
                        name,
                        value,
                        &written,
                        &at,
                        WIDE_IN_DOCUMENT,
                    )?;
                }
            }
        }
    }
    Ok(())
}

/// The removal message and way out of a value written in a spelling `name` no longer reads, which
/// says more than the serde error it fails with.
fn retired_reason(registry: &ludion_ecs::Registry, name: &str, value: &Value) -> Option<String> {
    let retired = registry.get(name)?.retired_spelling(value)?;
    Some(match retired.help {
        Some(help) => format!("{}; {help}", retired.message),
        None => retired.message,
    })
}

/// Migrates one snapshotted component onto `entity`, pushing a [`RestoreEntry`] for any drift.
///
/// The three outcomes (drop-unregistered / drop-undeserializable / kept-with-field-diff) are exactly
/// the migration policy documented on [`restore_into`]. A component that restores byte-identically
/// pushes nothing. Under `lossless`, a kept component whose restored value no longer contains the
/// snapshot's is named in `lost`. A kept component whose value fails its schema or semantic check also lands in
/// `invalid`, each diagnostic's path prefixed with `doc_path/components/<name>`.
///
/// # Errors
/// `L1014` for a kept value that cannot be written back: a number above its field's `f32` range.
#[allow(clippy::too_many_arguments)]
fn migrate_component(
    registry: &ludion_ecs::Registry,
    world: &mut ludion_ecs::World,
    entity: EntityId,
    name: &str,
    snapshot_value: &Value,
    doc_path: &str,
    entries: &mut Vec<RestoreEntry>,
    invalid: &mut Vec<Diagnostic>,
    lossless: bool,
    lost: &mut Vec<String>,
) -> Result<(), Diagnostic> {
    // 1. A component this build no longer registers is dropped (L3015).
    if registry.get(name).is_none() {
        entries.push(RestoreEntry::ComponentUnregistered {
            entity,
            component: name.to_string(),
        });
        return Ok(());
    }

    // 1b. The value is checked as a scene or wire value would be, but only reported: it is kept either
    //     way (see the policy on `restore_into`).
    let mut failures = ludion_scene::check_component(name, snapshot_value, registry);
    if failures.is_empty()
        && let Some(info) = registry.get(name)
    {
        failures = info.validate_semantics(snapshot_value);
    }

    // 2. A value that no longer deserializes is dropped, carrying the serde error (L3016). Added
    //    fields fill from serde defaults *inside* this deserialize; only a value that fails entirely
    //    lands here.
    if let Err(diagnostic) = registry.deserialize_insert(name, snapshot_value, world, entity) {
        entries.push(RestoreEntry::ComponentUndeserializable {
            entity,
            component: name.to_string(),
            error: retired_reason(registry, name, snapshot_value).unwrap_or(diagnostic.message),
        });
        return Ok(());
    }

    // Reported only now: a value that was dropped above is not "kept", and says so already.
    for mut diagnostic in failures {
        diagnostic.path = Some(format!(
            "{doc_path}/components/{name}{}",
            diagnostic.path.as_deref().unwrap_or_default()
        ));
        invalid.push(diagnostic);
    }

    // 3. Kept — but compute the honest field diff by re-serializing the inserted value and comparing
    //    its keys against the snapshot's. Keys only the re-serialized value has were filled from
    //    defaults; keys only the snapshot had were dropped from the type. Report only a real change.
    let written = registry.serialize(name, world, entity);
    if let Ok(Some(reserialized)) = &written {
        let at = format!("{doc_path}/components/{name}");
        refuse_infinity(
            registry,
            world,
            entity,
            name,
            snapshot_value,
            reserialized,
            &at,
            WIDE_IN_DOCUMENT,
        )?;
    }
    if let Ok(Some(reserialized)) = written {
        let (filled, removed) = crate::field_diff::diff_fields(snapshot_value, &reserialized);
        // The key diff misses a change inside a list, an enum value or a number.
        if lossless && !crate::field_diff::contains(&reserialized, snapshot_value) {
            lost.push(format!(
                "{name} on entity {}v{}",
                entity.index(),
                entity.generation()
            ));
        }
        if !filled.is_empty() || !removed.is_empty() {
            entries.push(RestoreEntry::ComponentMigrated {
                entity,
                component: name.to_string(),
                filled,
                removed,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod surface_schema_tests {
    /// The snapshot schema carries the scene's declared surfaces.
    #[test]
    fn the_snapshot_schema_names_the_surface_fields() {
        let schema = super::snapshot_schema().to_string();
        assert!(schema.contains("\"surfaces\""), "{schema}");
        assert!(schema.contains("default_surface"), "{schema}");
    }

    /// Guards the `LayerSet` config field: `replay_content_hash` covers the prose-stripped schema,
    /// so a `$ref` or definition named `LayerSet` is what would move it and fail every committed
    /// replay; the field must stay a plain list of names.
    #[test]
    fn the_snapshot_schema_spells_projectile_ignore_layers_inline() {
        let schema = ludion_protocol::schema::strip_prose(super::snapshot_schema()).to_string();
        assert!(schema.contains("ignore_layers"), "{schema}");
        assert!(!schema.contains("LayerSet"), "{schema}");
    }
}

#[cfg(test)]
mod clock_and_store_schema_tests {
    /// The clock's scale fields and the checkpoint store are part of the typed schema a replay's
    /// content hash covers.
    #[test]
    fn the_snapshot_schema_names_the_clock_scale_fields_and_the_store() {
        let schema = super::snapshot_schema().to_string();
        for name in ["slowed_q16", "pending_q16", "step_q16", "checkpoints"] {
            assert!(schema.contains(name), "{name} is in the schema");
        }
    }

    /// The seek stash is part of what `replay_content_hash` covers.
    #[test]
    fn the_snapshot_schema_names_the_sequence_seek_stash() {
        let schema = super::snapshot_schema().to_string();
        assert!(
            schema.contains("sequence_seek"),
            "sequence_seek is in the schema"
        );
    }

    /// The gesture state, the input overrides and the settings view are part of what
    /// `replay_content_hash` covers.
    #[test]
    fn the_snapshot_schema_names_the_actions_overrides_and_settings() {
        let schema = super::snapshot_schema().to_string();
        for name in ["\"actions\"", "\"input_bindings\"", "\"settings\""] {
            assert!(schema.contains(name), "{name} is in the schema");
        }
    }
}
