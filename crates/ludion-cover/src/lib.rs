#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Cover for the Ludion engine: from the posed solids of a world, the straight stretches of their
//! sides where a body can stand and is protected ([`all_runs`], [`Run`]), joined into the list
//! of places ([`places`], [`Place`]), each with what a body can do from it ([`Moves`]).
//!
//! A world lists its solids ([`CoverWorld`], [`CoverSolid`]) and hands out a [`SolidSource`] of
//! any few of them about any origin, which answers horizontal slices of one, where floors are,
//! the floor below a point, room for an upright body and which heights of a vertical rectangle
//! are blocked. Two-element points are `[x, z]`.
//!
//! # From solids to runs
//!
//! Runs are the first of three phases: each comes from a neighbourhood alone, and whatever joins
//! them across colliders and cells needs nothing but the runs.
//!
//! - The work is cut into units ([`units`]): a whole solid, or, for one wider than [`CELL`]
//!   (16 m) in `x` or `z`, one unit for each cell of the world where a face of it can give a side. A side that crosses a
//!   cell's border gives a run on each side of it, both ending [`End::Cut`] there.
//! - A unit's runs depend on the config, its solid's posed geometry, and the posed geometry of
//!   the solids within [`reach`] of it ([`unit_runs`]). Nothing else: not entity ids, the order
//!   of spawning, the thread count or the distance from the world's origin.
//! - Each floor is served by one slice of a solid, a multiple of [`SLICE_STEP`] high. Over uneven
//!   ground a side gives several runs that meet, ending [`End::Band`].
//! - A body stands `radius` plus one to two times `join_offset` out from a vertical face:
//!   [`Sample::offset`] is the distance it touches at, and it has room `join_offset` and
//!   `2 * join_offset` beyond that.
//!
//! # From runs to places
//!
//! [`join_runs`] is a pure function of the set of runs and the config: their order changes nothing.
//!
//! - A run lying within another on the same line is absorbed. Runs that go on from one another
//!   within `join_gap`, `join_offset`, `join_angle_deg` and a `step_height` of floor are linked
//!   across solids and cells, and share one line while it stays within those limits.
//! - Past a ledge or an obstacle the protection is measured one radius beyond the last station
//!   ([`Run::tails`]), and the place stops a radius short of where it ends. A place at least as
//!   wide as the body hides all of it. A narrower one leaves its edges out, by at most `radius`
//!   less `min(min_width / 2, radius)` on each side (0.15 m by default): each standing point is
//!   protected that far to each way, except toward an end where the side goes on.
//! - A gap or a slit up to `join_gap` wide, at any height, is closed, **and can still be seen
//!   through**. A wider one splits the place.
//! - Each stretch gets the highest level that it keeps over `min_width`, so a window wider than
//!   `join_gap` but narrower than `min_width` splits the high place and gets no place of its own.
//! - At a threshold, within `level_tolerance` under it, a side has the higher level.
//! - A high place ends one radius before a lower stretch, while the low one runs to the boundary
//!   ([`PlaceEnd::Level`]). Neighbours on a curve meet without that margin ([`PlaceEnd::Turn`]).
//! - Along a side that bends slowly the breaks are counted from its left end, so a change at one
//!   end may move every break: **ids may change along such a side**.
//!
//! # From places to moves
//!
//! [`place_moves`] reads a place again against the solids within [`moves_reach`] of it, never
//! against the runs, so a wall of tiles and a wall in one piece give equal answers: whether a
//! body leans or steps out past each end, where it sees over the side and where it vaults, with
//! the landing for each spot. A move is a fact about geometry alone ([`Moves`]). [`places`] fills
//! them in; [`Place::id`] does not cover them.
//!
//! # Kept up to date
//!
//! [`LocalPlaces`] holds the list of [`places`] and, given the entities whose solids changed,
//! works only what is near them again: their runs, the runs joined with those, and the moves of
//! the places beside them. The list is bit for bit that of [`places`], and [`Delta`] says what
//! changed. A long wall is one cluster of runs, and is joined whole.
//!
//! # Known limits
//!
//! - A face that leans, over a floor that climbs along it, is cut into short places, and a
//!   stretch under `min_width` gives none.
//! - Features narrower than `station_spacing` may be missed, and by a move's sight window those
//!   thinner than 5 cm, such as a pole.
//! - A slatted wall whose gap falls exactly on a slice height gives no side there.
//! - Room is tested for the standing body, so a low side under a low ceiling gives no run.
//! - A gap between two sides narrower than `join_gap` can still be seen through.
//! - Parts of a compound join into one outline only where their corners agree bit for bit, which
//!   turned parts need not: their runs then stop short of each other by 1 cm.
//!
//! # Boundary
//!
//! Pure and GPU-free: this crate knows neither physics nor the ECS (a source adapts either). Sim
//! tier: no `HashMap`, no wall clock, transcendentals through `ludion_core::math`.
//!
//! # Example
//!
//! A source holding one flat floor at `y = 0`:
//!
//! ```
//! use ludion_core::ids::EntityId;
//! use ludion_cover::{CoverSolid, Ground, SideSegment, SolidSource};
//!
//! struct Floor;
//! impl SolidSource for Floor {
//!     fn solid_count(&self) -> usize {
//!         1
//!     }
//!     fn solid(&self, _index: usize) -> CoverSolid {
//!         CoverSolid {
//!             entity: EntityId::new(0, 0),
//!             min: [-50.0, -1.0, -50.0],
//!             max: [50.0, 0.0, 50.0],
//!             offers: false,
//!             hollow: false,
//!         }
//!     }
//!     fn slice(&self, _: usize, _: f32, _: [f32; 2], _: [f32; 2], out: &mut Vec<SideSegment>) {
//!         out.clear();
//!     }
//!     fn floor_heights(&self, min: [f32; 3], max: [f32; 3], _: f32, out: &mut Vec<[f32; 2]>) {
//!         out.clear();
//!         if min[1] <= 0.0 && max[1] >= 0.0 {
//!             out.push([0.0, 0.0]);
//!         }
//!     }
//!     fn floor_below(&self, point: [f32; 3], max_drop: f32) -> Option<Ground> {
//!         (point[1] >= 0.0 && point[1] <= max_drop).then_some(Ground {
//!             y: 0.0,
//!             normal: [0.0, 1.0, 0.0],
//!         })
//!     }
//!     fn body_fits(&self, feet: [f32; 3], _radius: f32, _height: f32) -> bool {
//!         feet[1] >= 0.0
//!     }
//!     fn blocked_heights(
//!         &self,
//!         _: [f32; 2],
//!         _: [f32; 2],
//!         low: f32,
//!         high: f32,
//!         out: &mut Vec<[f32; 2]>,
//!     ) {
//!         out.clear();
//!         if low < 0.0 {
//!             out.push([low, high.min(0.0)]);
//!         }
//!     }
//! }
//!
//! assert_eq!(Floor.floor_below([0.0, 1.0, 0.0], 2.0).map(|g| g.y), Some(0.0));
//! ```

