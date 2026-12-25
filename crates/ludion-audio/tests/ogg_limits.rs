//! A damaged Ogg Vorbis file is an `L5003`, never a request for gigabytes.
//!
//! This binary's allocator refuses any single request above [`LIMIT`], and any request that would
//! take the live total above [`TOTAL`], so a decoder that trusts a length in a header aborts the test
//! process instead of taking the machine's memory. It is its
//! own test binary so the abort stays here.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use lewton::inside_ogg::OggStreamReader;
use lewton::samples::InterleavedSamples;
use ludion_audio::check_message;
use ludion_core::audio::AudioMessage;

// The sink's own reader, compiled here too: playing needs a device, and these reads must run under
// this binary's allocator.
#[path = "../src/ogg_guard.rs"]
mod ogg_guard;
#[allow(
    dead_code,
    reason = "this binary calls only some of what the sink does"
)]
#[path = "../src/ogg_stream.rs"]
mod ogg_stream;

use ogg_stream::VorbisStream;

fn next<T: std::io::Read + std::io::Seek>(
    reader: &mut VorbisStream<T>,
) -> Option<InterleavedSamples<f32>> {
    let Ok(packet) = reader.next_packet() else {
        panic!("a sound stream decodes");
    };
    packet
}

const LIMIT: usize = 64 * 1024 * 1024;
const TOTAL: usize = 256 * 1024 * 1024;

thread_local! {
    /// The largest request of this thread, so that tests running side by side do not see each
    /// other's; a test reads its file on its own thread.
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

fn largest_request() -> usize {
    LARGEST.get()
}
static LIVE: AtomicUsize = AtomicUsize::new(0);

struct Capped;

impl Capped {
    /// Counts a request for `size` bytes, `grown` of them new, or refuses it.
    fn admit(size: usize, grown: usize) -> bool {
        let _ = LARGEST.try_with(|largest| largest.set(largest.get().max(size)));
        if size <= LIMIT {
            if LIVE.fetch_add(grown, Ordering::SeqCst) + grown <= TOTAL {
                return true;
            }
            LIVE.fetch_sub(grown, Ordering::SeqCst);
        }
        // Formatted on the stack and written past the test harness's capture: nothing here may
        // allocate.
        let mut line = [0u8; 128];
        let mut rest = &mut line[..];
        let live = LIVE.load(Ordering::SeqCst);
        let _ = writeln!(rest, "refused {size} bytes with {live} live");
        let used = 128 - rest.len();
        let _ = std::io::stderr().write_all(&line[..used]);
        false
    }
}

// SAFETY: every admitted request goes to `System` unchanged; a refused one returns null, which
// `GlobalAlloc` allows.
unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !Self::admit(layout.size(), layout.size()) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !Self::admit(layout.size(), layout.size()) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if !Self::admit(new_size, new_size.saturating_sub(layout.size())) {
            return std::ptr::null_mut();
        }
        LIVE.fetch_sub(layout.size().saturating_sub(new_size), Ordering::SeqCst);
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Capped = Capped;

#[test]
fn the_allocator_refuses_a_large_request() {
    let mut bytes: Vec<u8> = Vec::new();
    assert!(bytes.try_reserve_exact(LIMIT + 1).is_err());
    assert!(largest_request() > LIMIT);
    assert!(bytes.try_reserve_exact(1024).is_ok());
}

fn tone() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/tone-stereo-44k.ogg");
    std::fs::read(path).unwrap()
}

/// The first `count` packets of a single-stream Ogg file.
fn packets(bytes: &[u8], count: usize) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    let mut packet = Vec::new();
    let mut page = 0;
    while packets.len() < count {
        assert_eq!(&bytes[page..page + 4], b"OggS");
        let segments = usize::from(bytes[page + 26]);
        let mut body = page + 27 + segments;
        for &lace in &bytes[page + 27..page + 27 + segments] {
            packet.extend_from_slice(&bytes[body..body + usize::from(lace)]);
            body += usize::from(lace);
            if lace < 255 {
                packets.push(std::mem::take(&mut packet));
            }
        }
        page = body;
    }
    packets.truncate(count);
    packets
}

