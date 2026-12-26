//! Targets 12 to 16: the other readers of a file, a frame or a command from outside.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use lewton::samples::InterleavedSamples;
use ludion_assets::cooked::{
    ColorSpace, CompressedImage, CookTarget, ProbeCube, read_ktx2, read_probe_cube,
};
use ludion_client::ReceivedFrame;
use ludion_core::diagnostics::Diagnostic;
use ludion_engine::Dispatched;
use ludion_protocol::Command;
use ludion_protocol::command::SimStepParams;
use ludion_protocol::frame::FrameHeader;

use crate::frame::decode_frame;
use crate::ogg_stream::VorbisStream;
use crate::{EngineMaker, bare_engine, run};

/// Audio packets decoded of one input.
const MAX_PACKETS: usize = 200;
/// Commands run of one input.
const MAX_COMMANDS: usize = 20;
/// Ticks of one `sim.step`: a mutated count would otherwise run for hours.
const MAX_TICKS: u64 = 8;

/// The Ogg page checksum.
fn page_checksum(page: &[u8]) -> u32 {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        std::array::from_fn(|byte| {
            (0..8).fold((byte as u32) << 24, |crc, _| {
                let carry = if crc & 0x8000_0000 != 0 {
                    0x04c1_1db7
                } else {
                    0
                };
                (crc << 1) ^ carry
            })
        })
    });
    page.iter().fold(0, |crc, &byte| {
        (crc << 8) ^ table[usize::from((crc >> 24) as u8 ^ byte)]
    })
}

/// Gives every whole page of `bytes` the checksum of its contents.
fn repair_checksums(bytes: &mut [u8]) {
    let mut at = 0;
    while at + 27 <= bytes.len() {
        if &bytes[at..at + 4] != b"OggS" {
            at += 1;
            continue;
        }
        let body = at + 27 + usize::from(bytes[at + 26]);
        let Some(laces) = bytes.get(at + 27..body) else {
            return;
        };
        let end = body + laces.iter().map(|&n| usize::from(n)).sum::<usize>();
        if end > bytes.len() {
            return;
        }
        bytes[at + 22..at + 26].fill(0);
        let checksum = page_checksum(&bytes[at..end]);
        bytes[at + 22..at + 26].copy_from_slice(&checksum.to_le_bytes());
        at = end;
    }
}

/// Target 12 — the music reader never panics on a damaged Ogg Vorbis file. The page checksums are
/// repaired first, or every change would end at them.
pub fn ogg_stream(data: &[u8]) -> bool {
    let mut bytes = data.to_vec();
    repair_checksums(&mut bytes);
    let Ok(mut stream) = VorbisStream::open(Cursor::new(bytes)) else {
        return false;
    };
    let _ = (stream.sample_rate(), stream.channels());
    let mut decoded = false;
    for _ in 0..MAX_PACKETS {
        let Ok(Some(packet)) = stream.next_packet::<InterleavedSamples<f32>>() else {
            break;
        };
        decoded |= !packet.samples.is_empty();
        let _ = (stream.position(), stream.joined(), stream.cut());
    }
    decoded
}

/// The face and level count of the probe seed.
const PROBE_FACE: u32 = 2;
const PROBE_LEVELS: u32 = 2;

/// An image holds whole mips of 4×4 blocks, 16 bytes each, down to at most one texel a side.
fn assert_image_whole(image: &CompressedImage) {
    let (width, height) = (image.width, image.height);
    let levels = image.levels.len();
    let most = (u32::BITS - width.max(height).leading_zeros()) as usize;
    assert!(
        (1..=most).contains(&levels),
        "{levels} levels in a {width}×{height} image"
    );
    for (level, data) in image.levels.iter().enumerate() {
        let blocks = |side: u32| (side >> level).max(1).div_ceil(4) as usize;
        let expected = blocks(width) * blocks(height) * 16;
        assert_eq!(data.len(), expected, "level {level} of {width}×{height}");
    }
}

/// A probe cube holds six `edge × edge` faces of 8-byte texels at each level asked for.
fn assert_cube_whole(cube: &ProbeCube) {
    let parts = [
        Some(&cube.levels),
        cube.emissive.as_ref(),
        cube.sunlight.as_ref(),
    ];
    for levels in parts.into_iter().flatten() {
        assert_eq!(levels.len(), PROBE_LEVELS as usize, "cube levels");
        for (level, data) in levels.iter().enumerate() {
            let edge = (PROBE_FACE >> level).max(1) as usize;
            assert_eq!(data.len(), 6 * edge * edge * 8, "cube level {level}");
        }
    }
}

