//! The clock-free seam through which an in-memory checkpoint restore reports where its time goes.
//!
//! The restore path calls a [`RestoreObserver`] at the boundaries of its phases, from the slot
//! lookup to the end of `commit_world`. The trait has no clock — time is the implementor's to read —
//! and the same rule as `LoadObserver` and `ExtractObserver` holds: observation never mutates, so an
//! attached observer cannot change the world, its hash or a replay. A detached observer costs one
//! `Option` test per boundary. `Decode`, `Entities`, `Components`, `Columns`, `Physics`, `Indices`
//! and `Schedule` live in the decode shared with `engine.restore` and run-save resume, so they fire
//! there too; only `Lookup`, `DocClone` and `Docs` are checkpoint-only (a `SlotBody::Document` slot
//! also skips `DocClone`, and its `serde_json` decode runs unbracketed between `Lookup` and
//! `Decode`). The commit phases (`Carry` … `Finish`) fire on every world rebuild: a scene load, a
//! switch, a session restore, a resume and a checkpoint restore. An observer meant for a checkpoint
//! restore attaches after the scene is up.

/// One bracketed block of a restore. The phases do not tile it: the time between them (the
/// drift-refusal check between `Columns` and `Physics`, a `Document` slot's decode, and the tail of
/// `restore_named` after `commit_world` — the scene path, the `SceneChanged` event and the
/// diagnostics reported after install) is in no phase, and a bench reports it as outside phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RestorePhase {
    /// The slot clone out of the checkpoint store.
    Lookup,
    /// The `SnapshotDoc` clone before decoding.
    DocClone,
    /// The decode's up-front checks: format, speed, extent, frame, input, scene physics.
    Decode,
    /// Entity id rebuild (`rebuild_ids`).
    Entities,
    /// The per-entity and presentation document maps through component migration.
    Components,
    /// Column install (`install_columns`).
    Columns,
    /// The physics blob: decode, restore and the index syncs.
    Physics,
    /// Animation walk, spatial indices, projectiles and follower motions.
    Indices,
    /// `build_schedule`, `SimDriver::restore` and the reload-log/residue conversion up to the
    /// restored world.
    Schedule,
    /// `install_checkpoint`'s `prepare_docs_for` and `emit_profile_text`.
    Docs,
    /// `commit_world` up to the swap: carrier, input and nav removal.
    Carry,
    /// The driver swap: the departing world's drop.
    Swap,
    /// The engine resource installs from `frame_timeline` through `install_projectiles`.
    Install,
    /// The carried nav's insert on a checkpoint restore that keeps it, else `install_nav` and the
    /// departed nav's inherit, which drops its caches; then the carried cover or `install_cover`.
    Nav,
    /// The service installs, `install_perception` through `install_plane`.
    Services,
    /// `install_animation_library`.
    AnimationLibrary,
    /// `install_paired_library`.
    PairedLibrary,
    /// `install_skin_rests`.
    SkinRests,
    /// `install_path_library`.
    PathLibrary,
    /// `install_font_library`, or the carried library's currency check.
    FontLibrary,
    /// The replay epoch bump, the prefab library match and `place`.
    PrefabLibrary,
    /// `install_collider_meshes`.
    ColliderMeshes,
    /// `sync_mesh_surfaces`.
    MeshSurfaces,
    /// The session match through the profile install.
    Session,
    /// The rest of `commit_world`.
    Finish,
}

impl RestorePhase {
    /// Every phase, in restore path order.
    pub const ALL: [RestorePhase; 25] = [
        RestorePhase::Lookup,
        RestorePhase::DocClone,
        RestorePhase::Decode,
        RestorePhase::Entities,
        RestorePhase::Components,
        RestorePhase::Columns,
        RestorePhase::Physics,
        RestorePhase::Indices,
        RestorePhase::Schedule,
        RestorePhase::Docs,
        RestorePhase::Carry,
        RestorePhase::Swap,
        RestorePhase::Install,
        RestorePhase::Nav,
        RestorePhase::Services,
        RestorePhase::AnimationLibrary,
        RestorePhase::PairedLibrary,
        RestorePhase::SkinRests,
        RestorePhase::PathLibrary,
        RestorePhase::FontLibrary,
        RestorePhase::PrefabLibrary,
        RestorePhase::ColliderMeshes,
        RestorePhase::MeshSurfaces,
        RestorePhase::Session,
        RestorePhase::Finish,
    ];

    /// The snake_case name a bench report carries.
    pub fn name(self) -> &'static str {
        match self {
            RestorePhase::Lookup => "lookup",
            RestorePhase::DocClone => "doc_clone",
            RestorePhase::Decode => "decode",
            RestorePhase::Entities => "entities",
            RestorePhase::Components => "components",
            RestorePhase::Columns => "columns",
            RestorePhase::Physics => "physics",
            RestorePhase::Indices => "indices",
            RestorePhase::Schedule => "schedule",
            RestorePhase::Docs => "docs",
            RestorePhase::Carry => "carry",
            RestorePhase::Swap => "swap",
            RestorePhase::Install => "install",
            RestorePhase::Nav => "nav",
            RestorePhase::Services => "services",
            RestorePhase::AnimationLibrary => "animation_library",
            RestorePhase::PairedLibrary => "paired_library",
            RestorePhase::SkinRests => "skin_rests",
            RestorePhase::PathLibrary => "path_library",
            RestorePhase::FontLibrary => "font_library",
            RestorePhase::PrefabLibrary => "prefab_library",
            RestorePhase::ColliderMeshes => "collider_meshes",
            RestorePhase::MeshSurfaces => "mesh_surfaces",
            RestorePhase::Session => "session",
            RestorePhase::Finish => "finish",
        }
    }
}

/// Receives a checkpoint restore's phase boundaries.
pub trait RestoreObserver: Send {
    /// A phase starts.
    fn begin(&mut self, phase: RestorePhase);
    /// The phase last begun ends. A failed restore may leave its phase open, never ended.
    fn end(&mut self, phase: RestorePhase);
}
