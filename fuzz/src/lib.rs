//! Shared fuzz harness bodies — the property checks listed in [`TARGETS`], called by BOTH the coverage-guided
//! libFuzzer targets (`fuzz_targets/*.rs`, nightly + sanitizer) and the deterministic mutation
//! driver (`src/bin/mutation_driver.rs`, which runs on any toolchain when libFuzzer's sanitizer
//! runtime is unavailable — see the crate README / Plan/phase-9-hardening.md decision 3).
//!
//! Each function takes arbitrary bytes and encodes one invariant. A violation is a panic (an
//! `assert!`, an `unwrap`, an overflow, or a slice OOB inside the crate under test); the caller
//! decides how to react (libFuzzer aborts + saves the input; the driver `catch_unwind`s and
//! records it). The functions themselves never deliberately panic on well-formed rejection — a
//! `Diagnostic` is the designed outcome for bad input.

mod mutate;
mod readers;
mod saves;
#[cfg(test)]
mod shapes_seed;
#[cfg(test)]
mod short_run;

// The engine's own sources, private to their crates, compiled here as they ship.
#[path = "../../crates/ludion-window/src/frame.rs"]
#[allow(dead_code, reason = "only the decoder is fuzzed")]
mod frame;
#[path = "../../crates/ludion-audio/src/ogg_guard.rs"]
mod ogg_guard;
#[path = "../../crates/ludion-audio/src/ogg_stream.rs"]
#[allow(dead_code, reason = "only what the music feed calls is fuzzed")]
mod ogg_stream;

pub use mutate::Inputs;
pub use readers::{commands, cube_lut, ktx2_read, left_out, ogg_stream, viewer_frame};
pub use saves::{checkpoint_file, player_files, run_save};

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::sync::{Once, OnceLock};

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::time::FrameIndex;
use ludion_ecs::{Registry, World};
use ludion_engine::{Dispatched, Engine};
use ludion_import::{ExternalFiles, Import, ImportOptions, LodSpec};
use ludion_protocol::command::{EngineRestoreParams, SimStepParams};
use ludion_protocol::frame::FrameHeader;
use ludion_protocol::replay::ReplayReader;
use ludion_protocol::response::ResponseBody;
use ludion_protocol::{Command, Request};
use ludion_scene::{InstanceEntry, KINDS, KindCheck, PrefabDocument, Scene, SceneEntity};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

/// A harness: the name of its `fuzz_targets/` wrapper and corpus directory, and its entry point,
/// which says whether its reader took the input.
pub type Harness = (&'static str, fn(&[u8]) -> bool);

/// Every harness.
pub const TARGETS: &[Harness] = &[
    ("scene_parse", scene_parse),
    ("protocol_envelope", protocol_envelope),
    ("frame_header", frame_header),
    ("replay_reader", replay_reader),
    ("canonical_idempotence", canonical_idempotence),
    ("kind_roundtrip", kind_roundtrip),
    ("png_decode", png_decode),
    ("wav_decode", wav_decode),
    ("restore_snapshot", restore_snapshot),
    ("gltf_import", gltf_import),
    ("font_bake", font_bake),
    ("ogg_stream", ogg_stream),
    ("ktx2_read", ktx2_read),
    ("cube_lut", cube_lut),
    ("viewer_frame", viewer_frame),
    ("commands", commands),
    ("run_save", run_save),
    ("checkpoint_file", checkpoint_file),
    ("player_files", player_files),
];

/// Target 1 — the strict-subset YAML scene parser never panics on arbitrary input.
pub fn scene_parse(data: &[u8]) -> bool {
    let source = String::from_utf8_lossy(data);
    ludion_scene::parse(&source).is_ok()
}

/// Target 2 — the wire request envelope + `Command` JSON decoder never panics on arbitrary input.
pub fn protocol_envelope(data: &[u8]) -> bool {
    let text = String::from_utf8_lossy(data);
    Request::from_json(&text).is_ok()
}

/// Target 3 — the 36-byte LFR1 frame-header decoder never panics on arbitrary bytes.
pub fn frame_header(data: &[u8]) -> bool {
    FrameHeader::decode(data).is_ok()
}

/// Target 4 — the LRP1 replay reader never panics on corrupt input; drives header parse, full
/// record decode (every zstd body), and seeks across the frame range.
pub fn replay_reader(data: &[u8]) -> bool {
    let Ok(reader) = ReplayReader::new(data) else {
        return false;
    };
    let _ = reader.records();
    let _ = reader.seek(FrameIndex::new(0));
    let _ = reader.seek(FrameIndex::new(u64::MAX));
    true
}

/// A nested struct with one `f32`, behind a `$ref`.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct FzInner {
    v: f32,
}

/// Every `f32` schema position, an `f64` beside them, a string and a nested struct.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct FzFloats {
    single: f32,
    maybe: Option<f32>,
    triple: [f32; 3],
    by_name: BTreeMap<String, f32>,
    wide: f64,
    label: String,
    inner: FzInner,
}

