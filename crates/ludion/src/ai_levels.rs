//! AI update levels by distance: every agent with an [`AiRate`](crate::ai::AiRate) gets `full`,
//! `reduced` or `group_only` from its distance to the nearest [`AiFocus`] hero, in the bands of one
//! [`AiLevels`] director entity, with hysteresis so an agent on an edge does not flap.
//!
//! The components are an explicit opt-in, never part of the built-in registry, so a game that does
//! not call [`register`] keeps its registration order and `WorldHash`.
//!
//! ```
//! let mut registry = ludion_ecs::Registry::new();
//! ludion::ai_levels::register(&mut registry).unwrap();
//! assert!(registry.get("AiLevels").is_some());
//! ```
//!
//! In a game: `Engine::builder().components(ludion::ai_levels::register)`, then schedule the
//! movers → [`ai_levels_step`] → `ai_tick::<M>`. The guide is `ludion docs ai` (Update levels).

pub use ludion_engine::ai_levels::{ai_levels_step, register};
pub use ludion_engine::components::{AiFocus, AiLevels};
