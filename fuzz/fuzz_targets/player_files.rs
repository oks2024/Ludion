#![no_main]
//! Target 19 — a damaged profile, settings or key bindings file is loaded, changed and saved.
//! Body in `ludion_fuzz::player_files`; property: never panics, and a file that did not load is not lost.

use libfuzzer_sys::fuzz_target;

fuzz_target!(
    // The engines of this target never open a GPU device.
    // SAFETY: libFuzzer calls this before the first input, on the thread that runs them.
    init: unsafe { std::env::set_var("LUDION_FORBID_GPU", "1") },
    |data: &[u8]| {
        ludion_fuzz::player_files(data);
    }
);