/// Externally tagged: a unit variant and a struct variant carrying an `f32`.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
enum FzAction {
    Idle,
    Move { speed: f32, dir: String },
}

/// Internally tagged: one `f32` variant, one `f64` variant.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FzTagged {
    Gain { amount: f32 },
    Wide { amount: f64 },
}

/// A plain-string component.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
struct FzNote(String);

/// The registry the idempotence target emits with: real schemas, so the f32 rule is exercised.
fn fuzz_registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut registry = Registry::new();
        registry.register::<FzFloats>("FzFloats").unwrap();
        registry.register::<FzAction>("FzAction").unwrap();
        registry.register::<FzTagged>("FzTagged").unwrap();
        registry.register::<FzNote>("FzNote").unwrap();
        registry
    })
}

/// Whether `original` read back as `back` loses nothing: every non-float leaf is `==`, and two
/// floats agree by f64 bits, or `original` is f32-exact and both narrow to the same f32 (the
/// writer's f32 rule respells such a value as its shortest f32 decimal).
fn same_value(original: &Value, back: &Value) -> bool {
    match (original, back) {
        (Value::Number(a), Value::Number(b)) if a.is_f64() && b.is_f64() => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            #[allow(clippy::cast_possible_truncation, reason = "the narrowing is the test")]
            let (a32, b32) = (a as f32, b as f32);
            a.to_bits() == b.to_bits()
                || (f64::from(a32).to_bits() == a.to_bits() && a32.to_bits() == b32.to_bits())
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, a)| b.get(k).is_some_and(|b| same_value(a, b)))
        }
        _ => original == back,
    }
}

/// Like [`same_value`] but every float must match by f64 bits.
fn same_bits(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) if a.is_f64() && b.is_f64() => {
            a.as_f64().unwrap().to_bits() == b.as_f64().unwrap().to_bits()
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_bits(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, a)| b.get(k).is_some_and(|b| same_bits(a, b)))
        }
        _ => a == b,
    }
}

/// The value at its registered type's precision (`None` when it is not that type, or the name is
/// neither one of this harness's components nor a built-in one).
fn at_type(name: &str, value: &Value) -> Option<Value> {
    fn through<T: Serialize + DeserializeOwned>(value: &Value) -> Option<Value> {
        serde_json::to_value(serde_json::from_value::<T>(value.clone()).ok()?).ok()
    }
    match name {
        "FzFloats" => through::<FzFloats>(value),
        "FzAction" => through::<FzAction>(value),
        "FzTagged" => through::<FzTagged>(value),
        "FzNote" => through::<FzNote>(value),
        _ => {
            let component = builtin_registry().get(name)?;
            let mut world = World::new();
            let entity = world.spawn();
            component
                .deserialize_insert(value, &mut world, entity)
                .ok()?;
            component.serialize(&world, entity).ok()?
        }
    }
}

/// `back` holds the components of `original`: the same names, floats per [`same_value`], and, where
/// both values deserialize as the registered type, equal by f64 bits once passed through it — the
/// oracle that catches the f32 rule applied to an `f64` field. Compared by name: the writer orders
/// them by registry.
fn assert_components_preserved(original: &[(String, Value)], back: &[(String, Value)]) {
    fn by_name(components: &[(String, Value)]) -> Vec<&(String, Value)> {
        let mut components: Vec<_> = components.iter().collect();
        components.sort_by(|x, y| x.0.cmp(&y.0));
        components
    }
    assert_eq!(original.len(), back.len(), "component count changed");
    for ((name, va), (other, vb)) in by_name(original).into_iter().zip(by_name(back)) {
        assert_eq!(name, other, "component set changed");
        assert!(
            same_value(va, vb),
            "component `{name}` changed value: {va} became {vb}"
        );
        if let (Some(ta), Some(tb)) = (at_type(name, va), at_type(name, vb)) {
            assert!(
                same_bits(&ta, &tb),
                "component `{name}` changed value at its type: {ta} became {tb}"
            );
        }
    }
}

/// Equal, and spelled alike by `Debug`: `==` takes `-0.0` and `0.0` for one value.
fn assert_identical<T: PartialEq + Debug + ?Sized>(original: &T, back: &T, what: &str) {
    assert_eq!(original, back, "{what}");
    assert_eq!(format!("{original:?}"), format!("{back:?}"), "{what}");
}

/// Takes the structs apart by name, so that a new field stops the build here.
fn assert_entities_preserved(original: &[SceneEntity], back: &[SceneEntity]) {
    assert_eq!(original.len(), back.len(), "entity count changed");
    for (a, b) in original.iter().zip(back) {
        let SceneEntity {
            name,
            presentation,
            components,
            instance,
        } = a;
        assert_eq!(*name, b.name, "entity name changed");
        assert_eq!(*presentation, b.presentation, "presentation changed");
        assert_components_preserved(components, &b.components);
        assert_eq!(instance.is_some(), b.instance.is_some(), "instance changed");
        if let (Some(a), Some(b)) = (instance, &b.instance) {
            assert_instance_preserved(a, b);
        }
    }
}

