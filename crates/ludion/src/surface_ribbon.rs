//! Surface ribbons: a [`SurfaceRibbon`] lays a long-lived mark on the ground along its entity's
//! path, and [`append`] lays finished marks in one call. Drawn only: the history,
//! [`SurfaceRibbonHistory`], is no `WorldHash` term and is never snapshotted.
//!
//! The component is an explicit opt-in, never part of the built-in registry, so a game that does
//! not call [`register`] keeps its registration order and `WorldHash`. In a game:
//! `Engine::builder().components(ludion::surface_ribbon::register)`; the engine samples every
//! ribbon once per tick, nothing to schedule.
//!
//! ```
//! use ludion::prelude::*;
//! use ludion::surface_ribbon::{self, RibbonPoint, SurfaceRibbonHistory};
//!
//! let mut engine = Engine::builder()
//!     .components(surface_ribbon::register)
//!     .build()
//!     .unwrap();
//! engine
//!     .load_inline_scene(
//!         "format: 1\nentities:\n  - components:\n      Transform: {}\n      SurfaceRibbon: {}\n",
//!     )
//!     .unwrap();
//! let car = engine.world().entities().next().unwrap();
//! let path: Vec<_> = (0..10)
//!     .map(|i| RibbonPoint {
//!         position: [i as f32, 0.0, 0.0],
//!         normal: [0.0, 1.0, 0.0],
//!         strength: 1.0,
//!     })
//!     .collect();
//! surface_ribbon::append(engine.world_mut(), car, &path);
//! let history = engine.world().resource::<SurfaceRibbonHistory>().unwrap();
//! assert_eq!(history.chunks(car).count(), 1);
//! surface_ribbon::clear(engine.world_mut());
//! ```

pub use ludion_engine::components::SurfaceRibbon;
pub use ludion_engine::surface_ribbon::{
    RibbonPoint, SurfaceRibbonHistory, append, clear, clear_ribbon, register,
};
