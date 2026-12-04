//! The slot table: gaps, the fill cascade, phantoms across a reassignment, joiners and capacity.

use ludion_slots::{
    AssignScratch, Layout, MAX_SLOTS, Move, Placement, SlotError, SlotState, SlotTable,
};

const SPACING: [f32; 2] = [1.0, 1.0];

/// A table of `count` slots with member `slot + 1` standing on each.
fn full(layout: &Layout, count: usize) -> SlotTable {
    let mut table = SlotTable::build(layout, SPACING, count).unwrap();
    let members: Vec<(u64, [f32; 2])> = (1..).zip(table.offsets().to_vec()).collect();
    let placement = table
        .reassign(
            layout,
            SPACING,
            &members,
            &[],
            &mut AssignScratch::default(),
        )
        .unwrap();
    assert!(placement.unassigned.is_empty());
    for (id, slot) in placement.assigned {
        assert_eq!(u64::from(slot) + 1, id);
    }
    table
}

fn held(table: &SlotTable) -> Vec<u64> {
    let mut ids: Vec<u64> = table
        .states()
        .iter()
        .filter_map(|s| match *s {
            SlotState::Held(m) => Some(m),
            _ => None,
        })
        .collect();
    ids.sort_unstable();
    ids
}

#[test]
fn build_is_all_vacant() {
    let table = SlotTable::build(&Layout::Wedge, SPACING, 5).unwrap();
    assert_eq!(table.states(), [SlotState::Vacant; 5]);
    assert_eq!(table.gaps().count(), 0);
    assert_eq!(table.slot_of(1), None);
}

#[test]
fn gaps_hold_then_fill_and_never_lose_a_member() {
    let block = Layout::Block { files: 10 };
    let mut table = full(&block, 100);
    let removed: Vec<u64> = (0..20).map(|k| k * 5 + 1).collect();
    for &id in &removed {
        assert!(table.remove(id, 7).is_some());
    }
    assert_eq!(table.remove(1, 8), None, "already gone");
    assert_eq!(table.gaps().count(), 20);
    assert!(table.gaps().all(|(_, opened)| opened == 7));

    assert!(
        table.fill_step(9, 3, false).is_empty(),
        "hold not yet expired"
    );
    assert!(
        table.fill_step(1000, 3, true).is_empty(),
        "paused holds every gap"
    );
    assert_eq!(table.gaps().count(), 20);

    let survivors: Vec<u64> = (1..=100).filter(|id| !removed.contains(id)).collect();
    for now in 10..40 {
        for mv in table.fill_step(now, 3, false) {
            assert_eq!(table.slot_of(mv.member), Some(mv.to));
        }
        assert_eq!(
            held(&table),
            survivors,
            "tick {now}: each member in exactly one slot"
        );
    }
    assert_eq!(
        table.gaps().count(),
        0,
        "every hole reached the rear and dropped"
    );
}

#[test]
fn a_front_hole_walks_to_the_rear_then_drops() {
    let block = Layout::Block { files: 10 };
    let mut table = full(&block, 100);
    table.remove(1, 0);
    for call in 1..=9u32 {
        let moves = table.fill_step(2 + u64::from(call), 3, false);
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].to, (call - 1) * 10);
        assert_eq!(moves[0].from, call * 10);
        assert_eq!(
            table.gaps().collect::<Vec<_>>(),
            vec![(call * 10, 0)],
            "the hole keeps its tick"
        );
    }
    assert!(table.fill_step(12, 3, false).is_empty());
    assert_eq!(table.states()[90], SlotState::Vacant);
    assert_eq!(table.gaps().count(), 0);
}

#[test]
fn a_hole_waits_behind_another_gap() {
    let block = Layout::Block { files: 1 };
    let mut table = full(&block, 3);
    table.remove(1, 0);
    table.remove(2, 5);
    assert!(
        table.fill_step(3, 3, false).is_empty(),
        "the gap behind is still held"
    );
    let moves = table.fill_step(8, 3, false);
    // Slot 0 still waits on slot 1 this tick (snapshot order), slot 1 pulls member 3 in.
    assert_eq!(moves.len(), 1);
    assert_eq!((moves[0].member, moves[0].from, moves[0].to), (3, 2, 1));
}

