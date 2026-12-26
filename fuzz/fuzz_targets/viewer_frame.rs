#![no_main]
//! Target 15 — the viewer's frame decoder (`ludion-window`, QOI and LZ4). Body in
//! `ludion_fuzz::viewer_frame`; property: never panics, and a decoded frame is width x height RGBA8.

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    ludion_fuzz::viewer_frame(data);
});