fn assert_instance_preserved(original: &InstanceEntry, back: &InstanceEntry) {
    let InstanceEntry {
        prefab,
        presentation,
        transform,
        overrides,
        removed,
    } = original;
    assert_eq!(*prefab, back.prefab, "prefab path changed");
    assert_eq!(*presentation, back.presentation, "presentation changed");
    assert_identical(transform, &back.transform, "instance transform changed");
    assert!(
        overrides.keys().eq(back.overrides.keys()),
        "overridden parts changed: {overrides:?} became {:?}",
        back.overrides
    );
    for (part, components) in overrides {
        assert_components_preserved(components, &back.overrides[part]);
    }
    // The writer sorts the removed parts.
    let sorted = |paths: &[String]| {
        let mut paths = paths.to_vec();
        paths.sort();
        paths
    };
    assert_eq!(
        sorted(removed),
        sorted(&back.removed),
        "removed parts changed"
    );
}

fn assert_value_preserved(original: &Scene, back: &Scene) {
    let Scene {
        name,
        base,
        generated_from,
        seed,
        physics,
        nav,
        cover,
        render_layers,
        preload,
        entities,
    } = original;
    assert_eq!(*name, back.name, "scene name changed");
    assert_eq!(*base, back.base, "base changed");
    assert_eq!(
        *generated_from, back.generated_from,
        "generated_from changed"
    );
    assert_eq!(*seed, back.seed, "seed changed");
    assert_identical(physics, &back.physics, "physics changed");
    for (key, a, b) in [("nav", nav, &back.nav), ("cover", cover, &back.cover)] {
        let same = match (a, b) {
            // Their fields are `f64`, so no respelling is allowed.
            (Some(a), Some(b)) => same_bits(a, b),
            _ => a == b,
        };
        assert!(same, "`{key}` changed: {a:?} became {b:?}");
    }
    assert_eq!(*render_layers, back.render_layers, "render_layers changed");
    assert_eq!(*preload, back.preload, "preload changed");
    assert_entities_preserved(entities, &back.entities);
}

/// Target 5 — canonical-writer idempotence and value preservation: `emit(parse(emit(s))) ==
/// emit(s)`, canonical output always re-parses, and re-parsing it loses no value (an `f32` field is
/// respelled shorter but reads back as the same `f32`). A violation panics (asserts), which is the
/// finding.
pub fn canonical_idempotence(data: &[u8]) -> bool {
    let source = String::from_utf8_lossy(data);
    let Ok(scene) = ludion_scene::parse(&source) else {
        return false;
    };
    let registry = fuzz_registry();
    let once = ludion_scene::emit(&scene, registry);
    let reparsed =
        ludion_scene::parse(&once).expect("canonical emitter produced text that does not re-parse");
    let twice = ludion_scene::emit(&reparsed, registry);
    assert_eq!(once, twice, "canonical emit is not idempotent");
    assert_value_preserved(&scene, &reparsed);
    true
}

/// `KINDS` rows a `Here` checker validates but that have no canonical emitter (`character` and
/// `sculpt` are retired kinds whose checkers only report why).
const CHECK_ONLY: &[&str] = &["voxel-ops", "character", "sculpt"];

/// Checks `source` as `kind`; a document that passes must emit canonical text that re-checks as
/// the same document and re-emits byte-identical. Returns whether `source` passed.
fn canonical<D: PartialEq + Debug>(
    kind: &str,
    source: &str,
    check: impl Fn(&str) -> Result<D, Vec<Diagnostic>>,
    emit: impl Fn(&D) -> String,
) -> bool {
    canonical_by(kind, source, check, emit, |doc, again| {
        assert_identical(
            doc,
            again,
            &format!("canonical `{kind}` output is another document"),
        );
    })
}

/// [`canonical`] with its own comparison, for a kind whose writer is allowed to change something.
fn canonical_by<D>(
    kind: &str,
    source: &str,
    check: impl Fn(&str) -> Result<D, Vec<Diagnostic>>,
    emit: impl Fn(&D) -> String,
    preserved: impl FnOnce(&D, &D),
) -> bool {
    let Ok(doc) = check(source) else {
        return false;
    };
    let once = emit(&doc);
    let again = check(&once).unwrap_or_else(|errors| {
        panic!("canonical `{kind}` output fails its own check: {errors:?}\n{once}")
    });
    assert_eq!(
        once,
        emit(&again),
        "canonical `{kind}` emit is not idempotent"
    );
    preserved(&doc, &again);
    true
}