#[test]
fn phantoms_survive_a_narrower_reassignment() {
    let mut table = full(&Layout::Block { files: 10 }, 100);
    for k in 0..20u64 {
        table.remove(k * 5 + 1, 100 + k);
    }
    let offsets = table.offsets().to_vec();
    let mut before: Vec<u64> = table.gaps().map(|(_, opened)| opened).collect();
    let phantoms: Vec<(u64, [f32; 2])> = table
        .gaps()
        .map(|(slot, opened)| (opened, offsets[slot as usize]))
        .collect();
    let members: Vec<(u64, [f32; 2])> = table
        .states()
        .iter()
        .zip(&offsets)
        .filter_map(|(s, &p)| match *s {
            SlotState::Held(m) => Some((m, p)),
            _ => None,
        })
        .collect::<Vec<_>>();
    let narrow = Layout::Block { files: 5 };
    let placement = table
        .reassign(
            &narrow,
            SPACING,
            &members,
            &phantoms,
            &mut AssignScratch::default(),
        )
        .unwrap();
    assert_eq!(placement.assigned.len(), 80);
    assert_eq!(table.states().len(), 100);
    let mut after: Vec<u64> = table.gaps().map(|(_, opened)| opened).collect();
    before.sort_unstable();
    after.sort_unstable();
    assert_eq!(after, before);
    for (id, slot) in placement.assigned {
        assert_eq!(table.slot_of(id), Some(slot));
    }
}

#[test]
fn a_failed_reassignment_leaves_the_table_alone() {
    let mut table = full(&Layout::Wedge, 4);
    let before = table.clone();
    let err = table.reassign(
        &Layout::Block { files: 0 },
        SPACING,
        &[(1, [0.0, 0.0])],
        &[],
        &mut AssignScratch::default(),
    );
    assert!(err.is_err());
    assert_eq!(table, before);
}

#[test]
fn joiners_skip_held_gaps_then_take_expired_then_vacant_then_append() {
    let block = Layout::Block { files: 3 };
    let mut table = full(&block, 6);
    table.remove(1, 0);

    // The gap at slot 0 is held until tick 10: the joiner appends behind the rear instead.
    assert_eq!(table.join(50, [-1.0, 0.0], 1, 10, false), Some(6));
    assert_eq!(table.offsets()[6], [-1.0, -2.0]);
    // Paused, the gap stays held.
    assert_eq!(table.join(51, [-1.0, 0.0], 99, 10, true), Some(7));
    assert_eq!(table.offsets()[7], [0.0, -2.0]);

    // Expired: the next joiner takes it.
    assert_eq!(table.join(52, [5.0, 5.0], 10, 10, false), Some(0));

    // A rear gap with nobody behind drops to vacant; the next joiner takes it before appending.
    table.remove(51, 20);
    assert!(table.fill_step(30, 10, false).is_empty());
    assert_eq!(table.states()[7], SlotState::Vacant);
    assert_eq!(table.join(53, [9.0, 9.0], 30, 10, false), Some(7));
    assert_eq!(table.join(54, [9.0, 9.0], 30, 10, false), Some(8));
    assert_eq!(table.offsets()[8], [1.0, -2.0]);
    assert_eq!(table.join(55, [9.0, 9.0], 30, 10, false), Some(9));
    assert_eq!(
        table.offsets()[9],
        [-1.0, -3.0],
        "a full rear rank starts the next one"
    );
}

