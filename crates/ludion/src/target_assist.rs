//! Target help: a hero with [`TargetAssist`] gets one attack target per tick, chosen from the
//! `spatial3d` index by its stick or facing, kept against noise, hidden behind blocker layers, and
//! switched left or right on request; the engine writes [`TargetAssistState`], and the game turns
//! toward the pick with [`turn_toward`].
//!
//! The components are an explicit opt-in, never part of the built-in registry, so a game that does
//! not call [`register`] keeps its registration order and `WorldHash`.
//!
//! ```
//! let mut registry = ludion_ecs::Registry::new();
//! ludion::target_assist::register(&mut registry).unwrap();
//! assert!(registry.get("TargetAssist").is_some());
//! ```
//!
//! In a game: `Engine::builder().components(ludion::target_assist::register)`, then schedule the
//! game's controls (writing [`TargetAssistInput`]) → `spatial3d_rebuild` → [`target_assist_step`]
//! → the game's facing and attack. The guide is `ludion docs target-assist`; the runnable game is
//! `cargo run -p ludion --example target_assist`.

pub use ludion_engine::components::{
    TargetAssist, TargetAssistInput, TargetAssistState, TargetSwitch,
};
pub use ludion_engine::target_assist::{register, target_assist_step};
pub use ludion_spatial::target::{turn_toward, wrap_deg, yaw_toward};