mod config;
mod join;
mod local;
mod moves;
mod places;
mod runs;
mod sides;
mod station;

use ludion_core::ids::EntityId;

pub use config::{ConfigFault, CoverConfig, Level};
#[doc(hidden)]
pub use local::related_pairs;
pub use local::{Delta, LocalPlaces};
#[doc(hidden)]
pub use moves::place_moves_unskipped;
pub use moves::{Moves, Vault, VaultPoint, moves_reach, place_moves};
pub use places::{Opening, Place, PlaceEnd, join_runs, places};
pub use runs::{
    CELL, EDGE, End, Gap, Run, SLICE_STEP, Sample, Tail, Unit, all_runs, reach, unit_runs, units,
};

/// One solid of a [`SolidSource`].
///
/// # Example
/// ```
/// use ludion_core::ids::EntityId;
/// use ludion_cover::CoverSolid;
///
/// let crate_box = CoverSolid {
///     entity: EntityId::new(3, 0),
///     min: [-0.5, 0.0, -0.5],
///     max: [0.5, 1.0, 0.5],
///     offers: true,
///     hollow: false,
/// };
/// assert!(crate_box.offers);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoverSolid {
    /// The entity the solid belongs to.
    pub entity: EntityId,
    /// Minimum corner of its box.
    pub min: [f32; 3],
    /// Maximum corner of its box.
    pub max: [f32; 3],
    /// Whether its sides are candidates for cover; the others only block and protect.
    pub offers: bool,
    /// Whether it is its surface only, as a triangle mesh is, so that a body wholly inside fits.
    pub hollow: bool,
}