/// Appends `joins` slots and checks each stays at least `0.99 · spacing` from every slot in its rank.
fn append_spread(layout: Layout, count: usize, joins: u64) -> Vec<[f32; 2]> {
    let mut table = full(&layout, count);
    let mut added = Vec::new();
    for id in 0..joins {
        let slot = table.join(1000 + id, [0.0, 0.0], 0, 0, false).unwrap() as usize;
        assert_eq!(slot, count + id as usize, "a full table appends");
        let p = table.offsets()[slot];
        for (i, q) in table.offsets().iter().enumerate() {
            if i != slot && q[1] == p[1] {
                assert!(
                    (q[0] - p[0]).abs() >= 0.99 * SPACING[0],
                    "slot {slot} {p:?} crowds slot {i} {q:?}"
                );
            }
        }
        added.push(p);
    }
    added
}

#[test]
fn appended_slots_keep_their_spacing_in_a_centred_rank() {
    // Block of 3, 7 slots: the lone rear slot is centred at x = 0; the rank grows right, then left.
    let block = || Layout::Block { files: 3 };
    assert_eq!(
        append_spread(block(), 7, 3),
        [[1.0, -2.0], [-1.0, -2.0], [-1.0, -3.0]]
    );
    // 8 slots: a rear rank at x = ±0.5 grows to 1.5, then the next rank starts at file 0.
    assert_eq!(append_spread(block(), 8, 2), [[1.5, -2.0], [-1.0, -3.0]]);
    // Wedge of 2: slot 1 is centred at x = 0 in a rank of three.
    assert_eq!(
        append_spread(Layout::Wedge, 2, 3),
        [[1.0, -1.0], [-1.0, -1.0], [-2.0, -2.0]]
    );
}

#[test]
fn wedge_appends_the_next_rank() {
    let mut table = full(&Layout::Wedge, 4);
    assert_eq!(table.join(9, [0.0, 0.0], 0, 0, false), Some(4));
    assert_eq!(table.offsets()[4], [-2.0, -2.0]);
    // The new rear slot is now behind slot 1, so a gap there fills from it.
    table.remove(2, 0);
    let moves = table.fill_step(0, 0, false);
    assert_eq!((moves[0].member, moves[0].from, moves[0].to), (9, 4, 1));
}

#[test]
fn custom_and_full_tables_refuse_joiners() {
    let custom = Layout::Custom(vec![[0.0, 0.0], [1.0, 0.0]]);
    let mut table = full(&custom, 0);
    assert_eq!(table.join(9, [0.0, 0.0], 0, 0, false), None);

    let mut table = full(&Layout::Block { files: 16 }, MAX_SLOTS);
    assert_eq!(table.join(999, [0.0, 0.0], 0, 0, false), None);
}

#[test]
fn members_past_capacity_are_unassigned() {
    let block = Layout::Block { files: 16 };
    let mut table = SlotTable::build(&block, SPACING, 1).unwrap();
    let members: Vec<(u64, [f32; 2])> = (0..300u64).map(|id| (id, [0.0, -(id as f32)])).collect();
    let phantoms = [(4, [0.0, 0.0]), (6, [1.0, 0.0])];
    let placement = table
        .reassign(
            &block,
            SPACING,
            &members,
            &phantoms,
            &mut AssignScratch::default(),
        )
        .unwrap();
    assert_eq!(table.states().len(), MAX_SLOTS);
    assert_eq!(placement.assigned.len(), MAX_SLOTS - 2);
    assert_eq!(placement.unassigned, (254..300).collect::<Vec<_>>());
    assert_eq!(table.gaps().count(), 2);

    // A custom list too short for everyone places the held gaps first.
    let custom = Layout::Custom(vec![[0.0, 0.0], [1.0, 0.0]]);
    let placement = table
        .reassign(
            &custom,
            SPACING,
            &members[..3],
            &phantoms[..1],
            &mut AssignScratch::default(),
        )
        .unwrap();
    assert_eq!(placement.assigned.len(), 1);
    assert_eq!(placement.unassigned, vec![1, 2]);
    assert_eq!(table.gaps().collect::<Vec<_>>().len(), 1);
}

