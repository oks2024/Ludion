#![no_main]
//! Target 14 — `ludion_assets::cube::parse_cube`. Body in
//! `ludion_fuzz::cube_lut`; property: never panics, and a table it takes is complete.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    ludion_fuzz::cube_lut(data);
});