fn page_checksum(page: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &byte in page {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            let carry = crc & 0x8000_0000 != 0;
            crc <<= 1;
            if carry {
                crc ^= 0x04c1_1db7;
            }
        }
    }
    crc
}

/// One stream with correct checksums: each packet starts a page and spans as many as it needs.
fn stream(serial: u32, packets: &[Vec<u8>]) -> Vec<u8> {
    let mut pages: Vec<(u8, Vec<u8>, &[u8])> = Vec::new();
    for packet in packets {
        let mut laces = vec![255; packet.len() / 255];
        laces.push((packet.len() % 255) as u8);
        let mut body = packet.as_slice();
        for (index, laces) in laces.chunks(255).enumerate() {
            let length = laces.iter().map(|&n| usize::from(n)).sum();
            let (page, rest) = body.split_at(length);
            body = rest;
            pages.push((u8::from(index > 0), laces.to_vec(), page));
        }
    }
    let count = pages.len();
    let mut bytes = Vec::new();
    for (sequence, (continued, laces, body)) in pages.into_iter().enumerate() {
        let first = if sequence == 0 { 2 } else { 0 };
        let last = if sequence + 1 == count { 4 } else { 0 };
        let mut page = b"OggS".to_vec();
        page.extend([0, continued | first | last]);
        page.extend(0u64.to_le_bytes());
        page.extend(serial.to_le_bytes());
        page.extend((sequence as u32).to_le_bytes());
        page.extend([0; 4]);
        page.push(laces.len() as u8);
        page.extend(laces);
        page.extend_from_slice(body);
        let crc = page_checksum(&page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        bytes.extend(page);
    }
    bytes
}

/// A comment header with no vendor string that announces `u32::MAX` comments.
fn huge_comment_count() -> Vec<u8> {
    let mut packet = b"\x03vorbis".to_vec();
    packet.extend(0u32.to_le_bytes());
    packet.extend(u32::MAX.to_le_bytes());
    packet
}

/// Vorbis bit order: least significant bit of each byte first.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    len: usize,
}

impl Bits {
    fn push(&mut self, value: u32, width: usize) {
        for bit in 0..width {
            if self.len.is_multiple_of(8) {
                self.bytes.push(0);
            }
            self.bytes[self.len / 8] |= (((value >> bit) & 1) as u8) << (self.len % 8);
            self.len += 1;
        }
    }
}

/// A vendor string of `u32::MAX` bytes.
fn huge_vendor_length() -> Vec<u8> {
    let mut packet = b"\x03vorbis".to_vec();
    packet.extend(u32::MAX.to_le_bytes());
    packet
}

/// One comment of `u32::MAX` bytes.
fn huge_comment_length() -> Vec<u8> {
    let mut packet = b"\x03vorbis".to_vec();
    packet.extend(0u32.to_le_bytes());
    packet.extend(1u32.to_le_bytes());
    packet.extend(u32::MAX.to_le_bytes());
    packet
}

/// A setup header of `count` equal codebooks of a few bytes each: every codeword is `length` bits,
/// the entries come as one ordered run, and the lookup table is of type `lookup`.
fn codebooks(count: u32, entries: u32, dimensions: u32, length: u32, lookup: u32) -> Vec<u8> {
    let mut bits = Bits::default();
    bits.push(count - 1, 8);
    for _ in 0..count {
        bits.push(0x0056_4342, 24);
        bits.push(dimensions, 16);
        bits.push(entries, 24);
        bits.push(1, 1); // ordered
        bits.push(length - 1, 5);
        bits.push(entries, (32 - entries.leading_zeros()) as usize);
        bits.push(lookup, 4);
        bits.push(0, 32);
        bits.push(0, 32);
        bits.push(0, 4); // 1 bit per value
        bits.push(0, 1);
        if lookup == 1 {
            bits.push(0, 1); // the single multiplicand
        }
    }
    let mut packet = b"\x05vorbis".to_vec();
    packet.extend(bits.bytes);
    packet
}

/// A scratch content root holding `bytes` as `bad.ogg`.
fn content(test: &str, bytes: &[u8]) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ogg-limits-{test}"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("bad.ogg"), bytes).unwrap();
    root
}