/// Target 13 — the cooked-texture and probe-cube readers never panic on arbitrary bytes, and what
/// they take is whole.
pub fn ktx2_read(data: &[u8]) -> bool {
    let mut read = false;
    for target in [CookTarget::Desktop, CookTarget::Ios] {
        for color_space in [ColorSpace::Srgb, ColorSpace::Linear] {
            if let Ok(image) = read_ktx2(data, target, color_space) {
                assert_image_whole(&image);
                read = true;
            }
        }
    }
    if let Ok(cube) = read_probe_cube(data, PROBE_FACE, PROBE_LEVELS) {
        assert_cube_whole(&cube);
        read = true;
    }
    read
}

/// Target 14 — the `.cube` LUT parser never panics, and a table it takes is complete.
pub fn cube_lut(data: &[u8]) -> bool {
    let text = String::from_utf8_lossy(data);
    let Ok(lut) = ludion_assets::cube::parse_cube(&text, "fuzz.cube", 0) else {
        return false;
    };
    assert_eq!(lut.rgb.len(), (lut.size as usize).pow(3));
    true
}

/// Target 15 — the viewer's frame decoder never panics on a header and payload from the wire, and a
/// decoded frame is `width × height` RGBA8.
pub fn viewer_frame(data: &[u8]) -> bool {
    let Ok((header, payload)) = FrameHeader::decode(data) else {
        return false;
    };
    let frame = ReceivedFrame {
        header,
        payload: payload.to_vec(),
    };
    let Ok(decoded) = decode_frame(frame) else {
        return false;
    };
    let pixels = decoded.width as usize * decoded.height as usize;
    assert_eq!(decoded.rgba.len(), pixels * 4);
    true
}

/// Why the fuzzer does not run `command`; `None` when it does. Every command is named, so that a new
/// one stops the build here until it is sorted.
pub fn left_out(command: &Command) -> Option<&'static str> {
    const GPU: &str = "creates a GPU device";
    const WRITES: &str = "writes files";
    match command {
        Command::RenderScreenshot(_) | Command::RenderDumpTimings => Some(GPU),
        Command::SceneSave(_)
        | Command::PrefabCreate(_)
        | Command::PrefabApply(_)
        | Command::CheckpointCapture(_)
        | Command::CheckpointDiscard(_) => Some(WRITES),
        Command::EngineShutdown => Some("ends the engine"),
        Command::EngineRestore(_) => Some("has its own target, restore_snapshot"),
        Command::SceneLoad(_)
        | Command::SceneCheck(_)
        | Command::EntitySpawn(_)
        | Command::EntityDestroy(_)
        | Command::EntityReparent(_)
        | Command::PrefabSpawn(_)
        | Command::PrefabRevert(_)
        | Command::PrefabUnpack(_)
        | Command::PrefabOverrides(_)
        | Command::MapSpawn(_)
        | Command::PrefabDespawn(_)
        | Command::ComponentSet(_)
        | Command::ComponentGet(_)
        | Command::ComponentRemove(_)
        | Command::QueryEntities(_)
        | Command::SimPause
        | Command::SimResume
        | Command::SimStep(_)
        | Command::SimSetSpeed(_)
        | Command::SimHash
        | Command::InputInject(_)
        | Command::RenderDumpGraph
        | Command::RenderBounds(_)
        | Command::RenderGiRebake(_)
        | Command::RenderSize(_)
        | Command::RenderView(_)
        | Command::RenderDebug(_)
        | Command::StreamSubscribe(_)
        | Command::StreamUnsubscribe(_)
        | Command::AssetReload(_)
        | Command::EngineDescribe
        | Command::EngineSnapshot
        | Command::ProfileCapture(_)
        | Command::AiDescribe
        | Command::CheckpointList
        | Command::CheckpointRestore(_)
        | Command::SequencePlay(_)
        | Command::SequenceSeek(_)
        | Command::SequenceSkip(_)
        | Command::TerrainSample(_) => None,
    }
}