/// The registry the importer checks its prefabs with.
fn builtin_registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(ludion_components::builtin_registry)
}

fn assert_prefab_preserved(original: &PrefabDocument, back: &PrefabDocument) {
    let PrefabDocument {
        name,
        generated_from,
        clips,
        masks,
        blends,
        entities,
    } = original;
    assert_eq!(*name, back.name, "prefab name changed");
    assert_eq!(
        *generated_from, back.generated_from,
        "generated_from changed"
    );
    assert_identical(clips, &back.clips, "clips changed");
    assert_identical(masks, &back.masks, "masks changed");
    assert_identical(blends, &back.blends, "blends changed");
    assert_entities_preserved(entities, &back.entities);
}

/// Runs the round trip for `kind` and says whether `source` passed its check; `None` when the kind
/// has no arm, so an empty `source` doubles as the coverage probe.
fn round_trip(kind: &str, source: &str) -> Option<bool> {
    use ludion_scene as s;
    Some(match kind {
        "mesh" => canonical(kind, source, s::check_mesh, s::emit_mesh),
        "mesh-edit" => canonical(kind, source, s::check_mesh_edit, s::emit_mesh_edit),
        "voxel" => canonical(kind, source, s::check_voxel, s::emit_voxel),
        "assembly" => canonical(kind, source, s::check_assembly, s::emit_assembly),
        "part" => canonical(kind, source, s::check_part, s::emit_part),
        "prefab" => canonical_by(
            kind,
            source,
            |source| s::check_prefab(source, builtin_registry()),
            |doc| s::emit_prefab(doc, builtin_registry()),
            assert_prefab_preserved,
        ),
        "path" => canonical(kind, source, s::check_path, s::emit_path),
        "patrol" => canonical(kind, source, s::check_patrol, s::emit_patrol),
        "animation" => canonical(kind, source, s::check_animation, s::emit_animation),
        "sprite" => canonical(kind, source, s::check_sprite, s::emit_sprite),
        "palette" => canonical(kind, source, s::check_palette, s::emit_palette),
        "atlas" => canonical(kind, source, s::check_atlas, s::emit_atlas),
        "atlas-source" => canonical(kind, source, s::check_atlas_source, s::emit_atlas_source),
        "font" => canonical(kind, source, s::check_font, s::emit_font),
        "font-source" => canonical_by(
            kind,
            source,
            s::check_font_source,
            s::emit_font_source,
            |doc, again| {
                // The writer sorts the named ranges by keyword and drops repeats.
                let mut doc = doc.clone();
                doc.charset.ranges.sort_by_key(|range| range.keyword());
                doc.charset.ranges.dedup();
                assert_identical(
                    &doc,
                    again,
                    "canonical `font-source` output is another document",
                );
            },
        ),
        "fonts" => canonical(kind, source, s::check_fonts, s::emit_fonts),
        "generation" => canonical(kind, source, s::check_generation, s::emit_generation),
        "origin" => canonical(
            kind,
            source,
            s::check_origin_document,
            s::emit_origin_document,
        ),
        "paired" => canonical_by(
            kind,
            source,
            s::check_paired,
            s::emit_paired,
            |doc, again| {
                // The writer sorts the roles by name and the offsets by role.
                let mut doc = doc.clone();
                doc.roles.sort_by(|a, b| a.name.cmp(&b.name));
                doc.align.offsets.sort_by(|a, b| a.role.cmp(&b.role));
                assert_identical(&doc, again, "canonical `paired` output is another document");
            },
        ),
        _ => return None,
    })
}

/// `KINDS` rows checked `Here` with neither a [`round_trip`] arm nor a [`CHECK_ONLY`] entry.
fn uncovered_kinds() -> Vec<&'static str> {
    KINDS
        .iter()
        .filter(|entry| matches!(entry.check, KindCheck::Here(_)))
        .map(|entry| entry.name)
        .filter(|name| !CHECK_ONLY.contains(name) && round_trip(name, "").is_none())
        .collect()
}

fn assert_kinds_covered() {
    let missing = uncovered_kinds();
    assert!(
        missing.is_empty(),
        "KINDS rows {missing:?} have no arm in fuzz `round_trip` (fuzz/src/lib.rs) and are not in \
         CHECK_ONLY: add an arm and a seed in fuzz/corpus/kind_roundtrip/"
    );
}

static KINDS_COVERED: Once = Once::new();

/// Target 6 — every `KINDS` document checker never panics, and each canonical emitter's output
/// re-checks and re-emits byte-identical. A `Here` row with neither an emitter arm nor a
/// `CHECK_ONLY` entry panics on the first input, so a kind added to the table cannot go unfuzzed.
pub fn kind_roundtrip(data: &[u8]) -> bool {
    KINDS_COVERED.call_once(assert_kinds_covered);
    let source = String::from_utf8_lossy(data);
    let Some(kind) = ludion_scene::peek_kind(&source) else {
        return false;
    };
    let Some(entry) = ludion_scene::kind_entry(&kind) else {
        return false;
    };
    let KindCheck::Here(check) = entry.check else {
        return false;
    };
    let checked = check(&source).is_ok();
    round_trip(entry.name, &source);
    checked
}

