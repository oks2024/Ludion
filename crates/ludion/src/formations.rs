//! Unit formations (`Plan/formations-and-group-movement.md`): a `Group` entity carries a
//! [`Formation`], its `GroupMember`s stand in its slots, and the engine writes [`FormationSlot`]
//! per member and [`FormationState`] per unit; a [`NavGroup`] routes the unit as one and the
//! engine writes its [`NavGroupRoute`].
//!
//! The components are an explicit opt-in, never part of the built-in registry: registering them
//! (and `Group`, which they sit on) by default would move registration order, and with it scene key
//! order and `WorldHash`, for every game that registers a machine later. A game that does not call
//! [`register`] sees no change.
//!
//! ```
//! let mut registry = ludion_ecs::Registry::new();
//! ludion::formations::register(&mut registry).unwrap();
//! assert!(registry.get("Formation").is_some() && registry.get("Group").is_some());
//! ```
//!
//! In a game: `Engine::builder().components(ludion::formations::register)`, then schedule
//! `nav_update` → [`formation_step`] → `nav_steer` → the game's mover. The guide is
//! `ludion docs formations`; the runnable game is `cargo run -p ludion --example formation_turn`.
//! A routed unit adds [`nav_group_step`] before [`formation_step`]: the guide is
//! `ludion docs group-movement`, the runnable game `cargo run -p ludion --example group_bridge`.

pub use ludion_engine::components::{
    ChokepointPhase, Formation, FormationBlock, FormationCustom, FormationFill, FormationLayout,
    FormationSlot, FormationSlotRecord, FormationState, FormationTurn, FormationWedge,
    GroupRouteStatus, NarrowMode, NavGroup, NavGroupGoal, NavGroupRoute, RouteChokepoint,
    SlotStatus, TurnMode,
};
pub use ludion_engine::formation::{
    formation_gaps, formation_slot_world, formation_step, register,
};
pub use ludion_engine::nav_group_step;
