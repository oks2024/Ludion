//! Weapon trails: a [`Trail`] names two socket entities, `tip` and `base`, and the engine draws the
//! fading band they sweep. Drawn only: the sampled history, [`TrailHistory`], is no `WorldHash`
//! term and is never snapshotted.
//!
//! The component is an explicit opt-in, never part of the built-in registry, so a game that does
//! not call [`register`] keeps its registration order and `WorldHash`.
//!
//! ```
//! let mut registry = ludion_ecs::Registry::new();
//! ludion::trail::register(&mut registry).unwrap();
//! assert!(registry.get("Trail").is_some());
//! ```
//!
//! In a game: `Engine::builder().components(ludion::trail::register)`; the engine samples every
//! trail once per tick, nothing to schedule. The guide is `ludion docs weapon-trails`; the runnable
//! game is `cargo run -p ludion --example weapon_trail`.

pub use ludion_engine::components::{TRAIL_MAX_LIFE, TRAIL_MAX_SAMPLES, Trail};
pub use ludion_engine::trail::{TrailHistory, TrailRing, TrailSample, register};