/// Target 7 — the PNG decoder never panics on arbitrary bytes, and a decoded image is exactly
/// `width × height` RGBA8 pixels.
pub fn png_decode(data: &[u8]) -> bool {
    let Ok((width, height, pixels)) = ludion_assets::decode_png(data, "fuzz") else {
        return false;
    };
    assert_eq!(pixels.len(), width as usize * height as usize * 4);
    true
}

/// Target 8 — the WAV decoder never panics on arbitrary bytes.
pub fn wav_decode(data: &[u8]) -> bool {
    ludion_assets::decode_wav(data, "fuzz").is_ok()
}

/// What builds an engine for a target, at a project root. The targets take [`bare_engine`].
type EngineMaker = fn(PathBuf) -> Engine;

fn bare_engine(root: PathBuf) -> Engine {
    Engine::with_project_root(root)
}

/// Executes `command`. A system that panicked is a fault of the engine, never a refusal of the
/// input, so it panics here.
fn run(engine: &mut Engine, command: Command) -> Result<Dispatched, Diagnostic> {
    let answer = engine.execute(command);
    if let Err(error) = &answer {
        assert!(
            error.code != code::SYSTEM_PANICKED,
            "a system panicked: {error:?}"
        );
    }
    if let Some(panicked) = engine.take_system_panic() {
        panic!("a system panicked: {panicked:?}");
    }
    answer
}

/// Target 9 — `engine.restore` never panics on a hostile snapshot, and a state it accepts is
/// captured whole: a second engine restored from the capture has the same `WorldHash` and captures
/// the same snapshot, then and ten ticks later. No system panics on either. The engines root at
/// [`restore_root`], so no path in the snapshot resolves into the checkout.
pub fn restore_snapshot(data: &[u8]) -> bool {
    serde_json::from_slice::<Value>(data)
        .is_ok_and(|snapshot| restored_twice(snapshot, bare_engine).is_some())
}

/// The mesh the `shapes.json` seed stands on.
const GROUND_MESH: &[u8] = include_bytes!("../fixtures/ground.mesh.yaml");

/// The folder [`restore_snapshot`] roots its engines at. It holds [`GROUND_MESH`] and nothing
/// else: the first tick after a restore reads a collider's mesh again, and drops the body when the
/// file is missing.
fn restore_root() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let root = std::env::temp_dir().join("ludion-fuzz-restore");
        let mesh = root.join("ground.mesh.yaml");
        if !std::fs::read(&mesh).is_ok_and(|held| held == GROUND_MESH) {
            std::fs::create_dir_all(&root).expect("the restore folder");
            // Several fuzz processes start at once: each writes its own file and renames it whole.
            let own = root.join(format!("ground.{}.tmp", std::process::id()));
            std::fs::write(&own, GROUND_MESH).expect("the mesh file");
            std::fs::rename(&own, &mesh).expect("the mesh file in place");
        }
        root
    })
    .clone()
}

/// [`restore_snapshot`] on a parsed document: `None` when it is refused, else whether the hash and
/// the ten ticks succeeded. Both engines failing alike is equal, and no violation, unless a system
/// panicked.
fn restored_twice(snapshot: Value, make: EngineMaker) -> Option<bool> {
    let engine = || make(restore_root());
    let restore = |engine: &mut Engine, snapshot| {
        run(
            engine,
            Command::EngineRestore(EngineRestoreParams { snapshot }),
        )
    };
    let capture = |engine: &mut Engine| {
        let captured =
            run(engine, Command::EngineSnapshot).expect("a restored state snapshots again");
        let ResponseBody::Snapshot { snapshot } = captured.body else {
            panic!("engine.snapshot answered {:?}", captured.body);
        };
        snapshot
    };
    let mut first = engine();
    restore(&mut first, snapshot).ok()?;
    let snapshot = capture(&mut first);
    let mut second = engine();
    if let Err(error) = restore(&mut second, snapshot.clone()) {
        panic!("the snapshot of a restored state is refused: {error:?}");
    }
    let captured_alike = |a: &Value, b: &Value, when: &str| {
        assert!(same_bits(a, b), "captures differ {when}:\n{a}\n{b}");
    };
    captured_alike(&snapshot, &capture(&mut second), "after the restore");
    let hash = |engine: &mut Engine| run(engine, Command::SimHash).map(|done| done.body);
    let hashed = hash(&mut first);
    assert_eq!(
        format!("{hashed:?}"),
        format!("{:?}", hash(&mut second)),
        "restored hashes differ"
    );
    // A frame the restore accepted must also survive a step.
    let step = |engine: &mut Engine| {
        let step = Command::SimStep(SimStepParams {
            ticks: 10,
            hash: true,
        });
        run(engine, step).map(|done| done.body)
    };
    let stepped = step(&mut first);
    assert_eq!(
        format!("{stepped:?}"),
        format!("{:?}", step(&mut second)),
        "hashes differ after ten ticks"
    );
    if stepped.is_ok() {
        captured_alike(
            &capture(&mut first),
            &capture(&mut second),
            "after ten ticks",
        );
    }
    Some(hashed.is_ok() && stepped.is_ok())
}

