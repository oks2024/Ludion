//! Trails: a [`Trail`] draws a fading ribbon behind moving entities, either the band two socket
//! entities sweep (`tip` and `base`) or a camera-facing ribbon behind one point (`tip` and `width`).
//! Drawn only: the sampled history, [`TrailHistory`], is no `WorldHash` term and is never
//! snapshotted.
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
//! games are `cargo run -p ludion --example weapon_trail` (a band) and
//! `cargo run -p ludion --example ribbon_trail` (one point).

pub use ludion_engine::components::{TRAIL_MAX_LIFE, TRAIL_MAX_SAMPLES, Trail};
pub use ludion_engine::trail::{TrailHistory, TrailRing, TrailSample, register};