const SCENE: &str = "format: 1\nentities:\n  - name: floor\n    components:\n      Transform:\n        translation:\n          - 0.0\n          - 0.0\n          - 0.0\n  - name: eye\n    components:\n      Camera:\n        near: 0.1\n      Transform:\n        translation:\n          - 0.0\n          - 1.0\n          - 5.0\n";
const PREFAB: &str = "format: 1\nkind: prefab\nentities:\n  - name: root\n    components:\n      Transform:\n        translation:\n          - 0.0\n          - 1.0\n          - 0.0\n";

/// Every file under `dir`, with its contents.
pub(crate) fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(tree(&path));
        } else {
            let contents = std::fs::read(&path).unwrap_or_default();
            files.insert(path, contents);
        }
    }
    files
}

/// A folder holding a project and one file beside it, and its files as written. One folder for
/// every process, beside the binary: a file is written when it is missing or differs.
fn scratch() -> &'static (PathBuf, BTreeMap<PathBuf, Vec<u8>>) {
    static SCRATCH: OnceLock<(PathBuf, BTreeMap<PathBuf, Vec<u8>>)> = OnceLock::new();
    SCRATCH.get_or_init(|| {
        let binary = std::env::current_exe().expect("this binary");
        let folder = binary.parent().expect("its folder");
        let root = folder.join("fuzz-commands");
        std::fs::create_dir_all(root.join("project")).expect("the scratch project");
        let files = [
            ("beside.txt", "planted"),
            ("project/main.scene.yaml", SCENE),
            ("project/crate.prefab.yaml", PREFAB),
        ];
        let mut written = BTreeMap::new();
        for (name, text) in files {
            let path = root.join(name);
            if !std::fs::read(&path).is_ok_and(|found| found == text.as_bytes()) {
                // Whole or not at all, for a process that reads it meanwhile.
                let staged = folder.join(format!("fuzz-commands.{}.tmp", std::process::id()));
                std::fs::write(&staged, text).expect("a scratch file");
                std::fs::rename(&staged, &path).expect("a scratch file in place");
            }
            written.insert(path, text.as_bytes().to_vec());
        }
        (root, written)
    })
}

/// The kinds that change the world or tick; the short run wants each to succeed.
#[cfg(test)]
pub(crate) const USEFUL_KINDS: [&str; 4] =
    ["scene.load", "entity.spawn", "component.set", "sim.step"];

thread_local! {
    /// How often a command of each of [`USEFUL_KINDS`] answered `Ok` on this thread.
    static USEFUL_OK: Cell<[u64; 4]> = const { Cell::new([0; 4]) };
}

#[cfg(test)]
pub(crate) fn useful_ok() -> [u64; 4] {
    USEFUL_OK.get()
}

fn useful_kind(command: &Command) -> Option<usize> {
    match command {
        Command::SceneLoad(_) => Some(0),
        Command::EntitySpawn(_) => Some(1),
        Command::ComponentSet(_) => Some(2),
        Command::SimStep(_) => Some(3),
        _ => None,
    }
}

/// Target 16 — up to [`MAX_COMMANDS`] commands, one JSON object a line, on an engine in a scratch
/// project: never a panic, no system panic, and no file written, though the paths in them are
/// anyone's text. Whether any command answered `Ok`.
pub fn commands(data: &[u8]) -> bool {
    let mut done = false;
    commands_on(data, bare_engine, |_, answer| done |= answer.is_ok());
    done
}

/// [`commands`] on an engine of `make`; `seen` gets each command run and its answer.
pub(crate) fn commands_on(
    data: &[u8],
    make: EngineMaker,
    mut seen: impl FnMut(&Command, &Result<Dispatched, Diagnostic>),
) {
    let (root, written) = scratch();
    let mut engine = make(root.join("project"));
    let text = String::from_utf8_lossy(data);
    let decoded = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Command>(line).ok())
        .filter(|command| left_out(command).is_none())
        .take(MAX_COMMANDS);
    for mut command in decoded {
        if let Command::SimStep(SimStepParams { ticks, .. }) = &mut command {
            *ticks = (*ticks).min(MAX_TICKS);
        }
        let answer = run(&mut engine, command.clone());
        if let (Some(kind), Ok(_)) = (useful_kind(&command), &answer) {
            let mut counts = USEFUL_OK.get();
            counts[kind] += 1;
            USEFUL_OK.set(counts);
        }
        seen(&command, &answer);
    }
    assert!(
        tree(root) == *written,
        "a command changed the scratch folder"
    );
}

