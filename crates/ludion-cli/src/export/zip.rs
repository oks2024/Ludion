//! The exported folder as a `.zip`, the same bytes for the same files: entries in name order, one
//! fixed timestamp, deflated. No Zip64.

use std::io::Write;
use std::path::Path;

use flate2::Compression;
use flate2::write::DeflateEncoder;
use ludion_core::diagnostics::Diagnostic;

use super::{export_failed, output_io};

const LOCAL_HEADER: u32 = 0x0403_4b50;
const CENTRAL_HEADER: u32 = 0x0201_4b50;
const END_OF_CENTRAL_DIRECTORY: u32 = 0x0605_4b50;
const VERSION: u16 = 20;
/// Names are UTF-8.
const FLAGS: u16 = 0x0800;
const DEFLATE: u16 = 8;
const DOS_TIME: u16 = 0;
/// 1980-01-01, the first day a DOS date can name.
const DOS_DATE: u16 = 0x0021;

/// What a player's bundle holds: `exe` and every file under `content/`, as `out`-relative paths
/// with forward slashes.
pub(super) fn bundle_files(out: &Path, exe: &str) -> Result<Vec<String>, Diagnostic> {
    let mut files = vec![exe.to_string()];
    let mut pending = vec![(out.join("content"), "content".to_string())];
    while let Some((dir, rel)) = pending.pop() {
        let unreadable =
            |err: std::io::Error| output_io(format!("could not read `{}`: {err}", dir.display()));
        for entry in std::fs::read_dir(&dir).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            let name = entry.file_name();
            let name = name.to_str().ok_or_else(|| {
                export_failed(
                    format!("`{}` is not valid UTF-8", entry.path().display()),
                    "rename the file: a zip entry's name is UTF-8",
                )
            })?;
            let rel = format!("{rel}/{name}");
            if entry.file_type().map_err(unreadable)?.is_dir() {
                pending.push((entry.path(), rel));
            } else {
                files.push(rel);
            }
        }
    }
    Ok(files)
}

/// Writes `files` (`out`-relative, forward slashes) into `zip_path` under the folder `top`,
/// replacing an earlier archive, and returns the archive's size in bytes.
pub(super) fn write_zip(
    out: &Path,
    top: &str,
    files: &[String],
    zip_path: &Path,
) -> Result<u64, Diagnostic> {
    let archive = archive(out, top, files)?;
    ludion_core::atomic::write_atomic(zip_path, &archive)
        .map_err(|err| output_io(format!("could not write `{}`: {err}", zip_path.display())))?;
    Ok(archive.len() as u64)
}

fn too_large(what: String) -> Diagnostic {
    export_failed(
        format!("{what}, past what a zip without Zip64 holds"),
        "export without `--zip` and compress the folder with another tool",
    )
}

fn fits_u32(value: u64, what: impl FnOnce() -> String) -> Result<u32, Diagnostic> {
    u32::try_from(value).map_err(|_| too_large(what()))
}

