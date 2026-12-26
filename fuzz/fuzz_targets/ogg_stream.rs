#![no_main]
//! Target 12 — the music reader (`ludion-audio`'s Ogg Vorbis stream). Body in
//! `ludion_fuzz::ogg_stream`; property: never panics on a damaged file, checksums repaired.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    ludion_fuzz::ogg_stream(data);
});
