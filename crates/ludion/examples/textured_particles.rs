//! **Textured particles** — a torch's smoke cycling a flipbook sheet, and ground dust that plays its
//! sheet once over each mote's life and fades softly where it meets the floor.
//!
//! A [`ParticleEmitter`] gains three drawn-only fields: `texture` (a PNG on the content root; the
//! texel alpha is coverage), `flipbook` (that sheet read as `columns × rows` equal cells, row-major
//! from the top-left, played `loop` at `fps` or once over each particle's `life`) and `soft` (a fade
//! distance in metres where the particle nears opaque geometry).
//!
//! **The one rule worth learning: the frame is chosen at draw time, never stored.** Extract picks
//! each particle's cell from its age on the gameplay clock, so slow motion and a held clock follow
//! with no code, and there is nothing to step, save or hash — the world, its `WorldHash` and a
//! replay are the same with or without a flipbook.
//!
//! The project root here points at the gallery's committed sheets
//! (`examples/gallery/particles-textured/sheets/`) so the example needs no files of its own; a real
//! game resolves `texture` against its own content root.
//!
//! Everything above the `main` divider is copyable into a real game.
//!
//! Run it headless (prints each emitter's particle count and the distinct frames it shows):
//!
//! ```text
//! cargo run -p ludion --example textured_particles
//! ```

use ludion::prelude::*;
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// The game: nothing to register — the fields are built in. A real game's `main` is
/// `ludion::run(game())`.
pub fn game() -> EngineBuilder {
    Engine::builder().project_root(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/gallery/particles-textured"
    ))
}

/// A camera, a ground plane, the torch smoke (a 4×4 sheet looping at 12 fps) and the ground dust
/// (a 4×2 sheet played once per mote's life, soft against the floor within 0.3 m).
pub const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 2.0
          - 8.0
      Camera: {}
  - name: ground
    components:
      Transform:
        scale:
          - 10.0
          - 1.0
          - 10.0
      Mesh:
        shape: plane
  - name: torch_smoke
    components:
      Transform:
        translation:
          - -1.5
          - 1.0
          - 0.0
      ParticleEmitter:
        rate: 16.0
        life:
          - 1.5
          - 2.0
        speed:
          - 0.4
          - 0.8
        spread_deg: 12.0
        gravity: -0.6
        start_size: 0.4
        end_size: 1.2
        seed: 7
        texture: sheets/smoke.png
        flipbook:
          columns: 4
          rows: 4
          fps: 12.0
  - name: ground_dust
    components:
      Transform:
        translation:
          - 1.5
          - 0.1
          - 0.0
      ParticleEmitter:
        shape: disc
        extent:
          - 1.0
          - 0.0
          - 0.0
        rate: 20.0
        life:
          - 1.0
          - 1.5
        speed:
          - 0.05
          - 0.2
        start_size: 0.5
        end_size: 0.7
        seed: 9
        texture: sheets/dust.png
        flipbook:
          columns: 4
          rows: 2
          mode: life
        soft: 0.3
";

/// Builds [`game`] on [`SCENE`].
///
/// # Errors
/// The build or scene diagnostics.
pub fn build() -> Result<Engine, Vec<Diagnostic>> {
    let mut engine = game().build().map_err(|diagnostic| vec![diagnostic])?;
    engine.load_inline_scene(SCENE)?;
    Ok(engine)
}

/// What the renderer would draw this tick, per particle in extract order: the texture index, the
/// sheet cell `[u0, v0, u1, v1]` and the soft fade distance.
pub fn drawn(engine: &mut Engine) -> Vec<(Option<usize>, [f32; 4], f32)> {
    let (scene, _) = engine.extract_present_scene().expect("the scene extracts");
    scene
        .particles
        .iter()
        .map(|p| (p.texture, p.uv, p.soft))
        .collect()
}

// --- Headless demo `main` ------------------------------------------------------------------------

/// The whole texture: what a textured particle without a flipbook samples.
const FULL_UV: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

/// Runs twenty ticks and reports, per emitter, how many particles draw and how many distinct
/// sheet cells they show. Deterministic, no window.
fn main() -> ExitCode {
    let mut engine = match build() {
        Ok(engine) => engine,
        Err(diagnostics) => {
            for diagnostic in diagnostics {
                eprintln!("{diagnostic}");
            }
            return ExitCode::FAILURE;
        }
    };
    for _ in 0..20 {
        engine.advance_live();
    }
    let particles = drawn(&mut engine);

    // The smoke is the emitter without `soft`; the dust fades within 0.3 m.
    for (name, soft) in [("torch_smoke", false), ("ground_dust", true)] {
        let mine: Vec<_> = particles
            .iter()
            .filter(|(_, _, fade)| (*fade > 0.0) == soft)
            .collect();
        let mut frames: Vec<[u32; 4]> =
            mine.iter().map(|(_, uv, _)| uv.map(f32::to_bits)).collect();
        frames.sort_unstable();
        frames.dedup();
        println!(
            "{name:<12} {} particles showing {} distinct frames",
            mine.len(),
            frames.len()
        );
    }
    if particles
        .iter()
        .any(|(texture, uv, _)| texture.is_none() || *uv == FULL_UV)
    {
        eprintln!("a particle drew without its sheet cell");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