/// Rebuilds `table` from its parts; the copy must equal it and behave identically from here on.
fn assert_round_trips(table: &SlotTable) {
    let mut copy = SlotTable::from_parts(
        table.layout(),
        table.spacing(),
        table.offsets().to_vec(),
        table.states().to_vec(),
    )
    .unwrap();
    assert_eq!(&copy, table);
    let mut original = table.clone();
    for now in [40, 41, 42, 60] {
        assert_eq!(
            copy.fill_step(now, 5, false),
            original.fill_step(now, 5, false)
        );
        assert_eq!(
            copy.join(900 + now, [0.0, -1.0], now, 5, false),
            original.join(900 + now, [0.0, -1.0], now, 5, false)
        );
        assert_eq!(copy, original);
    }
}

#[test]
fn from_parts_round_trips_after_remove_join_and_append() {
    for layout in [
        Layout::Block { files: 3 },
        Layout::Wedge,
        Layout::Custom((0..6).map(|i| [i as f32, -(i as f32)]).collect()),
    ] {
        let mut table = full(&layout, 6);
        table.remove(2, 30);
        table.remove(5, 35);
        table.join(50, [9.0, -9.0], 31, 0, false);
        table.join(51, [9.0, -9.0], 31, 100, false);
        assert_round_trips(&table);
    }
}

#[test]
fn from_parts_refuses_mismatched_lengths() {
    assert_eq!(
        SlotTable::from_parts(
            &Layout::Wedge,
            SPACING,
            vec![[0.0, 0.0]; 2],
            vec![SlotState::Vacant]
        ),
        Err(SlotError::PartsMismatch)
    );
    assert_eq!(
        SlotTable::from_parts(&Layout::Wedge, [0.0, 1.0], vec![], vec![]),
        Err(SlotError::BadSpacing)
    );
}

#[test]
fn an_empty_reassignment_clears_block_and_wedge() {
    for layout in [Layout::Block { files: 3 }, Layout::Wedge] {
        let mut table = full(&layout, 6);
        let placement = table
            .reassign(&layout, SPACING, &[], &[], &mut AssignScratch::default())
            .unwrap();
        assert_eq!(placement, Placement::default());
        assert!(table.states().is_empty() && table.offsets().is_empty());
        assert_eq!(table.join(7, [3.0, 3.0], 0, 0, false), Some(0));
        assert_eq!(table.offsets()[0], [0.0, 0.0]);
    }
    let custom = Layout::Custom(vec![[0.0, 0.0], [1.0, 0.0]]);
    let mut table = full(&custom, 0);
    table
        .reassign(&custom, SPACING, &[], &[], &mut AssignScratch::default())
        .unwrap();
    assert_eq!(table.states(), [SlotState::Vacant; 2]);
}

#[test]
fn a_gap_with_no_one_behind_takes_a_rear_donor_or_turns_vacant() {
    // Block of 3, 9 slots: ranks [0 1 2] [3 4 5] [6 7 8] at x = -1, 0, 1.
    let block = Layout::Block { files: 3 };
    let mut table = full(&block, 9);
    // A rear gap has no later rank to draw on: it turns vacant.
    table.remove(7, 0);
    assert!(table.fill_step(0, 0, false).is_empty());
    assert_eq!(table.states()[6], SlotState::Vacant);
    // Slot 3's file ends at the vacant slot 6: the nearest-x rearmost member (slot 7) steps in.
    table.remove(4, 1);
    let moves = table.fill_step(1, 0, false);
    assert_eq!(
        moves,
        vec![Move {
            member: 8,
            from: 7,
            to: 3
        }]
    );
    assert_eq!(table.states()[7], SlotState::Vacant);

    // A tie in x goes to the lower index: slot 4 (x = 0) with slots 6 (x = -1) and 8 (x = 1) held.
    let mut table = full(&block, 9);
    table.remove(8, 0);
    table.fill_step(0, 0, false);
    table.remove(5, 1);
    assert_eq!(
        table.fill_step(1, 0, false),
        vec![Move {
            member: 7,
            from: 6,
            to: 4
        }]
    );
}
