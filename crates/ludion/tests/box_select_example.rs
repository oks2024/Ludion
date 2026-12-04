//! Behavioral proof for the copyable box selection example (`crates/ludion/examples/box_select.rs`):
//! the backward drag selects the right-hand group, the unit behind the hill is in the drag but
//! dropped by the second pass, and the selection is identical at 1, 2 and 8 threads.
//!
//! The test compiles the example itself, so it proves the code a game copies.

#[path = "../examples/box_select.rs"]
#[allow(dead_code)]
mod example;

use example::{EXPECTED, HIDDEN, run};
use ludion_core::par;

const THREAD_COUNTS: [usize; 3] = [1, 2, 8];

#[test]
fn the_drag_selects_the_group_and_the_hill_hides_one_identically_at_1_2_and_8_threads() {
    let runs: Vec<_> = THREAD_COUNTS
        .iter()
        .map(|&threads| par::with_threads(threads, || run().expect("the example runs")))
        .collect();
    let (in_rect, selected) = &runs[0];
    for (threads, other) in THREAD_COUNTS.iter().zip(&runs).skip(1) {
        assert_eq!(
            other, &runs[0],
            "the selection at {threads} threads differs"
        );
    }

    let mut with_hidden = EXPECTED.to_vec();
    with_hidden.push(HIDDEN);
    assert_eq!(in_rect, &with_hidden, "the units inside the drag");
    assert_eq!(selected, &EXPECTED, "the units after the hill pass");
    assert!(!selected.contains(&HIDDEN));
}
