//! Attack places: many attackers agree, deterministically, who attacks a target now and where the
//! rest stand. A target carries [`AttackPlaces`] (a ring of places and how many attack at once); an
//! attacker carries [`Attacker`] naming it. [`attack_places_step`] resolves each attacker to
//! `attacking` or `waiting` on a ring place, or `refused` when no place is free, and writes the
//! place's world point.
//!
//! The components are an explicit opt-in, never part of the built-in registry, so a game that does
//! not call [`register`] keeps its registration order and `WorldHash`.
//!
//! ```
//! let mut registry = ludion_ecs::Registry::new();
//! ludion::attack_places::register(&mut registry).unwrap();
//! assert!(registry.get("AttackPlaces").is_some());
//! assert!(registry.get("Attacker").is_some());
//! ```
//!
//! In a game: `Engine::builder().components(ludion::attack_places::register)`, then schedule the
//! movers → [`attack_places_step`] → `ai_levels_step` → `ai_tick::<M>` → nav steering.

pub use ludion_engine::attack_places::{attack_places_step, register};
pub use ludion_engine::components::{AttackPlaces, AttackRing, AttackState, Attacker};