fn check(root: &Path) -> Option<String> {
    let play = AudioMessage::MusicPlay {
        track: "bad.ogg".to_string(),
        gain: 1.0,
        looping: false,
        fade_frames: 0,
    };
    check_message(root, &play)
        .err()
        .map(|error| error.code.as_str().to_string())
}

fn assert_refused(code: Option<String>) {
    assert_eq!(code.as_deref(), Some("L5003"));
    let largest = largest_request();
    assert!(largest <= LIMIT, "largest request: {largest} bytes");
}

#[test]
fn a_rebuilt_track_still_plays() {
    let root = content("rebuilt", &stream(7, &packets(&tone(), 3)));
    assert_eq!(check(&root), None);
}

#[test]
fn a_huge_comment_count_is_refused() {
    let mut headers = packets(&tone(), 3);
    headers[1] = huge_comment_count();
    let root = content("comments", &stream(7, &headers));
    assert_refused(check(&root));
}

#[test]
fn a_huge_vendor_length_is_refused() {
    let mut headers = packets(&tone(), 3);
    headers[1] = huge_vendor_length();
    let root = content("vendor", &stream(7, &headers));
    assert_refused(check(&root));
}

#[test]
fn a_huge_comment_length_is_refused() {
    let mut headers = packets(&tone(), 3);
    headers[1] = huge_comment_length();
    let root = content("comment-length", &stream(7, &headers));
    assert_refused(check(&root));
}

/// About 1 GB of decoded vectors from a few bytes.
#[test]
fn a_huge_codebook_is_refused() {
    let mut headers = packets(&tone(), 3);
    headers[2] = codebooks(1, 4096, 65535, 12, 1);
    let root = content("codebook", &stream(7, &headers));
    assert_refused(check(&root));
}

#[test]
fn a_huge_lookup_table_is_refused() {
    let mut headers = packets(&tone(), 3);
    headers[2] = codebooks(1, 4096, 65535, 12, 2);
    let root = content("lookup", &stream(7, &headers));
    assert_refused(check(&root));
}

/// Each codebook passes the limits on one book and asks for 4 MB; there are 256 of them.
#[test]
fn many_large_codebooks_are_refused() {
    let mut headers = packets(&tone(), 3);
    headers[2] = codebooks(256, 4096, 256, 12, 1);
    let root = content("codebooks", &stream(7, &headers));
    assert_refused(check(&root));
}

/// The tone with a second stream of `headers` joined to it, read to its end: why it ended early.
fn joined(headers: &[Vec<u8>]) -> String {
    let mut bytes = tone();
    let first_serial = u32::from_le_bytes(bytes[14..18].try_into().unwrap());
    bytes.extend(stream(first_serial.wrapping_add(1), headers));

    let Ok(mut reader) = VorbisStream::open(Cursor::new(bytes)) else {
        panic!("the first stream is sound");
    };
    let mut frames = 0;
    while let Some(packet) = next(&mut reader) {
        frames += packet.samples.len() / usize::from(reader.channels());
    }
    assert!(frames > 0);
    let largest = largest_request();
    assert!(largest <= LIMIT, "largest request: {largest} bytes");
    reader
        .cut()
        .expect("the joined stream is not taken on")
        .to_string()
}

#[test]
fn a_joined_stream_with_a_huge_comment_count_is_not_parsed() {
    let mut headers = packets(&tone(), 3);
    headers[1] = huge_comment_count();
    assert!(joined(&headers).contains("comments"));
}

#[test]
fn a_joined_stream_with_a_huge_codebook_is_not_parsed() {
    let mut headers = packets(&tone(), 3);
    headers[2] = codebooks(1, 4096, 65535, 12, 1);
    assert!(joined(&headers).contains("codebook"));
}

/// Two million empty comments, 8 MB of file.
#[test]
fn many_empty_comments_are_refused() {
    let count = 2_000_000u32;
    let mut packet = b"\x03vorbis".to_vec();
    packet.extend(0u32.to_le_bytes());
    packet.extend(count.to_le_bytes());
    packet.resize(packet.len() + 4 * count as usize, 0);
    packet.push(1); // framing
    let mut headers = packets(&tone(), 3);
    headers[1] = packet;
    let root = content("empty-comments", &stream(7, &headers));
    assert_refused(check(&root));
}