#[cfg(test)]
mod tests {
    use ludion_protocol::frame::FrameFormat;

    use super::*;

    /// Each seed of `target`, by name.
    fn seeds(target: &str) -> Vec<(String, Vec<u8>)> {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("corpus")
            .join(target);
        let mut seeds: Vec<_> = std::fs::read_dir(folder)
            .expect("the seeds")
            .map(|entry| {
                let path = entry.expect("a seed").path();
                let name = path
                    .file_name()
                    .expect("a name")
                    .to_string_lossy()
                    .into_owned();
                (name, std::fs::read(path).expect("a seed"))
            })
            .collect();
        seeds.sort();
        seeds
    }

    fn names(target: &str) -> Vec<String> {
        seeds(target).into_iter().map(|(name, _)| name).collect()
    }

    fn seed(target: &str, name: &str) -> Vec<u8> {
        std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("corpus")
                .join(target)
                .join(name),
        )
        .expect("a seed")
    }

    #[test]
    fn each_ktx2_seed_is_read_by_its_reader() {
        assert_eq!(
            names("ktx2_read"),
            ["desktop-srgb.ktx2", "ios-linear.ktx2", "probe.ktx2"]
        );
        for (name, target, color_space) in [
            ("desktop-srgb.ktx2", CookTarget::Desktop, ColorSpace::Srgb),
            ("ios-linear.ktx2", CookTarget::Ios, ColorSpace::Linear),
        ] {
            let image = read_ktx2(&seed("ktx2_read", name), target, color_space)
                .unwrap_or_else(|error| panic!("{name}: {error:?}"));
            assert_image_whole(&image);
            // 8×8, down to one texel.
            assert_eq!(image.levels.len(), 4, "{name}");
        }
        let cube = read_probe_cube(&seed("ktx2_read", "probe.ktx2"), PROBE_FACE, PROBE_LEVELS)
            .unwrap_or_else(|error| panic!("probe.ktx2: {error:?}"));
        assert_cube_whole(&cube);
    }

    #[test]
    fn each_frame_seed_decodes_by_its_encoding() {
        assert_eq!(names("viewer_frame"), ["lz4.bin", "qoi.bin", "raw.bin"]);
        for (name, format) in [
            ("qoi.bin", FrameFormat::Qoi),
            ("lz4.bin", FrameFormat::Lz4Rgba),
            ("raw.bin", FrameFormat::RawRgba),
        ] {
            let data = seed("viewer_frame", name);
            let (header, _) = FrameHeader::decode(&data).expect("a header");
            assert_eq!(header.format, format, "{name}");
            assert!(viewer_frame(&data), "{name}");
        }
    }

    #[test]
    fn each_ogg_and_cube_seed_is_taken() {
        for (name, data) in seeds("ogg_stream") {
            assert!(ogg_stream(&data), "{name} gives no samples");
        }
        for (name, data) in seeds("cube_lut") {
            assert!(cube_lut(&data), "{name}");
        }
    }

    /// The command lines that are refused on purpose: there is nothing for them to work on.
    const REFUSED: &[(&str, &str)] = &[(
        "mixed.jsonl",
        r#"{"method":"checkpoint.restore","params":{"name":"a"}}"#,
    )];

    #[test]
    fn each_command_seed_line_runs() {
        for (name, data) in seeds("commands") {
            let text = String::from_utf8(data.clone()).expect("text");
            let mut lines = Vec::new();
            for line in text.lines() {
                let command: Command = serde_json::from_str(line)
                    .unwrap_or_else(|error| panic!("{name}: {line}: {error}"));
                assert_eq!(left_out(&command), None, "{name}: {line}");
                lines.push(line);
            }
            let mut answers = Vec::new();
            commands_on(&data, bare_engine, |_, answer| {
                answers.push(answer.as_ref().err().map(|error| error.code.to_string()));
            });
            assert_eq!(answers.len(), lines.len(), "{name}");
            for (line, error) in lines.into_iter().zip(answers) {
                let refused = REFUSED.contains(&(name.as_str(), line));
                assert_eq!(error.is_some(), refused, "{name}: {line}: {error:?}");
            }
        }
    }
}