/// Target 10 — the glTF/GLB importer never panics on arbitrary bytes, without levels and with
/// generated ones, and no level is empty unless its base is. External files are refused, so the
/// fuzzer never reads the filesystem.
pub fn gltf_import(data: &[u8]) -> bool {
    let plain = ImportOptions::lossy(false);
    let taken = ludion_import::import(data, ExternalFiles::Refused, &plain).is_ok();
    let levelled = ImportOptions {
        lods: [(0.25, 0.5), (0.1, 0.05)]
            .map(|(screen_size, ratio)| LodSpec {
                screen_size,
                ratio: Some(ratio),
            })
            .to_vec(),
        ..plain
    };
    if let Ok(import) = ludion_import::import(data, ExternalFiles::Refused, &levelled) {
        assert_levels_draw(&import);
    }
    taken
}

fn assert_levels_draw(import: &Import) {
    for base in &import.meshes {
        for level in &base.doc.lods {
            let path = Path::new(&base.rel_path).with_file_name(&level.mesh);
            let mesh = import
                .meshes
                .iter()
                .find(|mesh| Path::new(&mesh.rel_path) == path)
                .unwrap_or_else(|| panic!("level `{}` is not written", level.mesh));
            assert!(
                !mesh.doc.indices.is_empty() || base.doc.indices.is_empty(),
                "level `{}` draws nothing",
                level.mesh
            );
        }
    }
}

/// Target 11 — the font bake never panics on arbitrary face bytes, as an SDF face and as a bitmap
/// one; an `Err` is the designed outcome for a bad face.
pub fn font_bake(data: &[u8]) -> bool {
    use ludion_scene::{CharsetRange, FontCharset, FontMode, FontSourceDocument};

    let source = |mode, em_px, spread_px| FontSourceDocument {
        name: None,
        file: String::new(),
        mode,
        em_px,
        spread_px,
        line_height: None,
        charset: FontCharset {
            ranges: vec![CharsetRange::Ascii],
            chars: String::new(),
        },
    };
    let sdf = ludion_font::bake::bake(&source(FontMode::Sdf, 16, Some(2)), data, "f.yaml", "f");
    let bitmap = ludion_font::bake::bake(&source(FontMode::Bitmap, 8, None), data, "f.yaml", "f");
    sdf.is_ok() || bitmap.is_ok()
}

#[cfg(test)]
mod tests {
    /// Runs with the unit tests, so a new kind without an arm fails there and not in the nightly run.
    #[test]
    fn every_checked_kind_has_a_round_trip_arm() {
        super::assert_kinds_covered();
    }

    /// A kind whose seeds are all rejected is fuzzed only up to its checker's first error.
    #[test]
    fn every_kind_accepts_one_of_its_seeds() {
        let seeds = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/kind_roundtrip");
        let mut accepted = std::collections::BTreeSet::new();
        for entry in std::fs::read_dir(seeds).unwrap() {
            let source = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            let kind = ludion_scene::peek_kind(&source).expect("a seed names its kind");
            if super::round_trip(&kind, &source) == Some(true) {
                accepted.insert(kind);
            }
        }
        let without: Vec<_> = super::KINDS
            .iter()
            .filter(|entry| matches!(entry.check, super::KindCheck::Here(_)))
            .map(|entry| entry.name)
            .filter(|name| !super::CHECK_ONLY.contains(name) && !accepted.contains(*name))
            .collect();
        assert!(without.is_empty(), "no seed passes for {without:?}");
    }

    #[test]
    fn the_seed_of_a_removed_sculpt_is_refused() {
        let source = include_str!("../corpus/kind_roundtrip/sculpt.yaml");
        let errors = ludion_scene::sculpt_kind_removed();
        assert_eq!(errors[0].code.as_str(), "L1248");
        let entry = ludion_scene::kind_entry("sculpt").expect("the retired row");
        let super::KindCheck::Here(check) = entry.check else {
            panic!("checked here");
        };
        assert_eq!(check(source), Err(errors));
        assert!(!super::kind_roundtrip(source.as_bytes()));
    }

