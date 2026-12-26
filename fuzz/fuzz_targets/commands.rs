#![no_main]
//! Target 16 — `Engine::execute` on decoded `Command`s. Body in
//! `ludion_fuzz::commands`; property: never panics, and writes no file.

use libfuzzer_sys::fuzz_target;

fuzz_target!(
    // Mutated commands never open a GPU device.
    // SAFETY: libFuzzer calls this before the first input, on the thread that runs them.
    init: unsafe { std::env::set_var("LUDION_FORBID_GPU", "1") },
    |data: &[u8]| {
        ludion_fuzz::commands(data);
    }
);
