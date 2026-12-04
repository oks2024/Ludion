//! The per-formation slot table: who holds which slot, the gaps the game holds open, and how gaps
//! fill and joiners enter.

use crate::assign::{AssignScratch, assign, dist2, quantize};
use crate::layout::{
    Layout, MAX_SLOTS, SlotError, behind_by_rank, behind_of, geometry, rank_point, validate,
};

/// What occupies one slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    /// The member with this id stands here.
    Held(u64),
    /// A member left at tick `opened`; the gap is held until it expires, then fills from behind.
    Gap {
        /// When the gap opened, in the caller's time unit.
        opened: u64,
    },
    /// Nobody, and no gap to fill.
    Vacant,
}

/// The outcome of [`SlotTable::reassign`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Placement {
    /// `(member, slot)` for every placed member, in input order.
    pub assigned: Vec<(u64, u32)>,
    /// Members that found no slot, in input order.
    pub unassigned: Vec<u64>,
}

/// One member stepping from one slot into another during [`SlotTable::fill_step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move {
    /// The member that moved.
    pub member: u64,
    /// The slot it left.
    pub from: u32,
    /// The slot it now holds.
    pub to: u32,
}

/// A formation's slots: offsets in the unit frame, each slot's rank and "behind" slot, and its state.
#[derive(Clone, Debug, PartialEq)]
pub struct SlotTable {
    layout: Layout,
    spacing: [f32; 2],
    offsets: Vec<[f32; 2]>,
    rank: Vec<u32>,
    behind: Vec<Option<u32>>,
    states: Vec<SlotState>,
}

fn expired(opened: u64, now: u64, hold: u64, paused: bool) -> bool {
    !paused && now >= opened.saturating_add(hold)
}

impl SlotTable {
    /// A table of `count` slots (the list length for [`Layout::Custom`]), every slot [`SlotState::Vacant`].
    pub fn build(layout: &Layout, spacing: [f32; 2], count: usize) -> Result<SlotTable, SlotError> {
        let g = geometry(layout, spacing, count)?;
        Ok(SlotTable {
            layout: layout.clone(),
            spacing,
            states: vec![SlotState::Vacant; g.offsets.len()],
            offsets: g.offsets,
            rank: g.rank,
            behind: g.behind,
        })
    }

    /// Rebuilds a table from its stored parts: the layout and spacing it was built with, and each
    /// slot's offset and state as [`offsets`](Self::offsets) and [`states`](Self::states) gave them.
    /// Ranks and behind slots are re-derived: a custom slot's rank is its index; a block or wedge slot's
    /// is `round(−z / spacing[1])`, where every built or appended slot sits.
    pub fn from_parts(
        layout: &Layout,
        spacing: [f32; 2],
        offsets: Vec<[f32; 2]>,
        states: Vec<SlotState>,
    ) -> Result<SlotTable, SlotError> {
        if offsets.len() != states.len() {
            return Err(SlotError::PartsMismatch);
        }
        if !spacing.iter().all(|s| s.is_finite() && *s > 0.0) {
            return Err(SlotError::BadSpacing);
        }
        if matches!(layout, Layout::Block { files: 0 }) {
            return Err(SlotError::ZeroFiles);
        }
        if offsets.len() > MAX_SLOTS {
            return Err(SlotError::TooManySlots);
        }
        if offsets.iter().flatten().any(|v| !v.is_finite()) {
            return Err(SlotError::NonFinite);
        }
        let rank: Vec<u32> = match layout {
            Layout::Custom(_) => (0..offsets.len() as u32).collect(),
            _ => offsets
                .iter()
                .map(|o| (-o[1] / spacing[1]).round().max(0.0) as u32)
                .collect(),
        };
        let behind = behind_of(layout, &offsets, &rank);
        Ok(SlotTable {
            layout: layout.clone(),
            spacing,
            offsets,
            rank,
            behind,
            states,
        })
    }

