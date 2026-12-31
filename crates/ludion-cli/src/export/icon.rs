//! The player's app icon: an `.ico` file rewritten as the `.res` resource file the MSVC linker takes
//! as an input. Both formats are little-endian.

use std::path::Path;

use ludion_core::codes::code::MANIFEST_INVALID;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::paths;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const ENGLISH_US: u16 = 0x0409;

/// Reads the manifest's `[windows] icon` and returns it as a `.res` file.
pub(super) fn load_icon(project: &Path, icon: &Path) -> Result<Vec<u8>, Diagnostic> {
    let refuse = |reason: String| {
        Diagnostic::new(
            MANIFEST_INVALID,
            format!("`[windows] icon` = `{}` {reason}", icon.display()),
        )
        .with_help(
            "point `[windows] icon` at a project-relative `.ico` file (several sizes in one file; \
             256×256 PNG-compressed entries are fine)",
        )
    };
    if let Some(refusal) = paths::content_refusal(&icon.to_string_lossy()) {
        return Err(refuse(refusal.describe().to_string()));
    }
    let bytes = ludion_assets::read(project, &project.join(icon)).map_err(|err| {
        let diagnostic = refuse(format!("could not be read: {err}"));
        match ludion_assets::link_help(&err, "") {
            "" => diagnostic,
            help => diagnostic.with_help(help),
        }
    })?;
    ico_to_res(&bytes).map_err(|reason| refuse(format!("is not an ICO file: {reason}")))
}

/// One `ICONDIRENTRY`: the 12 bytes a group-icon entry repeats, and the image they describe.
struct Image<'a> {
    description: &'a [u8],
    payload: &'a [u8],
}

fn images(ico: &[u8]) -> Result<Vec<Image<'_>>, String> {
    let u16_at = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes([ico[at], ico[at + 1], ico[at + 2], ico[at + 3]]);
    if ico.len() < 6 {
        return Err("it is shorter than the 6-byte header".into());
    }
    if u16_at(0) != 0 || u16_at(2) != 1 {
        return Err("its header is not an icon's (reserved 0, type 1)".into());
    }
    let count = usize::from(u16_at(4));
    if count == 0 {
        return Err("it holds no image".into());
    }
    if ico.len() < 6 + count * 16 {
        return Err(format!("its directory of {count} entries is truncated"));
    }
    (0..count)
        .map(|index| {
            let entry = 6 + index * 16;
            let size = u32_at(entry + 8) as usize;
            let offset = u32_at(entry + 12) as usize;
            let payload = offset
                .checked_add(size)
                .and_then(|end| ico.get(offset..end))
                .ok_or_else(|| format!("image {} lies past the end of the file", index + 1))?;
            Ok(Image {
                description: &ico[entry..entry + 12],
                payload,
            })
        })
        .collect()
}

/// An `.ico` file as a `.res`: one `RT_ICON` per image, named from 1, and the `RT_GROUP_ICON` named
/// 1 that lists them. Image payloads (BMP or PNG) are copied as they are.
pub(super) fn ico_to_res(ico: &[u8]) -> Result<Vec<u8>, String> {
    let images = images(ico)?;
    let count = images.len() as u16;
    let mut res = Vec::new();
    // The empty entry that opens every 32-bit resource file.
    push_entry(&mut res, 0, 0, 0, 0, &[]);
    let mut group = Vec::new();
    for word in [0, 1, count] {
        group.extend_from_slice(&u16::to_le_bytes(word));
    }
    for (id, image) in (1..=count).zip(&images) {
        push_entry(&mut res, RT_ICON, id, 0x1010, ENGLISH_US, image.payload);
        group.extend_from_slice(image.description);
        group.extend_from_slice(&id.to_le_bytes());
    }
    push_entry(&mut res, RT_GROUP_ICON, 1, 0x1030, ENGLISH_US, &group);
    Ok(res)
}

