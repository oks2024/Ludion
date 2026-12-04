//! Slot layouts: offsets in the unit frame, plus each slot's rank and "behind" neighbour.

use std::collections::BTreeMap;
use std::fmt;

/// The most slots a layout or a [`SlotTable`](crate::SlotTable) holds.
pub const MAX_SLOTS: usize = 256;

/// The shape a formation's slots take, in the unit frame (x right, z forward, origin at the
/// front-centre, ranks going back along −z).
#[derive(Clone, Debug, PartialEq)]
pub enum Layout {
    /// Ranks of `files` slots each; a partial last rank is centred.
    Block {
        /// Slots per rank.
        files: u32,
    },
    /// Rank `r` holds `2r + 1` slots, the point at the front; a partial last rank is centred.
    Wedge,
    /// Hand-placed offsets; the slot count is the list length.
    Custom(Vec<[f32; 2]>),
}

/// Why a layout cannot produce slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotError {
    /// The slot count is zero, or the custom list is empty.
    NoSlots,
    /// The slot count, or the custom list, exceeds [`MAX_SLOTS`].
    TooManySlots,
    /// A block layout with zero files.
    ZeroFiles,
    /// A spacing component is not finite or not strictly positive.
    BadSpacing,
    /// A custom offset is not finite.
    NonFinite,
    /// [`SlotTable::from_parts`](crate::SlotTable::from_parts) got offset and state lists of
    /// different lengths.
    PartsMismatch,
    /// [`assign`](crate::assign) got more agents than slots.
    TooManyAgents,
}

impl fmt::Display for SlotError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SlotError::NoSlots => {
                "the layout has no slots: give a count above zero or a non-empty custom list"
            }
            SlotError::TooManySlots => {
                "the layout has more than 256 slots (MAX_SLOTS): split the unit"
            }
            SlotError::ZeroFiles => "a block layout needs at least one file",
            SlotError::BadSpacing => {
                "slot spacing must be finite and greater than zero on both axes"
            }
            SlotError::NonFinite => "a custom slot offset is not finite",
            SlotError::PartsMismatch => {
                "the slot offsets and slot states differ in length: store one state per offset"
            }
            SlotError::TooManyAgents => {
                "more agents than slots: pass at most as many agents as slots, or add slots"
            }
        })
    }
}

impl std::error::Error for SlotError {}

/// The slot offsets of `layout` for `count` slots (ignored for [`Layout::Custom`]), `spacing` being
/// `[between files, between ranks]`.
pub fn slot_offsets(
    layout: &Layout,
    spacing: [f32; 2],
    count: usize,
) -> Result<Vec<[f32; 2]>, SlotError> {
    geometry(layout, spacing, count).map(|g| g.offsets)
}

/// Offsets plus the per-slot rank and "behind" slot the gap cascade walks.
pub(crate) struct Geometry {
    pub offsets: Vec<[f32; 2]>,
    pub rank: Vec<u32>,
    pub behind: Vec<Option<u32>>,
}

pub(crate) fn validate(layout: &Layout, spacing: [f32; 2], count: usize) -> Result<(), SlotError> {
    if !spacing.iter().all(|s| s.is_finite() && *s > 0.0) {
        return Err(SlotError::BadSpacing);
    }
    match layout {
        Layout::Block { files: 0 } => Err(SlotError::ZeroFiles),
        Layout::Block { .. } | Layout::Wedge => match count {
            0 => Err(SlotError::NoSlots),
            n if n > MAX_SLOTS => Err(SlotError::TooManySlots),
            _ => Ok(()),
        },
        Layout::Custom(list) => {
            if list.is_empty() {
                Err(SlotError::NoSlots)
            } else if list.iter().flatten().any(|v| !v.is_finite()) {
                Err(SlotError::NonFinite)
            } else if list.len() > MAX_SLOTS {
                Err(SlotError::TooManySlots)
            } else {
                Ok(())
            }
        }
    }
}

pub(crate) fn geometry(
    layout: &Layout,
    spacing: [f32; 2],
    count: usize,
) -> Result<Geometry, SlotError> {
    validate(layout, spacing, count)?;
    let (offsets, rank) = match layout {
        Layout::Custom(list) => (list.clone(), (0..list.len() as u32).collect()),
        Layout::Block { files } => {
            let files = *files as usize;
            ranked(count, spacing, |i| {
                let r = i / files;
                (r, i - r * files, files.min(count - r * files))
            })
        }
        Layout::Wedge => ranked(count, spacing, |i| {
            let r = wedge_rank(i);
            (r, i - r * r, (2 * r + 1).min(count - r * r))
        }),
    };
    let behind = behind_of(layout, &offsets, &rank);
    Ok(Geometry {
        offsets,
        rank,
        behind,
    })
}

/// Each slot's "behind" slot: the next list entry for a custom layout, else [`behind_by_rank`].
pub(crate) fn behind_of(layout: &Layout, offsets: &[[f32; 2]], rank: &[u32]) -> Vec<Option<u32>> {
    match layout {
        Layout::Custom(_) => (1..=offsets.len() as u32)
            .map(|i| (i < offsets.len() as u32).then_some(i))
            .collect(),
        _ => behind_by_rank(offsets, rank),
    }
}

/// Offsets and ranks from `place(i) -> (rank, file, rank width)`.
fn ranked(
    count: usize,
    spacing: [f32; 2],
    place: impl Fn(usize) -> (usize, usize, usize),
) -> (Vec<[f32; 2]>, Vec<u32>) {
    (0..count)
        .map(|i| {
            let (r, f, w) = place(i);
            (rank_point(r, f, w, spacing), r as u32)
        })
        .unzip()
}

/// The offset of file `f` in rank `r` of width `w`, the rank centred on x = 0.
pub(crate) fn rank_point(r: usize, f: usize, w: usize, spacing: [f32; 2]) -> [f32; 2] {
    let x = (f as f32 - (w as f32 - 1.0) / 2.0) * spacing[0];
    [x, 0.0 - r as f32 * spacing[1]]
}

/// The wedge rank of slot `i`: the largest `r` with `r² <= i`.
pub(crate) fn wedge_rank(i: usize) -> usize {
    let mut r = 0;
    while (r + 1) * (r + 1) <= i {
        r += 1;
    }
    r
}

/// For each slot, the slot one rank back with the smallest `|Δx|` (ties to the lower index).
pub(crate) fn behind_by_rank(offsets: &[[f32; 2]], rank: &[u32]) -> Vec<Option<u32>> {
    let mut by_rank: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (j, &r) in rank.iter().enumerate() {
        by_rank.entry(r).or_default().push(j);
    }
    (0..offsets.len())
        .map(|i| {
            let mut best: Option<(u32, f32)> = None;
            let next = rank[i].checked_add(1).and_then(|r| by_rank.get(&r));
            for &j in next.into_iter().flatten() {
                let d = (offsets[j][0] - offsets[i][0]).abs();
                if best.is_none_or(|(_, bd)| d < bd) {
                    best = Some((j as u32, d));
                }
            }
            best.map(|(j, _)| j)
        })
        .collect()
}