    /// Rebuilds the slots for `layout` and solves who stands where. `members` are `(id, position)` in
    /// ascending id; `phantoms` are `(opened, position)` for each held gap, which win slots like
    /// members and become gaps again with their opening tick kept, so no solve erases a held gap.
    ///
    /// Block and wedge get one slot per member and phantom, up to [`MAX_SLOTS`]; a custom layout keeps
    /// its list length, phantoms placed first. Members left over come back `unassigned`. Block or
    /// wedge with no members and no phantoms leaves an empty table. On error the table is unchanged.
    pub fn reassign(
        &mut self,
        layout: &Layout,
        spacing: [f32; 2],
        members: &[(u64, [f32; 2])],
        phantoms: &[(u64, [f32; 2])],
        scratch: &mut AssignScratch,
    ) -> Result<Placement, SlotError> {
        let slots = match layout {
            Layout::Custom(list) => list.len(),
            _ => (members.len() + phantoms.len()).min(MAX_SLOTS),
        };
        if slots == 0 && !matches!(layout, Layout::Custom(_)) {
            validate(layout, spacing, 1)?;
            *self = SlotTable {
                layout: layout.clone(),
                spacing,
                offsets: Vec::new(),
                rank: Vec::new(),
                behind: Vec::new(),
                states: Vec::new(),
            };
            return Ok(Placement::default());
        }
        validate(layout, spacing, slots)?;
        let phantoms = &phantoms[..phantoms.len().min(slots)];
        let placed = members.len().min(slots - phantoms.len());
        let g = geometry(layout, spacing, slots)?;

        let agents: Vec<[f32; 2]> = members[..placed]
            .iter()
            .chain(phantoms)
            .map(|&(_, p)| p)
            .collect();
        let won = assign(&g.offsets, &agents, scratch)?;

        let mut states = vec![SlotState::Vacant; g.offsets.len()];
        let mut placement = Placement::default();
        for (&(id, _), &slot) in members[..placed].iter().zip(&won) {
            states[slot as usize] = SlotState::Held(id);
            placement.assigned.push((id, slot));
        }
        for (&(opened, _), &slot) in phantoms.iter().zip(&won[placed..]) {
            states[slot as usize] = SlotState::Gap { opened };
        }
        placement.unassigned = members[placed..].iter().map(|&(id, _)| id).collect();

        *self = SlotTable {
            layout: layout.clone(),
            spacing,
            offsets: g.offsets,
            rank: g.rank,
            behind: g.behind,
            states,
        };
        Ok(placement)
    }

    /// Opens a gap where `member` stood, at tick `now`. Returns its slot, `None` if it holds none.
    pub fn remove(&mut self, member: u64, now: u64) -> Option<u32> {
        let slot = self.slot_of(member)?;
        self.states[slot as usize] = SlotState::Gap { opened: now };
        Some(slot)
    }

    /// One step of the gap cascade, run once per tick. Each gap expired at the start of the call
    /// (ascending slot) pulls in the first member down its behind-chain, leaving an already-expired
    /// gap there, so a hole moves back one rank per tick; a gap with another gap behind it waits. A
    /// gap with no one behind it takes the rearmost member of a later rank (nearest in x, then lowest
    /// index), whose slot turns vacant; with no such member the gap itself turns vacant. A slot moved
    /// into or out of is not used again in the same call. Returns the moves in the order made.
    pub fn fill_step(&mut self, now: u64, hold: u64, paused: bool) -> Vec<Move> {
        let mut moves = Vec::new();
        if paused {
            return moves;
        }
        let snapshot: Vec<usize> = self
            .states
            .iter()
            .enumerate()
            .filter(|(_, s)| matches!(s, SlotState::Gap { opened } if expired(*opened, now, hold, paused)))
            .map(|(i, _)| i)
            .collect();
        let mut touched = vec![false; self.states.len()];
        for g in snapshot {
            let SlotState::Gap { opened } = self.states[g] else {
                continue;
            };
            if touched[g] {
                continue;
            }
            let mut next = self.behind[g];
            let mut chain_end = true;
            while let Some(s) = next {
                let s = s as usize;
                match self.states[s] {
                    SlotState::Vacant => next = self.behind[s],
                    SlotState::Held(m) => {
                        chain_end = false;
                        if !touched[s] {
                            self.states[g] = SlotState::Held(m);
                            self.states[s] = SlotState::Gap { opened };
                            touched[g] = true;
                            touched[s] = true;
                            moves.push(Move {
                                member: m,
                                from: s as u32,
                                to: g as u32,
                            });
                        }
                        break;
                    }
                    SlotState::Gap { .. } => {
                        chain_end = false;
                        break;
                    }
                }
            }
            if !chain_end {
                continue;
            }
            touched[g] = true;
            match self.rear_donor(g, &touched) {
                Some((d, m)) => {
                    self.states[g] = SlotState::Held(m);
                    self.states[d] = SlotState::Vacant;
                    touched[d] = true;
                    moves.push(Move {
                        member: m,
                        from: d as u32,
                        to: g as u32,
                    });
                }
                None => self.states[g] = SlotState::Vacant,
            }
        }
        moves
    }