/// Appends one resource: a 32-byte header with a numeric type and name, then the data padded to 4
/// bytes.
fn push_entry(res: &mut Vec<u8>, kind: u16, name: u16, flags: u16, language: u16, data: &[u8]) {
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    for id in [kind, name] {
        res.extend_from_slice(&0xFFFFu16.to_le_bytes());
        res.extend_from_slice(&id.to_le_bytes());
    }
    // DataVersion.
    res.extend_from_slice(&0u32.to_le_bytes());
    res.extend_from_slice(&flags.to_le_bytes());
    res.extend_from_slice(&language.to_le_bytes());
    // Version and Characteristics.
    res.extend_from_slice(&[0; 8]);
    res.extend_from_slice(data);
    res.resize(res.len().next_multiple_of(4), 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &[u8] = b"first-image";
    const SECOND: &[u8] = b"second";

    /// A two-image ICO: a 16×16 and a 256×256 (written as 0×0) entry.
    fn two_images() -> Vec<u8> {
        let mut ico = vec![0, 0, 1, 0, 2, 0];
        let mut offset = 6 + 2 * 16;
        for (side, payload) in [(16u8, FIRST), (0, SECOND)] {
            ico.extend_from_slice(&[side, side, 0, 0, 1, 0, 32, 0]);
            ico.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            ico.extend_from_slice(&(offset as u32).to_le_bytes());
            offset += payload.len();
        }
        ico.extend_from_slice(FIRST);
        ico.extend_from_slice(SECOND);
        ico
    }

    #[test]
    fn a_two_image_ico_becomes_two_icons_and_their_group() {
        let res = ico_to_res(&two_images()).unwrap();
        // Null entry; icons of 11 → 12 and 6 → 8 bytes; a group of 6 + 2×14 = 34 → 36.
        assert_eq!(res.len(), 32 + (32 + 12) + (32 + 8) + (32 + 36));
        let mut null = vec![0, 0, 0, 0, 32, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0];
        null.resize(32, 0);
        assert_eq!(&res[..32], null);

        let header = |at: usize| {
            let word = |off: usize| u16::from_le_bytes([res[at + off], res[at + off + 1]]);
            // DataSize, type, name, flags, language.
            (word(0), word(10), word(14), word(20), word(22))
        };
        assert_eq!(header(32), (11, RT_ICON, 1, 0x1010, ENGLISH_US));
        assert_eq!(&res[64..64 + FIRST.len()], FIRST);
        assert_eq!(header(76), (6, RT_ICON, 2, 0x1010, ENGLISH_US));
        assert_eq!(&res[108..108 + SECOND.len()], SECOND);
        assert_eq!(header(116), (34, RT_GROUP_ICON, 1, 0x1030, ENGLISH_US));

        let group = &res[148..148 + 34];
        assert_eq!(&group[..6], [0, 0, 1, 0, 2, 0]);
        assert_eq!(&group[6..14], [16, 16, 0, 0, 1, 0, 32, 0]);
        assert_eq!(&group[14..18], 11u32.to_le_bytes());
        assert_eq!(&group[18..20], 1u16.to_le_bytes());
        assert_eq!(&group[32..34], 2u16.to_le_bytes());
    }

    #[test]
    fn a_malformed_ico_is_refused() {
        let good = two_images();
        let with = |at: usize, byte: u8| {
            let mut ico = good.clone();
            ico[at] = byte;
            ico
        };
        let cases = [
            (with(2, 2), "not an icon's"),
            (with(4, 0), "no image"),
            (good[..good.len() - 1].to_vec(), "past the end"),
            (good[..20].to_vec(), "truncated"),
            (good[..4].to_vec(), "shorter than"),
        ];
        for (ico, expected) in cases {
            let reason = ico_to_res(&ico).unwrap_err();
            assert!(reason.contains(expected), "{reason}");
        }
    }

    #[test]
    fn an_icon_outside_the_project_or_missing_is_l0023() {
        let project = Path::new("no-such-project");
        for icon in ["../app.ico", "/app.ico", "C:/app.ico", "app.ico"] {
            let err = load_icon(project, Path::new(icon)).unwrap_err();
            assert_eq!(err.code, MANIFEST_INVALID, "{icon}");
            assert!(err.message.contains("[windows] icon"), "{}", err.message);
        }
    }
}