    #[test]
    fn a_dropped_render_layer_is_a_lost_value() {
        let original =
            ludion_scene::parse("format: 1\nrender_layers:\n  - name: radar\nentities: []\n")
                .expect("the scene parses");
        let mut back = original.clone();
        back.render_layers.clear();
        let noticed = std::panic::catch_unwind(|| super::assert_value_preserved(&original, &back));
        assert!(
            noticed.is_err(),
            "a writer that drops `render_layers` passes"
        );
    }

    /// An `f32`-exact value that an `f64` field gets back respelled by the `f32` rule.
    const WIDE: f64 = 0.100_000_001_490_116_12;

    #[test]
    fn an_f64_respelled_as_an_f32_is_a_lost_value() {
        let scene = |block: &str| {
            let text = format!("format: 1\n{block}entities: []\n");
            ludion_scene::parse(&text).expect("the scene parses")
        };
        for key in ["nav", "cover"] {
            let original = scene(&format!("{key}:\n  radius: {WIDE}\n"));
            let back = scene(&format!("{key}:\n  radius: 0.1\n"));
            let noticed =
                std::panic::catch_unwind(|| super::assert_value_preserved(&original, &back));
            assert!(noticed.is_err(), "a writer that rounds `{key}` passes");
        }
        let clock = |ticks: f64| {
            let value = serde_json::json!({ "started": 0, "frame": 0, "ticks": ticks });
            let animation = serde_json::json!({ "clip": "idle", "anchor": value });
            [("Animation".to_string(), animation)]
        };
        let noticed = std::panic::catch_unwind(|| {
            super::assert_components_preserved(&clock(WIDE), &clock(0.1))
        });
        assert!(
            noticed.is_err(),
            "a writer that rounds `anchor.ticks` passes"
        );
    }