fn archive(out: &Path, top: &str, files: &[String]) -> Result<Vec<u8>, Diagnostic> {
    let count = u16::try_from(files.len())
        .map_err(|_| too_large(format!("the export holds {} files", files.len())))?;
    let mut archive = Vec::new();
    let mut sorted: Vec<&String> = files.iter().collect();
    sorted.sort();

    let mut central = Vec::new();
    for rel in sorted {
        let source = out.join(rel);
        let data = std::fs::read(&source)
            .map_err(|err| output_io(format!("could not read `{}`: {err}", source.display())))?;
        let size = fits_u32(data.len() as u64, || format!("`{rel}` is over 4 GB"))?;
        let mut crc = crc32fast::Hasher::new();
        crc.update(&data);
        let crc = crc.finalize();
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        let packed = encoder
            .write_all(&data)
            .and_then(|()| encoder.finish())
            .map_err(|err| output_io(format!("could not compress `{rel}`: {err}")))?;
        let packed_size = fits_u32(packed.len() as u64, || format!("`{rel}` is over 4 GB"))?;
        let name = format!("{top}/{rel}");
        let name_len = u16::try_from(name.len())
            .map_err(|_| too_large(format!("the name `{name}` is too long")))?;
        let start = fits_u32(archive.len() as u64, || "the archive is over 4 GB".into())?;

        // The fields a local header and its central directory record share, version needed first.
        let mut shared = Vec::new();
        for word in [VERSION, FLAGS, DEFLATE, DOS_TIME, DOS_DATE] {
            shared.extend_from_slice(&word.to_le_bytes());
        }
        for long in [crc, packed_size, size] {
            shared.extend_from_slice(&long.to_le_bytes());
        }
        shared.extend_from_slice(&name_len.to_le_bytes());
        // No extra field.
        shared.extend_from_slice(&0u16.to_le_bytes());

        archive.extend_from_slice(&LOCAL_HEADER.to_le_bytes());
        archive.extend_from_slice(&shared);
        archive.extend_from_slice(name.as_bytes());
        archive.extend_from_slice(&packed);

        central.extend_from_slice(&CENTRAL_HEADER.to_le_bytes());
        // Version made by.
        central.extend_from_slice(&VERSION.to_le_bytes());
        central.extend_from_slice(&shared);
        // Comment length, disk number, internal and external attributes.
        central.extend_from_slice(&[0; 10]);
        central.extend_from_slice(&start.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }

    let central_offset = fits_u32(archive.len() as u64, || "the archive is over 4 GB".into())?;
    let central_size = fits_u32(central.len() as u64, || "the archive is over 4 GB".into())?;
    let mut end = END_OF_CENTRAL_DIRECTORY.to_le_bytes().to_vec();
    // This disk and the central directory's disk.
    end.extend_from_slice(&[0; 4]);
    for word in [count, count] {
        end.extend_from_slice(&word.to_le_bytes());
    }
    for long in [central_size, central_offset] {
        end.extend_from_slice(&long.to_le_bytes());
    }
    // No comment.
    end.extend_from_slice(&0u16.to_le_bytes());
    archive.extend_from_slice(&central);
    archive.extend_from_slice(&end);
    Ok(archive)
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use flate2::read::DeflateDecoder;

    use super::*;

    #[test]
    fn a_zip_reads_back_sorted_under_its_top_folder() {
        let root = std::env::temp_dir().join(format!("ludion-export-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let out = root.join("out");
        std::fs::create_dir_all(out.join("content/scenes")).unwrap();
        let exe: Vec<u8> = (0..4096u32).map(|n| (n % 7) as u8).collect();
        std::fs::write(out.join("demo.exe"), &exe).unwrap();
        std::fs::write(out.join("content/scenes/main.yaml"), "entities: []\n").unwrap();
        std::fs::write(out.join(".ludion-export"), "demo.exe\n").unwrap();

        let mut files = bundle_files(&out, "demo.exe").unwrap();
        files.reverse();
        let zip_path = root.join("out.zip");
        std::fs::write(&zip_path, "an earlier archive").unwrap();
        let size = write_zip(&out, "demo", &files, &zip_path).unwrap();
        let zip = std::fs::read(&zip_path).unwrap();
        assert_eq!(zip.len() as u64, size);
        let beside = std::fs::read_dir(&root).unwrap().count();
        assert_eq!(beside, 2, "a temporary file stayed beside the archive");

        let u16_at = |at: usize| u16::from_le_bytes(zip[at..at + 2].try_into().unwrap());
        let u32_at = |at: usize| u32::from_le_bytes(zip[at..at + 4].try_into().unwrap());
        let expected: [(&str, &[u8]); 2] = [
            ("demo/content/scenes/main.yaml", b"entities: []\n"),
            ("demo/demo.exe", &exe),
        ];
        let mut at = 0;
        for (name, bytes) in expected {
            assert_eq!(u32_at(at), LOCAL_HEADER);
            assert_eq!((u16_at(at + 10), u16_at(at + 12)), (DOS_TIME, DOS_DATE));
            let (crc, packed, size) = (u32_at(at + 14), u32_at(at + 18), u32_at(at + 22));
            let name_end = at + 30 + usize::from(u16_at(at + 26));
            assert_eq!(&zip[at + 30..name_end], name.as_bytes());
            let data_end = name_end + packed as usize;
            let mut inflated = Vec::new();
            DeflateDecoder::new(&zip[name_end..data_end])
                .read_to_end(&mut inflated)
                .unwrap();
            assert_eq!(inflated, bytes);
            assert_eq!(size as usize, bytes.len());
            assert_eq!(crc, crc32fast::hash(bytes));
            at = data_end;
        }
        assert_eq!(u32_at(at), CENTRAL_HEADER);
        let end = zip.len() - 22;
        assert_eq!(u32_at(end), END_OF_CENTRAL_DIRECTORY);
        assert_eq!((u16_at(end + 8), u16_at(end + 10)), (2, 2));
        assert_eq!(u32_at(end + 16) as usize, at);
        assert_eq!(u32_at(end + 12) as usize, end - at);

        write_zip(&out, "demo", &files, &zip_path).unwrap();
        assert_eq!(std::fs::read(&zip_path).unwrap(), zip, "not deterministic");
        let _ = std::fs::remove_dir_all(&root);
    }
}
