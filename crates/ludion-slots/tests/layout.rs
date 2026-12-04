//! Layout offsets, the behind relation (observed through the gap cascade) and validation.

use ludion_slots::{AssignScratch, Layout, MAX_SLOTS, Move, SlotError, SlotTable, slot_offsets};

#[test]
fn block_ranks_with_a_centred_partial_rear() {
    let got = slot_offsets(&Layout::Block { files: 3 }, [1.0, 2.0], 7).unwrap();
    let want = [
        [-1.0, 0.0],
        [0.0, 0.0],
        [1.0, 0.0],
        [-1.0, -2.0],
        [0.0, -2.0],
        [1.0, -2.0],
        [0.0, -4.0],
    ];
    assert_eq!(got, want);
}

#[test]
fn wedge_grows_two_per_rank_with_a_centred_partial_rear() {
    let got = slot_offsets(&Layout::Wedge, [1.5, 1.0], 7).unwrap();
    let want = [
        [0.0, 0.0],
        [-1.5, -1.0],
        [0.0, -1.0],
        [1.5, -1.0],
        [-1.5, -2.0],
        [0.0, -2.0],
        [1.5, -2.0],
    ];
    assert_eq!(got, want);
}

#[test]
fn custom_passes_through_and_ignores_count() {
    let list = vec![[0.0, 0.0], [2.0, -1.0], [-3.5, 4.25]];
    let got = slot_offsets(&Layout::Custom(list.clone()), [1.0, 1.0], 99).unwrap();
    assert_eq!(got, list);
}

/// Fills every slot with member `slot + 1`, opens a gap at `gap`, and returns who stepped in.
fn steps_into(layout: Layout, count: usize, gap: u32) -> Option<Move> {
    let mut table = SlotTable::build(&layout, [1.0, 1.0], count).unwrap();
    let members: Vec<(u64, [f32; 2])> = (1..).zip(table.offsets().to_vec()).collect();
    let placement = table
        .reassign(
            &layout,
            [1.0, 1.0],
            &members,
            &[],
            &mut AssignScratch::default(),
        )
        .unwrap();
    for (id, slot) in placement.assigned {
        assert_eq!(u64::from(slot) + 1, id, "members start on their own slot");
    }
    table.remove(u64::from(gap) + 1, 0);
    let moves = table.fill_step(0, 0, false);
    assert!(moves.len() <= 1);
    moves.first().copied()
}

fn from(layout: Layout, count: usize, gap: u32) -> Option<u32> {
    steps_into(layout, count, gap).map(|m| m.from)
}

#[test]
fn block_behind_is_the_nearest_x_one_rank_back() {
    let block = || Layout::Block { files: 3 };
    assert_eq!(from(block(), 7, 0), Some(3));
    assert_eq!(from(block(), 7, 2), Some(5));
    // The partial rear rank's only slot sits behind all three.
    assert_eq!(from(block(), 7, 3), Some(6));
    assert_eq!(from(block(), 7, 5), Some(6));
    // Rear rank: nobody behind and no later rank, so the gap drops.
    assert_eq!(from(block(), 7, 6), None);
    // Ranks of 3 then 2 at x = ±0.5: the centre file ties and takes the lower index.
    assert_eq!(from(block(), 5, 1), Some(3));
}

#[test]
fn wedge_behind_is_the_nearest_x_one_rank_back() {
    assert_eq!(from(Layout::Wedge, 9, 0), Some(2));
    assert_eq!(from(Layout::Wedge, 9, 1), Some(5));
    assert_eq!(from(Layout::Wedge, 9, 3), Some(7));
    // A partial rear rank of 2 at x = ±0.5: the centre slot ties and takes the lower index.
    assert_eq!(from(Layout::Wedge, 6, 2), Some(4));
}

#[test]
fn each_error() {
    let block = Layout::Block { files: 2 };
    assert_eq!(
        slot_offsets(&block, [0.0, 1.0], 4),
        Err(SlotError::BadSpacing)
    );
    assert_eq!(
        slot_offsets(&block, [1.0, -1.0], 4),
        Err(SlotError::BadSpacing)
    );
    assert_eq!(
        slot_offsets(&block, [f32::NAN, 1.0], 4),
        Err(SlotError::BadSpacing)
    );
    assert_eq!(
        slot_offsets(&block, [1.0, f32::INFINITY], 4),
        Err(SlotError::BadSpacing)
    );
    assert_eq!(
        slot_offsets(&Layout::Block { files: 0 }, [1.0, 1.0], 4),
        Err(SlotError::ZeroFiles)
    );
    assert_eq!(slot_offsets(&block, [1.0, 1.0], 0), Err(SlotError::NoSlots));
    assert_eq!(
        slot_offsets(&Layout::Wedge, [1.0, 1.0], 0),
        Err(SlotError::NoSlots)
    );
    assert_eq!(
        slot_offsets(&Layout::Custom(vec![]), [1.0, 1.0], 4),
        Err(SlotError::NoSlots)
    );
    assert_eq!(
        slot_offsets(&Layout::Custom(vec![[0.0, f32::NAN]]), [1.0, 1.0], 1),
        Err(SlotError::NonFinite)
    );
    assert_eq!(
        slot_offsets(&block, [1.0, 1.0], MAX_SLOTS + 1),
        Err(SlotError::TooManySlots)
    );
    assert_eq!(
        slot_offsets(
            &Layout::Custom(vec![[0.0, 0.0]; MAX_SLOTS + 1]),
            [1.0, 1.0],
            1
        ),
        Err(SlotError::TooManySlots)
    );
    assert!(slot_offsets(&block, [1.0, 1.0], MAX_SLOTS).is_ok());
    assert!(!SlotError::BadSpacing.to_string().is_empty());
}