/// Cover art travels as one comment (`METADATA_BLOCK_PICTURE`) of several megabytes, over many
/// pages.
#[test]
fn a_comment_header_with_cover_art_is_accepted() {
    let mut headers = packets(&tone(), 3);
    let mut comment = b"METADATA_BLOCK_PICTURE=".to_vec();
    comment.resize(8 * 1024 * 1024, b'A');
    let mut packet = b"\x03vorbis".to_vec();
    packet.extend(0u32.to_le_bytes());
    packet.extend(1u32.to_le_bytes());
    packet.extend((comment.len() as u32).to_le_bytes());
    packet.extend(comment);
    packet.push(1); // framing
    headers[1] = packet;
    let root = content("cover-art", &stream(7, &headers));
    assert_eq!(check(&root), None);
    assert!(largest_request() <= LIMIT);
}

#[test]
fn a_set_with_a_bad_stem_is_refused() {
    let mut headers = packets(&tone(), 3);
    headers[1] = huge_comment_count();
    let root = content("set", &stream(7, &headers));
    std::fs::write(root.join("good.ogg"), tone()).unwrap();
    let set = AudioMessage::MusicSet {
        id: "set".to_string(),
        stems: ["good.ogg", "bad.ogg"]
            .map(|name| (name.to_string(), 1.0))
            .to_vec(),
        fade_frames: 0,
    };
    let code = check_message(&root, &set)
        .err()
        .map(|error| error.code.as_str().to_string());
    assert_refused(code);
}

/// The guard's answer for one codebook, whose codewords are all `length` bits.
fn book(entries: u32, dimensions: u32, length: u32) -> Result<(), String> {
    ogg_guard::setup_header(&codebooks(1, entries, dimensions, length, 1))
}

#[test]
fn a_codebook_is_taken_up_to_the_limits_and_not_past_them() {
    // 65 536 entries, then 1 048 576 values.
    assert_eq!(book(1 << 16, 16, 16), Ok(()));
    assert!(book((1 << 16) + 1, 1, 17).is_err());
    assert_eq!(book(4096, 256, 12), Ok(()));
    assert!(book(4096, 257, 12).is_err());
}

/// The sweep's packets laid out again, eight audio packets to a page. Its own file has one page of
/// audio.
fn paged_sweep() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/sweep-stereo-44k.ogg");
    let file = std::fs::read(path).unwrap();

    // Frames each audio packet decodes to.
    let mut lewton = OggStreamReader::new(Cursor::new(&file)).unwrap();
    let mut frames = Vec::new();
    while let Some(samples) = lewton.read_dec_packet_itl().unwrap() {
        frames.push((samples.len() / 2) as u64);
    }

    assert!(
        frames.iter().sum::<u64>() > 22050,
        "there is something to cut"
    );

    let mut reader = ogg::PacketReader::new(Cursor::new(&file));
    let mut writer = ogg::PacketWriter::new(Vec::new());
    let (mut index, mut position) = (0usize, 0);
    while let Some(packet) = reader.read_packet().unwrap() {
        let serial = packet.stream_serial();
        let audio = index.checked_sub(3);
        position += audio.and_then(|n| frames.get(n)).copied().unwrap_or(0);
        let end = if packet.last_in_stream() {
            // Short of the packets' total, so the last one is cut.
            position = packet.absgp_page();
            ogg::PacketWriteEndInfo::EndStream
        } else if index == 0 || index == 2 || audio.is_some_and(|n| n % 8 == 7) {
            ogg::PacketWriteEndInfo::EndPage
        } else {
            ogg::PacketWriteEndInfo::NormalPacket
        };
        writer
            .write_packet(packet.data.into_boxed_slice(), serial, end, position)
            .unwrap();
        index += 1;
    }
    writer.into_inner()
}