    /// The held slot of greatest rank behind `gap`'s rank, ties nearest in x, then lowest index.
    fn rear_donor(&self, gap: usize, touched: &[bool]) -> Option<(usize, u64)> {
        let gx = quantize(self.offsets[gap])[0];
        let mut best: Option<(usize, u64, u32, i64)> = None;
        for (j, state) in self.states.iter().enumerate() {
            let SlotState::Held(m) = *state else { continue };
            if touched[j] || self.rank[j] <= self.rank[gap] {
                continue;
            }
            let dx = (quantize(self.offsets[j])[0] - gx).abs();
            let better = match best {
                None => true,
                Some((_, _, r, bdx)) => self.rank[j] > r || (self.rank[j] == r && dx < bdx),
            };
            if better {
                best = Some((j, m, self.rank[j], dx));
            }
        }
        best.map(|(j, m, _, _)| (j, m))
    }

    /// Places a joining `member` standing at `pos`: the nearest expired gap, else the nearest vacant
    /// slot, else a new slot behind the rear rank (block and wedge only, none of the existing slots
    /// moving). Never takes a held gap. Returns the slot, `None` if there is no room.
    pub fn join(
        &mut self,
        member: u64,
        pos: [f32; 2],
        now: u64,
        hold: u64,
        paused: bool,
    ) -> Option<u32> {
        let at = quantize(pos);
        let nearest = |want: &dyn Fn(SlotState) -> bool| {
            let mut best: Option<(usize, i64)> = None;
            for (i, &s) in self.states.iter().enumerate() {
                if !want(s) {
                    continue;
                }
                let d = dist2(quantize(self.offsets[i]), at);
                if best.is_none_or(|(_, bd)| d < bd) {
                    best = Some((i, d));
                }
            }
            best.map(|(i, _)| i)
        };
        let slot = nearest(
            &|s| matches!(s, SlotState::Gap { opened } if expired(opened, now, hold, paused)),
        )
        .or_else(|| nearest(&|s| s == SlotState::Vacant))
        .or_else(|| self.append())?;
        self.states[slot] = SlotState::Held(member);
        Some(slot as u32)
    }

    /// Appends one vacant slot without moving any other: a rear rank short of its full width grows
    /// outward by one spacing on its emptier side (right on a tie); a full rear rank starts the next
    /// rank at file 0 of a full-width row. `None` for custom layouts or at capacity.
    fn append(&mut self) -> Option<usize> {
        let count = self.offsets.len();
        if count >= MAX_SLOTS {
            return None;
        }
        let width = |r: usize| match self.layout {
            Layout::Block { files } => Some(files as usize),
            Layout::Wedge => Some(2 * r + 1),
            Layout::Custom(_) => None,
        };
        let rear = self.rank.last().map_or(0, |&r| r as usize);
        let row: Vec<[f32; 2]> = (0..count)
            .filter(|&i| self.rank[i] as usize == rear)
            .map(|i| self.offsets[i])
            .collect();
        let (point, rank) = if row.is_empty() {
            width(rear)?;
            (rank_point(rear, 0, 1, self.spacing), rear)
        } else if row.len() < width(rear)? {
            let left = row.iter().filter(|p| quantize(**p)[0] < 0).count();
            let right = row.iter().filter(|p| quantize(**p)[0] > 0).count();
            let x = if right <= left {
                row.iter().fold(f32::NEG_INFINITY, |m, p| m.max(p[0])) + self.spacing[0]
            } else {
                row.iter().fold(f32::INFINITY, |m, p| m.min(p[0])) - self.spacing[0]
            };
            ([x, row[0][1]], rear)
        } else {
            let w = width(rear + 1)?;
            (rank_point(rear + 1, 0, w, self.spacing), rear + 1)
        };
        self.offsets.push(point);
        self.rank.push(rank as u32);
        self.states.push(SlotState::Vacant);
        self.behind = behind_by_rank(&self.offsets, &self.rank);
        Some(count)
    }

    /// The layout the table was built for.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The `[between files, between ranks]` spacing the table was built with.
    pub fn spacing(&self) -> [f32; 2] {
        self.spacing
    }

    /// Each slot's offset in the unit frame.
    pub fn offsets(&self) -> &[[f32; 2]] {
        &self.offsets
    }

    /// Each slot's state.
    pub fn states(&self) -> &[SlotState] {
        &self.states
    }

    /// The slot `member` holds, if any.
    pub fn slot_of(&self, member: u64) -> Option<u32> {
        self.states
            .iter()
            .position(|s| *s == SlotState::Held(member))
            .map(|i| i as u32)
    }

    /// Every open gap as `(slot, opened)`, ascending slot.
    pub fn gaps(&self) -> impl Iterator<Item = (u32, u64)> + '_ {
        self.states
            .iter()
            .enumerate()
            .filter_map(|(i, s)| match *s {
                SlotState::Gap { opened } => Some((i as u32, opened)),
                _ => None,
            })
    }
}