    /// Each package of a lock file with its versions.
    fn locked(path: &str) -> std::collections::BTreeMap<String, Vec<String>> {
        let text =
            std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path))
                .expect("a lock file");
        let mut packages = std::collections::BTreeMap::<_, Vec<_>>::new();
        let mut name = None;
        for line in text.lines() {
            let quoted = |key: &str| {
                let value = line.strip_prefix(key)?.strip_prefix(" = \"")?;
                value.strip_suffix('"').map(str::to_string)
            };
            if let Some(found) = quoted("name") {
                name = Some(found);
            } else if let (Some(version), Some(name)) = (quoted("version"), name.take()) {
                packages.entry(name).or_default().push(version);
            }
        }
        packages
    }

    /// The version of `shipped` that `version` can be updated to: one of the same major number, below
    /// 1.0 of the same minor number too, and below 0.1 the same patch.
    fn same_series<'a>(version: &str, shipped: &'a [String]) -> Option<&'a String> {
        /// The numbers up to the first that is not zero.
        fn series(version: &str) -> Vec<&str> {
            let mut series = Vec::new();
            for number in version.split('.') {
                series.push(number);
                if number != "0" {
                    break;
                }
            }
            series
        }
        shipped.iter().find(|to| series(to) == series(version))
    }

    #[test]
    fn an_update_stays_in_its_series() {
        let update = |version: &str, shipped: &[&str]| {
            let shipped: Vec<String> = shipped.iter().map(ToString::to_string).collect();
            same_series(version, &shipped).cloned()
        };
        assert_eq!(update("0.17.0", &["0.16.1"]), None);
        assert_eq!(
            update("0.17.0", &["0.16.1", "0.17.2"]).as_deref(),
            Some("0.17.2")
        );
        assert_eq!(update("1.12.2", &["1.12.0"]).as_deref(), Some("1.12.0"));
        assert_eq!(update("0.0.3", &["0.0.4"]), None);
        assert_eq!(update("0.0.3", &["0.0.3"]).as_deref(), Some("0.0.3"));
    }

    /// The readers fuzzed here have to be the ones the engine ships.
    #[test]
    fn a_shared_package_has_a_version_the_root_lock_has() {
        let root = locked("../Cargo.lock");
        let mut drifted = Vec::new();
        for (name, versions) in locked("Cargo.lock") {
            let Some(shipped) = root.get(&name) else {
                continue;
            };
            for version in versions.iter().filter(|version| !shipped.contains(version)) {
                drifted.push(match same_series(version, shipped) {
                    Some(to) => format!(
                        "cargo update --manifest-path fuzz/Cargo.toml -p {name}@{version} --precise {to}"
                    ),
                    None => format!(
                        "{name} {version}: Cargo.lock has only {}, another series, which `cargo \
                         update` cannot reach; change the requirement in fuzz/Cargo.toml or in the \
                         manifest that asks for it",
                        shipped.join(" and ")
                    ),
                });
            }
        }
        assert!(
            drifted.is_empty(),
            "fuzz/Cargo.lock has drifted from Cargo.lock. Run these one at a time, and this test again \
             if one no longer matches (an update can move its dependencies):\n{}",
            drifted.join("\n")
        );
    }

    /// One entity with `components`, and nothing else to refuse.
    fn snapshot_of(components: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "format": 1,
            "engine_version": "0.1.0",
            "frame": 0,
            "run_state": { "state": "running" },
            "speed": 1.0,
            "seed": 0,
            "rng": { "state": 1, "increment": 1 },
            "entities": [{ "index": 0, "generation": 0, "components": components }],
        })
    }

    fn scaled(z: f64) -> serde_json::Value {
        snapshot_of(serde_json::json!({ "Transform": {
            "translation": [0, 0, 0], "rotation": [0, 0, 0], "scale": [1.0, 1.0, z]
        } }))
    }

    #[test]
    fn a_large_number_in_an_f64_field_restores_and_runs() {
        let wide = snapshot_of(serde_json::json!({ "Animation": {
            "clip": "idle", "anchor": { "started": 0, "frame": 0, "ticks": 1e308 }
        } }));
        let ran = super::restored_twice(wide, super::bare_engine);
        assert_eq!(ran, Some(true));
    }

    fn panicking_engine(root: std::path::PathBuf) -> ludion_engine::Engine {
        fn panics(_: &mut ludion_ecs::World, _: &ludion_ecs::SystemCtx) {
            panic!("this system always panics");
        }
        ludion_engine::Engine::builder()
            .project_root(root)
            .system("panics", panics)
            .build()
            .expect("an engine with one system")
    }

    /// The message of the panic `body` ends in.
    fn panic_of(body: impl FnOnce()) -> String {
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body))
            .expect_err("a system that panics passes");
        panic.downcast_ref::<String>().cloned().unwrap_or_default()
    }

    #[test]
    fn a_panicking_system_fails_the_restore_target() {
        let snapshot = serde_json::from_slice(&seed("restore_snapshot/clean.json")).unwrap();
        let message = panic_of(|| {
            super::restored_twice(snapshot, panicking_engine);
        });
        assert!(message.contains("a system panicked"), "{message}");
    }

    #[test]
    fn a_panicking_system_fails_the_commands_target() {
        let message = panic_of(|| {
            let step = br#"{"method":"sim.step","params":{"ticks":1}}"#;
            crate::readers::commands_on(step, panicking_engine, |_, _| {});
        });
        assert!(message.contains("a system panicked"), "{message}");
    }

    /// A seed listed as refused gets no structured change, so the list must be right.
    #[test]
    fn the_refused_gltf_seeds_are_those_listed() {
        let options = ludion_import::ImportOptions::lossy(false);
        let seeds = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/gltf_import");
        for entry in std::fs::read_dir(seeds).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let data = std::fs::read(&path).unwrap();
            let refused =
                ludion_import::import(&data, ludion_import::ExternalFiles::Refused, &options)
                    .is_err();
            let listed = super::mutate::REFUSED_SEEDS.contains(&name.as_str());
            assert_eq!(refused, listed, "{name}");
        }
    }

    fn seed(path: &str) -> Vec<u8> {
        std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("corpus")
                .join(path),
        )
        .unwrap()
    }

    /// A seed that went stale would leave its target with nothing to check.
    #[test]
    fn every_snapshot_seed_restores_and_runs() {
        let seeds =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/restore_snapshot");
        for entry in std::fs::read_dir(seeds).unwrap() {
            let path = entry.unwrap().path();
            let snapshot = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let ran = super::restored_twice(snapshot, super::bare_engine);
            assert_eq!(ran, Some(true), "{path:?}");
        }
    }

    #[test]
    fn a_number_above_the_f32_range_is_refused_or_captured() {
        super::restored_twice(scaled(1e308), super::bare_engine);
    }

    #[test]
    fn the_seed_with_every_scene_key_parses_and_is_preserved() {
        let source = seed("canonical_idempotence/every-key.yaml");
        let scene = ludion_scene::parse(&String::from_utf8(source.clone()).unwrap())
            .expect("the seed parses");
        assert!(
            scene
                .entities
                .iter()
                .any(|entity| entity.instance.is_some())
        );
        super::canonical_idempotence(&source);
    }

    #[test]
    fn the_animated_and_skinned_seeds_import_with_levels() {
        use ludion_import::{ExternalFiles, ImportOptions, LodSpec};
        for name in ["node-clips.gltf", "skinned-triangle.gltf"] {
            let options = ImportOptions {
                lods: vec![LodSpec {
                    screen_size: 0.25,
                    ratio: Some(0.5),
                }],
                ..ImportOptions::lossy(false)
            };
            let data = seed(&format!("gltf_import/{name}"));
            let import = ludion_import::import(&data, ExternalFiles::Refused, &options)
                .unwrap_or_else(|errors| panic!("{name}: {errors:?}"));
            assert!(
                import.meshes.iter().any(|mesh| !mesh.doc.lods.is_empty()),
                "{name} has no level"
            );
            super::assert_levels_draw(&import);
        }
    }
}