/// The sink's reader against lewton's own reading of each stream alone, packet by packet: a track
/// of several pages, then the same followed by a second stream.
#[test]
fn packets_and_positions_are_lewtons() {
    let paged = paged_sweep();
    let pages = paged.windows(4).filter(|window| *window == b"OggS").count();
    assert!(pages > 3, "two header pages and several of audio: {pages}");
    let (frames, end) = read_alike(&paged, &[&paged]);
    // The last packet is cut to the last page's granule position.
    assert_eq!(end, Some(frames));

    let tone = tone();
    let joined = [paged.as_slice(), &tone].concat();
    assert!(read_alike(&joined, &[&paged, &tone]).0 > frames);
}

/// One stream of 40 audio packets of the sweep, four to a page, whose third audio page is marked as
/// the stream's last although seven follow.
fn early_end_mark() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/sweep-stereo-44k.ogg");
    let file = std::fs::read(path).unwrap();
    let packets = packets(&file, 43);
    let mut lewton = OggStreamReader::new(Cursor::new(&file)).unwrap();

    let mut writer = ogg::PacketWriter::new(Vec::new());
    let mut position = 0;
    for (index, data) in packets.into_iter().enumerate() {
        let audio = index.checked_sub(3);
        if audio.is_some() {
            let samples = lewton.read_dec_packet_itl().unwrap().unwrap();
            position += (samples.len() / 2) as u64;
        }
        let end = if audio == Some(39) {
            ogg::PacketWriteEndInfo::EndStream
        } else if index == 0 || index == 2 || audio.is_some_and(|n| n % 4 == 3) {
            ogg::PacketWriteEndInfo::EndPage
        } else {
            ogg::PacketWriteEndInfo::NormalPacket
        };
        writer
            .write_packet(data.into_boxed_slice(), 7, end, position)
            .unwrap();
    }
    let mut bytes = writer.into_inner();

    // Two header pages come first.
    let (mut page, mut end) = (0, 0);
    for _ in 0..5 {
        page = end;
        let segments = usize::from(bytes[page + 26]);
        let laces = &bytes[page + 27..page + 27 + segments];
        end = page + 27 + segments + laces.iter().map(|&n| usize::from(n)).sum::<usize>();
    }
    bytes[page + 5] |= 4;
    bytes[page + 22..page + 26].fill(0);
    let crc = page_checksum(&bytes[page..end]);
    bytes[page + 22..page + 26].copy_from_slice(&crc.to_le_bytes());
    bytes
}

#[test]
fn an_early_end_mark_loses_no_packet() {
    let bytes = early_end_mark();
    read_alike(&bytes, &[&bytes]);
}

/// A stream of headers alone ends with its setup packet; the next one may reuse its serial number.
#[test]
fn a_joined_header_only_stream_frees_its_serial() {
    let tone = tone();
    let serial = u32::from_le_bytes(tone[14..18].try_into().unwrap());
    let headers = stream(serial, &packets(&tone, 3));
    let joined = [tone.as_slice(), &headers, &tone].concat();
    read_alike(&joined, &[&tone, &tone]);
}

#[test]
fn a_first_header_only_stream_frees_its_serial() {
    let tone = tone();
    let serial = u32::from_le_bytes(tone[14..18].try_into().unwrap());
    let headers = stream(serial, &packets(&tone, 3));
    read_alike(&[headers.as_slice(), &tone].concat(), &[&tone]);
}

/// Reads `bytes` against lewton on each of `streams` in turn. Frames read, and the final position.
fn read_alike(bytes: &[u8], streams: &[&[u8]]) -> (u64, Option<u64>) {
    let Ok(mut reader) = VorbisStream::open(Cursor::new(bytes)) else {
        panic!("the track is sound");
    };
    let mut frames = 0;
    for stream in streams {
        let mut lewton = OggStreamReader::new(Cursor::new(stream)).unwrap();
        while let Some(expected) = lewton
            .read_dec_packet_generic::<InterleavedSamples<f32>>()
            .unwrap()
        {
            let packet = next(&mut reader).expect("a packet for each of lewton's");
            assert_eq!(packet.samples, expected.samples);
            assert_eq!(reader.position(), lewton.get_last_absgp());
            frames += packet.samples.len() / usize::from(reader.channels());
        }
    }
    assert!(next(&mut reader).is_none());
    assert_eq!(reader.cut(), None);
    (frames as u64, reader.position())
}
