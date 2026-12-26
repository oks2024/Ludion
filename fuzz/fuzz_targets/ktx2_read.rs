#![no_main]
//! Target 13 — `ludion_assets::cooked::{read_ktx2, read_probe_cube}`. Body in
//! `ludion_fuzz::ktx2_read`; property: never panics.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    ludion_fuzz::ktx2_read(data);
});
