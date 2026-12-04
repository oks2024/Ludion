//! Formation slots for the Ludion engine: layouts, exact assignment, and the gap and joiner rules.
//!
//! [`slot_offsets`] turns a [`Layout`] (block, wedge or custom) into slot offsets; [`assign`] places
//! agents on slots by an exact minimum-cost solve over integer costs, which attack rings reuse; a
//! [`SlotTable`] owns one formation's slots and their [`SlotState`]s — who holds each slot, the gaps the
//! game holds open after a member leaves, how an expired gap fills from behind one rank per tick, and
//! where a joiner stands.
//!
//! The unit frame: x right, z forward, the origin at the front-centre; ranks go back along −z. Turning
//! the frame into the world is the caller's job.
//!
//! # Boundary
//!
//! Pure and GPU-free: no ECS, no serde, no navigation. Member ids are the caller's `u64`s and time is
//! the caller's unit. Nothing here is hashed or snapshotted; the caller stores what it needs. Sim
//! tier and deterministic by construction: positions are quantized to integer centimetres before any
//! cost is compared, ties resolve by input order and slot index, and no transcendental is used.
//!
//! # Example
//!
//! ```
//! use ludion_slots::{AssignScratch, Layout, Move, SlotTable};
//!
//! // Two files, two ranks: slots 0 and 1 in front, 2 and 3 behind them.
//! let layout = Layout::Block { files: 2 };
//! let mut table = SlotTable::build(&layout, [1.0, 1.0], 4).unwrap();
//! let members: Vec<(u64, [f32; 2])> = (1..=4).zip(table.offsets().to_vec()).collect();
//! let mut scratch = AssignScratch::default();
//! let placement = table.reassign(&layout, [1.0, 1.0], &members, &[], &mut scratch).unwrap();
//! assert_eq!(placement.assigned, vec![(1, 0), (2, 1), (3, 2), (4, 3)]);
//!
//! // Member 1 falls at tick 10; the gap is held for 5 ticks, then member 3 steps up.
//! assert_eq!(table.remove(1, 10), Some(0));
//! assert!(table.fill_step(14, 5, false).is_empty());
//! assert_eq!(table.fill_step(15, 5, false), vec![Move { member: 3, from: 2, to: 0 }]);
//! assert_eq!(table.slot_of(3), Some(0));
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod assign;
mod layout;
mod table;

pub use assign::{AssignScratch, assign};
pub use layout::{Layout, MAX_SLOTS, SlotError, slot_offsets};
pub use table::{Move, Placement, SlotState, SlotTable};
