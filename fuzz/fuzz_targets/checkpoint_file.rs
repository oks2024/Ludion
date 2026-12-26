#![no_main]
//! Target 18 — a damaged checkpoint file is booted on, loaded or written over.
//! Body in `ludion_fuzz::checkpoint_file`; property: never panics, and a file that did not load is not lost.

use libfuzzer_sys::fuzz_target;

fuzz_target!(
    // The engines of this target never open a GPU device.
    // SAFETY: libFuzzer calls this before the first input, on the thread that runs them.
    init: unsafe { std::env::set_var("LUDION_FORBID_GPU", "1") },
    |data: &[u8]| {
        ludion_fuzz::checkpoint_file(data);
    }
);