/// One segment of a solid's outline at a height, in `[x, z]`.
///
/// # Example
/// ```
/// use ludion_cover::SideSegment;
///
/// let side = SideSegment {
///     a: [-1.0, 1.0],
///     b: [1.0, 1.0],
///     outward: [0.0, 1.0],
///     tilt_deg: 0.0,
///     round: false,
/// };
/// assert_eq!(side.outward, [0.0, 1.0]);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SideSegment {
    /// The left end, facing the solid (looking along `-outward`).
    pub a: [f32; 2],
    /// The right end.
    pub b: [f32; 2],
    /// Horizontal unit normal out of the solid.
    pub outward: [f32; 2],
    /// The face's angle from vertical in degrees, positive when its normal points up.
    pub tilt_deg: f32,
    /// Whether the face is curved.
    pub round: bool,
}

/// The floor found under a point.
///
/// # Example
/// ```
/// use ludion_cover::Ground;
///
/// let ground = Ground { y: 0.0, normal: [0.0, 1.0, 0.0] };
/// assert_eq!(ground.normal[1], 1.0);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ground {
    /// Its height.
    pub y: f32,
    /// Its unit normal, upward.
    pub normal: [f32; 3],
}

/// The posed solids cover is read from. Every answer is a pure function of the source and the
/// arguments, and each `out` is replaced, not appended to.
///
/// # Example
/// ```
/// use ludion_cover::SolidSource;
///
/// fn offering(source: &dyn SolidSource) -> usize {
///     (0..source.solid_count())
///         .filter(|&i| source.solid(i).offers)
///         .count()
/// }
/// # let _ = offering;
/// ```
pub trait SolidSource: Sync {
    /// How many solids there are.
    fn solid_count(&self) -> usize;
    /// Solid `index`, in ascending entity order.
    fn solid(&self, index: usize) -> CoverSolid;
    /// The sides of solid `index` at `height`: the segments of its outline that have a point in
    /// the closed box `min..max`, whole.
    fn slice(
        &self,
        index: usize,
        height: f32,
        min: [f32; 2],
        max: [f32; 2],
        out: &mut Vec<SideSegment>,
    );
    /// The heights at which something can be stood on inside the closed box `min..max`, floors
    /// no steeper than `max_slope_deg`: sorted, disjoint `[low, high]` intervals. It may claim
    /// more than [`floor_below`](Self::floor_below) finds on such slopes, never less.
    fn floor_heights(
        &self,
        min: [f32; 3],
        max: [f32; 3],
        max_slope_deg: f32,
        out: &mut Vec<[f32; 2]>,
    );
    /// The highest surface at or below `point` and no more than `max_drop` down.
    fn floor_below(&self, point: [f32; 3], max_drop: f32) -> Option<Ground>;
    /// Whether an upright capsule with its lowest point at `feet` is clear of every solid.
    fn body_fits(&self, feet: [f32; 3], radius: f32, height: f32) -> bool;
    /// The sorted, disjoint `[bottom, top]` intervals of the vertical rectangle over `from..to`,
    /// between `low` and `high`, that the solids block.
    fn blocked_heights(
        &self,
        from: [f32; 2],
        to: [f32; 2],
        low: f32,
        high: f32,
        out: &mut Vec<[f32; 2]>,
    );
}

/// A world of posed solids that hands out a [`SolidSource`] of any few of them about any origin.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, all_runs};
/// // `doc/wall.rs` implements this trait for a world of one wall on a flat floor.
/// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
/// # fn main() {
/// let world = Wall([wall([0.0; 3])]);
/// assert_eq!(world.solids().len(), 1);
/// assert_eq!(world.local([0.0; 3], &[0]).solid_count(), 1);
/// assert_eq!(all_runs(&world, &CoverConfig::default()).len(), 4);
/// # }
/// ```
pub trait CoverWorld: Sync {
    /// The source of a few of the solids.
    type Local<'a>: SolidSource
    where
        Self: 'a;
    /// Every solid, with its box in the world, in ascending entity order.
    fn solids(&self) -> &[CoverSolid];
    /// The solids at `picks` (ascending indices into [`solids`](Self::solids)), in that order, in
    /// coordinates relative to `origin`.
    fn local(&self, origin: [f32; 3], picks: &[usize]) -> Self::Local<'_>;
    /// The cells of side [`CELL`], on its multiples, that a face of solid `solid` (an index into
    /// [`solids`](Self::solids)) no flatter than `max_tilt_deg` from vertical can meet, ascending:
    /// a cell too many is possible, never one too few. `None` when the world cannot say, and every
    /// cell of the solid's box is worked. Asked only for a solid wider than a cell.
    fn side_cells(&self, solid: usize, max_tilt_deg: f32) -> Option<Vec<[i32; 2]>>;
}
