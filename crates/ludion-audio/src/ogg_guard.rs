//! What a Vorbis header may ask the decoder to allocate, checked before the decoder sees it.
//!
//! lewton reserves memory from lengths and counts written in the headers, before it reads what they
//! announce. A packet that is not the header expected passes: lewton refuses it before it allocates.

// The largest books libvorbis and aoTuV carry have 6561 entries of 8 values, and every book in
// the library together sums to 321 981 entries and 1 616 019 values.

/// Comments in one header. lewton reserves about 48 bytes for each, and an empty one takes 4 in the
/// file.
const MAX_COMMENTS: usize = 1 << 16;
/// Entries in one codebook.
const MAX_ENTRIES: u32 = 1 << 16;
/// Entries times dimensions of one codebook: its decoded vectors, and the longest lookup table.
const MAX_VALUES: u64 = 1 << 20;
/// Entries over all of a file's codebooks.
const MAX_TOTAL_ENTRIES: u64 = 1 << 20;
/// Entries times dimensions over all of a file's codebooks.
const MAX_TOTAL_VALUES: u64 = 1 << 23;

/// Every length lies inside the packet, and the count is capped. `Err` says why lewton must not
/// parse the packet.
pub(crate) fn comment_header(packet: &[u8]) -> Result<(), String> {
    let Some(mut rest) = packet.strip_prefix(b"\x03vorbis") else {
        return Ok(());
    };
    skip_string(&mut rest, "the vendor string")?;
    let count = length(&mut rest)?;
    if count > MAX_COMMENTS {
        return Err(format!(
            "its comment header announces {count} comments; this engine takes {MAX_COMMENTS}"
        ));
    }
    for _ in 0..count {
        skip_string(&mut rest, "a comment")?;
    }
    Ok(())
}

fn length(rest: &mut &[u8]) -> Result<usize, String> {
    let (bytes, tail) = rest
        .split_first_chunk::<4>()
        .ok_or("its comment header is cut short")?;
    *rest = tail;
    Ok(u32::from_le_bytes(*bytes) as usize)
}

fn skip_string(rest: &mut &[u8], what: &str) -> Result<(), String> {
    let length = length(rest)?;
    *rest = rest.get(length..).ok_or_else(|| {
        format!("its comment header gives {what} {length} bytes, more than the header holds")
    })?;
    Ok(())
}

/// Vorbis bit order: least significant bit of each byte first.
struct Bits<'a> {
    bytes: &'a [u8],
    at: u64,
}

impl Bits<'_> {
    fn skip(&mut self, width: u64) -> Result<(), String> {
        self.at += width;
        if self.at > 8 * self.bytes.len() as u64 {
            return Err("its setup header is cut short".to_string());
        }
        Ok(())
    }

    /// The next `width` bits, at most 32.
    fn read(&mut self, width: u32) -> Result<u32, String> {
        let from = self.at;
        self.skip(u64::from(width))?;
        Ok((0..width).fold(0, |value, bit| {
            let at = from + u64::from(bit);
            let set = (self.bytes[(at / 8) as usize] >> (at % 8)) & 1;
            value | (u32::from(set) << bit)
        }))
    }
}

/// Bounds the codebooks, which open the setup header. What follows them is bounded by its own
/// field widths.
pub(crate) fn setup_header(packet: &[u8]) -> Result<(), String> {
    let Some(bytes) = packet.strip_prefix(b"\x05vorbis") else {
        return Ok(());
    };
    let mut bits = Bits { bytes, at: 0 };
    let (mut total_entries, mut total_values) = (0, 0);
    for _ in 0..=bits.read(8)? {
        if bits.read(24)? != 0x0056_4342 {
            return Err("its setup header holds a malformed codebook".to_string());
        }
        let dimensions = bits.read(16)?;
        let entries = bits.read(24)?;
        let values = u64::from(entries) * u64::from(dimensions);
        total_entries += u64::from(entries);
        total_values += values;
        if dimensions == 0 || entries > MAX_ENTRIES || values > MAX_VALUES {
            return Err(format!(
                "a codebook has {entries} entries of {dimensions} dimensions; this engine takes \
                 1 to {MAX_VALUES} values over at most {MAX_ENTRIES} entries"
            ));
        }
        if total_entries > MAX_TOTAL_ENTRIES || total_values > MAX_TOTAL_VALUES {
            return Err(format!(
                "its codebooks together pass {MAX_TOTAL_ENTRIES} entries or {MAX_TOTAL_VALUES} \
                 values"
            ));
        }
        codeword_lengths(&mut bits, entries)?;
        lookup_table(&mut bits, entries, dimensions)?;
    }
    Ok(())
}

fn codeword_lengths(bits: &mut Bits<'_>, entries: u32) -> Result<(), String> {
    if bits.read(1)? == 0 {
        let sparse = bits.read(1)? == 1;
        for _ in 0..entries {
            if !sparse || bits.read(1)? == 1 {
                bits.skip(5)?;
            }
        }
        return Ok(());
    }
    let mut length = bits.read(5)? + 1;
    let mut done = 0;
    while done < entries {
        done += bits.read(u32::BITS - (entries - done).leading_zeros())?;
        if done > entries || length > 32 {
            return Err("its setup header holds a malformed codebook".to_string());
        }
        length += 1;
    }
    Ok(())
}

fn lookup_table(bits: &mut Bits<'_>, entries: u32, dimensions: u32) -> Result<(), String> {
    let kind = bits.read(4)?;
    let values = match kind {
        0 => return Ok(()),
        1 => lookup1_values(entries, dimensions),
        2 => u64::from(entries) * u64::from(dimensions),
        _ => return Err("its setup header holds a malformed codebook".to_string()),
    };
    // Minimum and delta.
    bits.skip(64)?;
    let width = bits.read(4)? + 1;
    bits.skip(1)?;
    bits.skip(values * u64::from(width))
}

/// The largest `n` with `n ^ dimensions <= entries`.
fn lookup1_values(entries: u32, dimensions: u32) -> u64 {
    let fits = |n: u64| {
        n.checked_pow(dimensions)
            .is_some_and(|power| power <= u64::from(entries))
    };
    let mut n = 0;
    while entries > 0 && fits(n + 1) {
        n += 1;
    }
    n
}
