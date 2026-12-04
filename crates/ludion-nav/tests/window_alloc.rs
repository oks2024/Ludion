//! A warm `find_path_window` allocates nothing. A separate test binary so the counting global allocator
//! stays local to it.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::*;
use ludion_nav::{
    CellRect, Clearance, FloorSample, NavGrid, PathOptions, PathStatus, WindowQuery, WindowScratch,
    find_path_window,
};

struct Counting;

static ALLOCS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    // Only the test's own thread counts: the harness's other threads allocate on their own schedule.
    static COUNTING: Cell<bool> = const { Cell::new(false) };
}

fn count() {
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
    }
}

// SAFETY: forwards every call to `System` unchanged; it only counts.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn a_warm_window_search_does_not_allocate() {
    // Pillars every 8 cells, so the route bends and the deficit term is charged.
    let src = FnSource(|i, j, out: &mut Vec<FloorSample>| {
        if !(i % 8 == 4 && j % 8 == 4) {
            out.push(flat(0.0));
        }
    });
    let grid = NavGrid::build(params(64, 64), &src);
    let clearance = Clearance::compute(&grid, 8);
    let whole = WindowQuery {
        rect: CellRect::whole(&grid),
        clearance: Some(&clearance),
        clearance_need: 2.0,
        deficit_cost: 4.0,
        opts: PathOptions::default(),
    };
    let small = WindowQuery {
        rect: CellRect {
            min: [0, 0],
            max: [31, 31],
        },
        ..whole
    };
    let (a, b) = (
        grid.node_at(at(1, 1, 0.0)).unwrap(),
        grid.node_at(at(62, 61, 0.0)).unwrap(),
    );
    let c = grid.node_at(at(30, 29, 0.0)).unwrap();
    let mut scratch = WindowScratch::default();
    for _ in 0..2 {
        assert_eq!(
            find_path_window(&grid, a, b, &whole, &mut scratch).status,
            PathStatus::Complete
        );
    }

    ALLOCS.store(0, Ordering::Relaxed);
    COUNTING.with(|c| c.set(true));
    let long = find_path_window(&grid, a, b, &whole, &mut scratch);
    let short = find_path_window(&grid, a, c, &small, &mut scratch);
    COUNTING.with(|c| c.set(false));
    assert_eq!(ALLOCS.load(Ordering::Relaxed), 0);
    assert_eq!(
        (long.status, short.status),
        (PathStatus::Complete, PathStatus::Complete)
    );
}
