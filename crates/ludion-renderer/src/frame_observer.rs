//! The clock-free seam through which a frame reports its preparation phases.
//!
//! A [`FrameObserver`] is called at the boundaries of each named span of frame preparation: the CPU
//! phases that build the frame's uploads and draws, and the GPU phases ([`FramePhase::is_gpu`]) that
//! submit uploads and bakes. The trait has no clock — the implementor owns it, as with every observer
//! in the engine.
//!
//! GPU work is asynchronous, so a GPU phase fences (a device poll) after its work iff the observer's
//! [`fences`](FrameObserver::fences) says so: the GPU time then lands in the phase that submitted it
//! rather than in the frame's readback wait. A CPU phase never fences, so a non-fencing observer can
//! time a frame without changing what it waits on. An unobserved frame fences nothing and submits
//! exactly what it always did.
//!
//! Top-level phases run in [`FramePhase::ALL`] order. [`FramePhase::Graph`] is emitted only by
//! [`Renderer::render_frame`](crate::Renderer::render_frame); every phase after it begins and ends on
//! each prepared frame, even when the frame skips its work, except [`FramePhase::ProbeBake`], which
//! nests inside [`FramePhase::Views`] once per probe captured (never when the store holds them all).

/// A bracketed span of frame preparation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FramePhase {
    /// Building and scheduling the frame graph.
    Graph,
    /// Resolving the reflection probes and rendering the secondary views.
    Views,
    /// The camera uniform, the bone palette and the camera bind groups.
    Palette,
    /// The clustered light group.
    Lights,
    /// The sun's cascade fit and uniform.
    Sun,
    /// Uploading textures, mesh maps (with their mip chains), mesh buffers and the environment
    /// prefilter.
    Upload,
    /// Resolving the static scene.
    Statics,
    /// Uploading the voxel grid and baking the GI probes.
    GiBake,
    /// Packing the mesh batch, the static remap and the silhouette draws.
    Batch,
    /// The silhouette, probe, exposure, decal, local-shadow and scatter inputs of the passes.
    PassInputs,
    /// The caster bounds, the cull views and the world cull, through the static copies' submit.
    Cull,
    /// The remaining draws — casters, sprites, particles, text, UI — and the frame recorder.
    Draws,
    /// Capturing and prefiltering one reflection probe the store did not hold.
    ProbeBake,
}

impl FramePhase {
    /// Every phase, in the order a frame runs them (`ProbeBake` inside `Views`).
    pub const ALL: [FramePhase; 13] = [
        FramePhase::Graph,
        FramePhase::Views,
        FramePhase::Palette,
        FramePhase::Lights,
        FramePhase::Sun,
        FramePhase::Upload,
        FramePhase::Statics,
        FramePhase::GiBake,
        FramePhase::Batch,
        FramePhase::PassInputs,
        FramePhase::Cull,
        FramePhase::Draws,
        FramePhase::ProbeBake,
    ];

    /// The phase's snake_case name, as reports print it.
    pub fn name(self) -> &'static str {
        match self {
            FramePhase::Graph => "graph",
            FramePhase::Views => "views",
            FramePhase::Palette => "palette",
            FramePhase::Lights => "lights",
            FramePhase::Sun => "sun",
            FramePhase::Upload => "upload",
            FramePhase::Statics => "statics",
            FramePhase::GiBake => "gi_bake",
            FramePhase::Batch => "batch",
            FramePhase::PassInputs => "pass_inputs",
            FramePhase::Cull => "cull",
            FramePhase::Draws => "draws",
            FramePhase::ProbeBake => "probe_bake",
        }
    }

    /// Whether the phase submits GPU work, and so fences for an observer that [`fences`](FrameObserver::fences).
    pub fn is_gpu(self) -> bool {
        matches!(
            self,
            FramePhase::Upload | FramePhase::GiBake | FramePhase::ProbeBake
        )
    }
}

/// Receives frame-preparation events. Every `begin` is paired with an `end`.
pub trait FrameObserver {
    /// Whether a GPU phase fences after its work, so its GPU time is attributed to it. `false` by
    /// default: the frame then waits on exactly what an unobserved frame does.
    fn fences(&self) -> bool {
        false
    }
    /// A phase starts.
    fn begin(&mut self, phase: FramePhase);
    /// The phase last begun has finished — GPU work included when the observer fences.
    fn end(&mut self, phase: FramePhase);
}

/// Reports the start of `phase` to `observer`, if any.
pub(crate) fn begin_phase(observer: &mut Option<&mut dyn FrameObserver>, phase: FramePhase) {
    if let Some(observer) = observer.as_deref_mut() {
        observer.begin(phase);
    }
}

/// Reports the end of `phase` to `observer`, if any.
pub(crate) fn end_phase(observer: &mut Option<&mut dyn FrameObserver>, phase: FramePhase) {
    if let Some(observer) = observer.as_deref_mut() {
        observer.end(phase);
    }
}
