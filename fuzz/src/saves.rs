//! Targets 17 to 19: the files the engine writes for a player, read back damaged. The readers are
//! private, so each input is planted in a scratch project and met the way a game meets it: an engine
//! boots on the folder, loads the file and writes over it. Not reached: a file that cannot be read
//! (locked), and a `suspend.json.resuming` an earlier run left.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use ludion_components::Transform;
use ludion_core::codes::code;
use ludion_core::rng::DeterministicRng;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{
    Bus, CheckpointConfig, Checkpoints, Engine, EngineBuilder, Profile, ProfileMigrationEntry,
    RefusalKind, RestoreOutcome, ResumeOutcome, RunSave, Settings, SettingsView,
};
use ludion_protocol::Command;
use ludion_protocol::command::EngineRestoreParams;
use ludion_protocol::hash::WireHash;
use ludion_protocol::response::ResponseBody;
use ludion_sim::Actions;
use ludion_sim::actions::BindingDoc;
use ludion_sim::input::Key;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::readers::tree;
use crate::run;

/// The game's state that a saved world has to bring back: the RNG feeds `sum`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Default)]
struct Tally {
    ticks: u64,
    sum: u64,
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Debug, PartialEq)]
struct Save {
    runs: u32,
    name: String,
    scale: f32,
    unlocked: Vec<String>,
    best: BTreeMap<String, u32>,
    nested: Nested,
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Debug, PartialEq)]
#[serde(default)]
struct Nested {
    depth: u32,
    label: String,
}

const SCENE: &str = "format: 1\nname: hub\nseed: 5\nentities:\n  - name: walker\n    components:\n      Tally:\n        ticks: 0\n        sum: 0\n      Transform:\n        translation:\n          - 1.0\n          - 2.0\n          - 3.0\n  - name: rock\n    components:\n      Transform:\n        translation:\n          - -4.0\n          - 0.5\n          - 0.0\n";

const ACTIONS: &str = "format: 1\nkind: input-actions\nactions:\n  scan:\n    kind: button\n    bindings:\n      - key: M\n      - pad: right_shoulder\n  jump:\n    kind: button\n    bindings:\n      - key: Space\n";

fn walk(world: &mut World, _ctx: &SystemCtx) {
    let roll = world
        .resource_mut::<DeterministicRng>()
        .map_or(0, DeterministicRng::next_u32);
    for (tally, transform) in world.query::<(&mut Tally, &mut Transform)>() {
        tally.ticks = tally.ticks.wrapping_add(1);
        tally.sum = tally.sum.wrapping_add(u64::from(roll));
        transform.translation[0] += 0.25;
    }
}

/// The game, without physics: the checks here compare a loaded world with the saved one as JSON,
/// and a `Collider` number the mutator changed comes back spelled as the `f32` it loads as.
fn game(root: &Path) -> EngineBuilder {
    Engine::builder()
        .components(|registry| registry.register::<Tally>("Tally"))
        .system("walk", walk)
        .project_root(root)
}

fn boot(builder: EngineBuilder) -> Engine {
    let mut engine = builder.build().expect("the game boots");
    engine.load_inline_scene(SCENE).expect("the scene loads");
    engine
}

fn with_run_save(root: &Path) -> EngineBuilder {
    game(root).run_save()
}

fn with_checkpoints(root: &Path) -> EngineBuilder {
    game(root).checkpoints(CheckpointConfig::default())
}

fn suspending(root: &Path) -> Engine {
    boot(with_run_save(root).persist_profile())
}

fn checkpointing(root: &Path) -> Engine {
    boot(with_checkpoints(root).persist_profile())
}

fn playing(root: &Path) -> Engine {
    boot(
        game(root)
            .profile::<Save>()
            .input_actions()
            .doc_text("input/actions.yaml", ACTIONS)
            .persist_profile()
            .persist_settings()
            .persist_input_bindings(),
    )
}

/// One frame of the live loop, where the engine drains a game's requests.
fn frame(engine: &mut Engine) {
    engine.advance_live();
    if let Some(panicked) = engine.take_system_panic() {
        panic!("a system panicked: {panicked:?}");
    }
}

fn resource<T: 'static>(engine: &mut Engine) -> &mut T {
    engine
        .world_mut()
        .resource_mut::<T>()
        .expect("the builder installs it")
}

const PLANTED: &str = "planted";

/// A project folder of one input, with a file beside the project and one in it.
struct Scratch {
    folder: PathBuf,
    root: PathBuf,
}

impl Scratch {
    fn new(target: &str) -> Scratch {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let binary = std::env::current_exe().expect("this binary");
        let name = format!(
            "{target}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let folder = binary.parent().expect("its folder").join("fuzz-saves");
        let folder = folder.join(name);
        // A run that failed leaves its folder, and a later process may get its number.
        let _ = std::fs::remove_dir_all(&folder);
        let root = folder.join("project");
        std::fs::create_dir_all(root.join("save/checkpoints")).expect("the scratch project");
        for planted in [folder.join("beside.txt"), root.join("planted.txt")] {
            std::fs::write(planted, PLANTED).expect("a planted file");
        }
        Scratch { folder, root }
    }

    fn plant(&self, rel: &str, bytes: &[u8]) {
        std::fs::write(self.root.join(rel), bytes).expect("the damaged file");
    }

    fn saves(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        tree(&self.root.join("save"))
    }

    /// The player's bytes are still in a file of the save folder, whatever its name.
    fn assert_kept(&self, bytes: &[u8]) {
        let saves = self.saves();
        assert!(
            saves.values().any(|held| held == bytes),
            "the player's file is lost: the save folder holds only {:?}",
            saves.keys().collect::<Vec<_>>()
        );
    }

    /// The file a write left under `rel`: there, and not the planted one.
    fn written(&self, rel: &str, planted: &[u8]) -> Vec<u8> {
        let written = std::fs::read(self.root.join(rel))
            .unwrap_or_else(|error| panic!("nothing was written to {rel}: {error}"));
        assert!(written != planted, "{rel} was not written over");
        written
    }

    /// Nothing outside the save folder changed; then removes the folder.
    fn finish(self) {
        let save = self.root.join("save");
        let mut outside = tree(&self.folder);
        outside.retain(|path, _| !path.starts_with(&save));
        let planted = [
            self.folder.join("beside.txt"),
            self.root.join("planted.txt"),
        ]
        .map(|path| (path, PLANTED.as_bytes().to_vec()));
        assert_eq!(outside, BTreeMap::from(planted), "outside the save folder");
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// FNV-1a: what an input chooses for itself, the same on every machine and in every driver.
fn choice(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// One input in eight goes in as it is; the others are repaired first.
fn repairs(data: &[u8]) -> bool {
    !(choice(data) >> 8).is_multiple_of(8)
}

/// One repaired input in four says another build of the game wrote it.
fn other_game_build(data: &[u8]) -> bool {
    (choice(data) >> 24).is_multiple_of(4)
}

/// The build stamp this binary writes.
fn running_build() -> &'static Value {
    static BUILD: OnceLock<Value> = OnceLock::new();
    BUILD.get_or_init(|| {
        let scratch = Scratch::new("stamp");
        let mut engine = suspending(&scratch.root);
        resource::<RunSave>(&mut engine).suspend();
        frame(&mut engine);
        let file = std::fs::read(scratch.root.join("save/suspend.json")).expect("a suspended run");
        let mut file: Value = serde_json::from_slice(&file).expect("its envelope");
        scratch.finish();
        file["build"].take()
    })
}

/// `data` with the running build's stamp and without its checksums, or `data` when it is no object.
fn repaired_envelope(data: &[u8]) -> Vec<u8> {
    let Ok(Value::Object(mut envelope)) = serde_json::from_slice(data) else {
        return data.to_vec();
    };
    envelope.insert("build".to_string(), running_build().clone());
    envelope.remove("body_hash");
    envelope.remove("head_hash");
    serde_json::to_vec(&envelope).expect("JSON writes")
}

/// What [`repaired_envelope`] gives, under the stamp of another game build of this engine.
fn other_build_envelope(data: &[u8]) -> Vec<u8> {
    let repaired = repaired_envelope(data);
    let Ok(Value::Object(mut envelope)) = serde_json::from_slice(&repaired) else {
        return repaired;
    };
    let schema = WireHash::of_bytes(b"another game build").to_string();
    envelope["build"]["game_schema"] = json!(schema);
    serde_json::to_vec(&envelope).expect("JSON writes")
}

/// Whether the envelope states a checksum that its saved world, under `body`, does not have.
fn body_hash_is_wrong(data: &[u8], body: &str) -> bool {
    let Ok(fields) = serde_json::from_slice::<BTreeMap<String, &RawValue>>(data) else {
        return false;
    };
    let claimed = fields
        .get("body_hash")
        .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok());
    let (Some(claimed), Some(saved)) = (claimed, fields.get(body)) else {
        return false;
    };
    WireHash::parse(&claimed) != Some(WireHash::of_bytes(saved.get().as_bytes()))
}

/// The envelope a write left: of this format and build, with the checksum of its saved world.
fn assert_envelope(written: &[u8], body: &str) {
    let file: Value = serde_json::from_slice(written).expect("a written envelope parses");
    assert_eq!(file["format"], 1, "the written format");
    assert_eq!(&file["build"], running_build(), "the written build");
    assert!(file["body_hash"].is_string(), "no checksum was written");
    assert!(
        !body_hash_is_wrong(written, body),
        "a wrong checksum was written"
    );
}

/// The entities of a snapshot by id, each value as its component holds it: a `Transform` is `f32`,
/// and an axis list it leaves out is the default.
fn entities(snapshot: &Value) -> Vec<((u64, u64), Value)> {
    let all = snapshot["entities"].as_array().into_iter().flatten();
    let mut entities: Vec<_> = all
        .map(|entity| {
            let id = |key: &str| entity[key].as_u64().unwrap_or(u64::MAX);
            let mut components = entity["components"].clone();
            if let Some(Value::Object(transform)) = components.get_mut("Transform") {
                for (name, default) in [("translation", 0.0), ("rotation", 0.0), ("scale", 1.0)] {
                    let axes = transform
                        .entry(name)
                        .or_insert_with(|| json!([default, default, default]));
                    for axis in axes.as_array_mut().into_iter().flatten() {
                        #[allow(clippy::cast_possible_truncation, reason = "what the field holds")]
                        if let Some(number) = axis.as_f64() {
                            *axis = json!(f64::from(number as f32));
                        }
                    }
                }
            }
            ((id("index"), id("generation")), components)
        })
        .collect();
    entities.sort_by_key(|(id, _)| *id);
    entities
}

fn snapshot_of(engine: &mut Engine) -> Value {
    let captured = run(engine, Command::EngineSnapshot)
        .unwrap_or_else(|error| panic!("a loaded world snapshots: {error:?}"))
        .body;
    match captured {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("engine.snapshot answered {other:?}"),
    }
}

/// What a write left: an envelope of this build, holding the world the engine is in.
fn assert_written(engine: &mut Engine, written: &[u8], body: &str) {
    assert_envelope(written, body);
    // Against the running world: a reload of the file cannot miss what the file lacks.
    assert_eq!(
        entities(&saved_world(written, body)),
        entities(&snapshot_of(engine)),
        "the written world is not the running one"
    );
}

/// A refusal of a damaged file says what kind it is and why.
fn assert_refusal(kind: RefusalKind, reason: Option<&str>, data: &[u8]) {
    assert!(
        matches!(
            kind,
            RefusalKind::OtherBuild | RefusalKind::Unreadable | RefusalKind::MissingFiles
        ),
        "a damaged file is refused as {kind:?}: {reason:?}"
    );
    assert!(reason.is_none_or(|reason| !reason.is_empty()), "no reason");
    if serde_json::from_slice::<IgnoredAny>(data).is_err() {
        assert_eq!(kind, RefusalKind::Unreadable, "not JSON: {reason:?}");
    }
}

/// Every rule about the build stamp of an envelope: a newer format and another engine version are
/// never taken.
fn assert_stamp_rule(data: &[u8], taken: bool) {
    let Ok(envelope) = serde_json::from_slice::<Value>(data) else {
        return;
    };
    let newer = envelope["format"].as_u64().is_some_and(|format| format > 1);
    let version = &envelope["build"]["engine_version"];
    let other = version.is_string() && *version != running_build()["engine_version"];
    assert!(
        !taken || !(newer || other),
        "a file of another build is taken"
    );
}

/// A loaded world holds the entities of the `saved` one, can be captured, and its capture restores
/// with the same hash into an engine of the same `features`.
fn assert_loaded(engine: &mut Engine, saved: &Value, features: fn(&Path) -> EngineBuilder) {
    let snapshot = snapshot_of(engine);
    assert_eq!(
        entities(&snapshot),
        entities(saved),
        "the loaded world is not the saved one"
    );
    let hash = |engine: &mut Engine| {
        let hashed = run(engine, Command::SimHash).map(|done| done.body);
        format!("{hashed:?}")
    };
    let nowhere = std::env::temp_dir().join("ludion-fuzz-no-project");
    let mut second = features(&nowhere).build().expect("the game boots");
    let restore = Command::EngineRestore(EngineRestoreParams { snapshot });
    if let Err(error) = run(&mut second, restore) {
        panic!("the capture of a loaded world is refused: {error:?}");
    }
    assert_eq!(hash(engine), hash(&mut second), "restored hashes differ");
}

fn saved_world(file: &[u8], body: &str) -> Value {
    let mut file: Value = serde_json::from_slice(file).expect("a loaded envelope parses");
    file[body].take()
}

/// The world of a boot that has run `frames` and loaded nothing.
fn assert_untouched(engine: &mut Engine, frames: u64) {
    assert_eq!(engine.frame().as_u64(), frames, "a refusal moved the frame");
    let ticks: Vec<u64> = engine
        .world_mut()
        .query::<(&Tally,)>()
        .map(|(tally,)| tally.ticks)
        .collect();
    assert_eq!(ticks, [frames], "a refusal changed the world");
}

/// What a game does with the damaged file before it writes over it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Load,
    WriteOver,
    Discard,
}

impl Op {
    fn of(data: &[u8]) -> Op {
        match choice(data) % 4 {
            0 | 1 => Op::Load,
            2 => Op::WriteOver,
            _ => Op::Discard,
        }
    }
}

/// How one input is run.
#[derive(Clone, Copy)]
struct Plan {
    /// The running build's stamp goes in and the checksums are dropped.
    repair: bool,
    /// The stamp that goes in is another game build's.
    other_build: bool,
    op: Op,
    /// A second boot reads what was written: it costs as much as the first, so not for every input.
    again: bool,
}

impl Plan {
    fn planted(self, data: &[u8]) -> Vec<u8> {
        match (self.repair, self.other_build) {
            (false, _) => data.to_vec(),
            (true, false) => repaired_envelope(data),
            (true, true) => other_build_envelope(data),
        }
    }

    fn of(data: &[u8]) -> Plan {
        Plan {
            repair: repairs(data),
            other_build: other_game_build(data),
            op: Op::of(data),
            again: (choice(data) >> 16).is_multiple_of(4),
        }
    }
}

/// Target 17 — a damaged suspended run is met at boot, then resumed, written over or discarded:
/// never a panic, and the file is not lost. Whether it was resumed.
pub fn run_save(data: &[u8]) -> bool {
    run_save_on(data, Plan::of(data))
}

fn run_save_on(data: &[u8], plan: Plan) -> bool {
    let Plan { op, again, .. } = plan;
    let planted = plan.planted(data);
    let scratch = Scratch::new("run_save");
    scratch.plant("save/suspend.json", &planted);
    let mut engine = suspending(&scratch.root);
    let pending = resource::<RunSave>(&mut engine)
        .pending()
        .map(|info| info.refusal);
    if let Some(Some(kind)) = pending {
        assert_refusal(kind, None, &planted);
    }
    let passed_boot = pending == Some(None);
    let mut resumed = false;
    match op {
        Op::Load => resource::<RunSave>(&mut engine).resume(),
        Op::WriteOver => {}
        Op::Discard => resource::<RunSave>(&mut engine).discard(),
    }
    frame(&mut engine);
    if op == Op::Load {
        match resource::<RunSave>(&mut engine).last_resume().cloned() {
            Some(ResumeOutcome::Resumed { .. }) => {
                resumed = true;
                let saved = saved_world(&planted, "snapshot");
                assert_loaded(&mut engine, &saved, with_run_save);
            }
            Some(ResumeOutcome::Refused { kind, reason }) => {
                assert_refusal(kind, Some(&reason), &planted);
                assert_untouched(&mut engine, 1);
            }
            outcome => panic!("a resume answered {outcome:?}"),
        }
    }
    let taken = resumed || passed_boot;
    assert_stamp_rule(&planted, taken);
    assert!(
        !taken || !body_hash_is_wrong(&planted, "snapshot"),
        "a file with a wrong checksum is taken"
    );
    for _ in 0..10 {
        frame(&mut engine);
    }
    resource::<RunSave>(&mut engine).suspend();
    frame(&mut engine);
    // Asked to resume and not resumed: kept, whatever the boot said of it.
    let spent = if op == Op::Load { resumed } else { passed_boot };
    if !spent {
        scratch.assert_kept(&planted);
    }
    let written = scratch.written("save/suspend.json", &planted);
    assert_written(&mut engine, &written, "snapshot");
    if again {
        drop(engine);
        let mut engine = suspending(&scratch.root);
        let pending = resource::<RunSave>(&mut engine).pending();
        assert_eq!(
            pending.map(|info| info.refusal),
            Some(None),
            "what was written is not offered"
        );
    }
    scratch.finish();
    resumed
}

/// Target 18 — the same of a damaged checkpoint, the disk slot or, when the file has a summary, a
/// named one, which is loaded where the disk slot would be discarded. Whether it was loaded.
pub fn checkpoint_file(data: &[u8]) -> bool {
    checkpoint_on(data, Plan::of(data))
}

fn checkpoint_on(data: &[u8], plan: Plan) -> bool {
    let Plan { op, again, .. } = plan;
    let planted = plan.planted(data);
    let named = data.windows(9).any(|at| at == b"\"summary\"");
    let scratch = Scratch::new("checkpoint_file");
    let rel = if named {
        "save/checkpoints/one.json"
    } else {
        "save/checkpoint.json"
    };
    scratch.plant(rel, &planted);
    let mut engine = checkpointing(&scratch.root);
    let checkpoints = resource::<Checkpoints>(&mut engine);
    let passed_boot = if named {
        let listed = checkpoints.file("one").expect("a named file is listed");
        if let Some(kind) = listed.refusal {
            assert_refusal(kind, None, &planted);
        }
        listed.refusal.is_none()
    } else {
        // A refused disk slot is moved aside at boot, so only the boot can say its kind.
        if let Some(kind) = checkpoints.disk_refusal() {
            assert_refusal(kind, None, &planted);
        }
        checkpoints.disk().is_some()
    };
    let mut loaded = false;
    let loads = op == Op::Load || (op == Op::Discard && named);
    match op {
        _ if loads && named => checkpoints.load_file("one"),
        _ if loads => checkpoints.load_disk(),
        Op::Discard => checkpoints.discard_disk(),
        _ => {}
    }
    frame(&mut engine);
    if loads {
        match resource::<Checkpoints>(&mut engine).last_restore().cloned() {
            Some(RestoreOutcome::Restored { .. }) => {
                loaded = true;
                let saved = saved_world(&planted, "slot");
                assert_loaded(&mut engine, &saved, with_checkpoints);
            }
            Some(RestoreOutcome::Refused { kind, reason, .. }) => {
                assert_refusal(kind, Some(&reason), &planted);
                assert_untouched(&mut engine, 1);
            }
            outcome => panic!("a load answered {outcome:?}"),
        }
    }
    let taken = loaded || passed_boot;
    assert_stamp_rule(&planted, taken);
    assert!(
        !taken || !body_hash_is_wrong(&planted, "slot"),
        "a file with a wrong checksum is taken"
    );
    for _ in 0..10 {
        frame(&mut engine);
    }
    let checkpoints = resource::<Checkpoints>(&mut engine);
    if named {
        checkpoints.persist_file("one", "after");
    } else {
        checkpoints.capture("held");
        checkpoints.persist("held");
    }
    frame(&mut engine);
    let spent = if loads { loaded } else { passed_boot };
    if !spent {
        scratch.assert_kept(&planted);
    }
    let written = scratch.written(rel, &planted);
    assert_written(&mut engine, &written, "slot");
    if again {
        drop(engine);
        let mut engine = checkpointing(&scratch.root);
        let checkpoints = resource::<Checkpoints>(&mut engine);
        let offered = if named {
            checkpoints
                .file("one")
                .is_some_and(|file| file.refusal.is_none())
        } else {
            checkpoints.disk().is_some()
        };
        assert!(offered, "what was written is not offered");
    }
    scratch.finish();
    loaded
}

const CHECKSUM_LINE: &[u8] = b"# checksum:";

/// The first line and what follows it.
fn split_line(bytes: &[u8]) -> (&[u8], &[u8]) {
    match bytes.iter().position(|&byte| byte == b'\n') {
        Some(end) => (&bytes[..end], &bytes[end + 1..]),
        None => (bytes, &[]),
    }
}

/// The player file an input's first line names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Doc {
    Profile,
    Settings,
    Bindings,
}

impl Doc {
    fn named(first_line: &[u8]) -> Option<Doc> {
        match first_line {
            b"profile" => Some(Doc::Profile),
            b"settings" => Some(Doc::Settings),
            b"bindings" => Some(Doc::Bindings),
            _ => None,
        }
    }

    fn rel(self) -> &'static str {
        match self {
            Doc::Profile => "save/profile.yaml",
            Doc::Settings => "save/settings.yaml",
            Doc::Bindings => "save/input-bindings.yaml",
        }
    }

    /// The fields of a file of this kind.
    fn fields(self, file: &[u8]) -> Value {
        let text = std::str::from_utf8(file).expect("a loaded file is text");
        let open = match self {
            Doc::Profile => ludion_scene::open_profile,
            Doc::Settings => ludion_scene::open_settings,
            Doc::Bindings => ludion_scene::open_input_bindings,
        };
        open(text).expect("a loaded file opens").fields
    }
}

/// The value a game changes before it saves.
enum Change {
    Runs(u32),
    Volume(f32),
    /// `None` when a loaded override leaves no room for another key.
    Key(Option<Key>),
}

impl Change {
    /// Where the file holds what the game changed.
    fn pointer(&self) -> &'static str {
        match self {
            Change::Runs(_) => "/runs",
            Change::Volume(_) => "/audio/master",
            Change::Key(_) => "/actions/scan/0",
        }
    }
}

fn scan_key(engine: &mut Engine) -> Option<Key> {
    let bindings = resource::<Actions>(engine).bindings("scan");
    bindings.and_then(|all| all.first()).and_then(|one| one.key)
}

fn master_volume(engine: &Engine) -> f32 {
    let view = engine.world().resource::<SettingsView>();
    view.expect("the engine installs it").volume(Bus::Master)
}

/// Changes a value of `doc` to another than it holds and asks for the save.
fn change_and_save(engine: &mut Engine, doc: Doc) -> Change {
    let change = match doc {
        Doc::Profile => {
            let save = resource::<Profile<Save>>(engine);
            let runs = save.get().runs.wrapping_add(1);
            save.get_mut().runs = runs;
            save.save();
            Change::Runs(runs)
        }
        Doc::Settings => {
            let volume = if master_volume(engine) == 0.5 {
                0.25
            } else {
                0.5
            };
            let settings = resource::<Settings>(engine);
            settings.request_master_volume(volume);
            settings.save();
            Change::Volume(volume)
        }
        Doc::Bindings => {
            let key = if scan_key(engine) == Some(Key::N) {
                Key::K
            } else {
                Key::N
            };
            let actions = resource::<Actions>(engine);
            let binding = BindingDoc {
                key: Some(key),
                ..BindingDoc::default()
            };
            let rebound = actions.rebind("scan", 0, binding).is_ok();
            actions.save();
            Change::Key(rebound.then_some(key))
        }
    };
    frame(engine);
    assert!(engine.profile_save_error().is_none(), "the profile save");
    assert!(
        engine.input_bindings_save_error().is_none(),
        "the bindings save"
    );
    change
}

/// What the load says it could not keep of the file.
fn lost_something(engine: &Engine, doc: Doc) -> bool {
    let warnings = engine.boot_warnings();
    for warning in warnings {
        assert!(!warning.message.is_empty(), "no reason: {warning:?}");
    }
    if doc == Doc::Profile {
        let entries = &engine.profile_migration().entries;
        return entries.iter().any(|entry| match entry {
            ProfileMigrationEntry::Reset { reason, .. } => {
                assert!(!reason.is_empty(), "no reason");
                true
            }
            ProfileMigrationEntry::FieldsDropped { .. } => true,
            _ => false,
        });
    }
    warnings.iter().any(|warning| {
        warning.code == code::SETTINGS_RESET
            || warning.code == code::INPUT_BINDINGS_RESET
            // A game's own bus is warned about and kept.
            || warning.code == code::SETTINGS_KEY_DROPPED
                && !warning
                    .path
                    .as_deref()
                    .is_some_and(|path| path.contains("/audio/buses/"))
    })
}

/// The values the load says it ignored, as pointers into the file's fields.
fn ignored_values(engine: &Engine) -> Vec<String> {
    let warnings = engine.boot_warnings().iter();
    warnings
        .filter(|warning| warning.code == code::SETTINGS_VALUE_CLAMPED)
        .filter_map(|warning| warning.path.as_deref()?.split_once('/'))
        .map(|(_file, pointer)| format!("/{pointer}"))
        .collect()
}

/// Whether the save may leave this out: a null, which is unset, a value the load says it ignored,
/// or a map of nothing else.
fn holds_nothing(value: &Value, at: &str, ignored: &[String]) -> bool {
    value.is_null()
        || ignored.iter().any(|pointer| pointer == at)
        || value.as_object().is_some_and(|map| {
            map.iter()
                .all(|(key, value)| holds_nothing(value, &format!("{at}/{key}"), ignored))
        })
}

/// Whether the field at this pointer is an `f32`: its text may state more digits than it keeps.
fn holds_f32(at: &str) -> bool {
    at == "/scale"
        || at.starts_with("/audio/")
        || at == "/display/brightness"
        || at == "/input/rumble"
}

/// Every value of `planted` is in `saved` and every list is as long, unless it holds nothing; what
/// is at or under a pointer of `ignored` is not compared.
fn assert_fields_kept(planted: &Value, saved: &Value, at: &str, ignored: &[String]) {
    if ignored.iter().any(|pointer| pointer == at) {
        return;
    }
    match (planted, saved) {
        (Value::Object(planted), Value::Object(saved)) => {
            for (key, value) in planted {
                let at = format!("{at}/{key}");
                match saved.get(key) {
                    Some(kept) => assert_fields_kept(value, kept, &at, ignored),
                    None => assert!(holds_nothing(value, &at, ignored), "the save drops {at}"),
                }
            }
        }
        (Value::Array(planted), Value::Array(saved)) => {
            assert_eq!(planted.len(), saved.len(), "the save resizes {at}");
            for (index, (value, kept)) in planted.iter().zip(saved).enumerate() {
                assert_fields_kept(value, kept, &format!("{at}/{index}"), ignored);
            }
        }
        _ if holds_nothing(planted, at, ignored) => {}
        _ => {
            #[allow(clippy::cast_possible_truncation, reason = "what the field holds")]
            let same = match (planted.as_f64(), saved.as_f64()) {
                (Some(planted), Some(saved)) if holds_f32(at) => planted as f32 == saved as f32,
                _ => planted == saved,
            };
            assert!(same, "the save changes {at} from {planted} to {saved}");
        }
    }
}

/// Target 19 — a damaged profile, settings or key bindings file, named by the input's first line, is
/// loaded at boot, changed and saved: never a panic, what did not load is not lost, and what did
/// keeps its values. Whether it was loaded whole.
pub fn player_files(data: &[u8]) -> bool {
    let plan = Plan::of(data);
    player_file_on(data, plan)
}

/// The text under a checksum line and whether the line states another checksum than it has.
fn wrong_checksum(file: &[u8]) -> Option<bool> {
    let (first, rest) = split_line(file);
    let claimed = first.strip_prefix(CHECKSUM_LINE)?;
    let claimed = std::str::from_utf8(claimed).ok();
    // The engine hashes the text with LF line ends.
    let body = String::from_utf8_lossy(rest).replace("\r\n", "\n");
    let actual = WireHash::of_bytes(body.as_bytes());
    Some(claimed.and_then(|claimed| WireHash::parse(claimed.trim())) != Some(actual))
}

fn player_file_on(data: &[u8], plan: Plan) -> bool {
    let (which, mut file) = split_line(data);
    let Some(doc) = Doc::named(which) else {
        return false;
    };
    let (first, rest) = split_line(file);
    if plan.repair && first.starts_with(CHECKSUM_LINE) {
        file = rest;
    }

    let scratch = Scratch::new("player_files");
    scratch.plant(doc.rel(), file);
    let mut engine = playing(&scratch.root);
    let good = !lost_something(&engine, doc) && wrong_checksum(file) != Some(true);
    let mut ignored = ignored_values(&engine);
    let change = change_and_save(&mut engine, doc);
    if !good {
        scratch.assert_kept(file);
    }
    let written = scratch.written(doc.rel(), file);
    assert_eq!(
        wrong_checksum(&written),
        Some(false),
        "the written checksum"
    );
    let backed_up = scratch
        .saves()
        .keys()
        .any(|path| path.to_string_lossy().contains(".bak."));
    if good && !backed_up {
        ignored.push(change.pointer().to_string());
        assert_fields_kept(&doc.fields(file), &doc.fields(&written), "", &ignored);
    }
    if plan.again {
        drop(engine);
        let mut engine = playing(&scratch.root);
        assert!(
            !lost_something(&engine, doc),
            "what was written does not load: {:?}",
            engine.boot_warnings()
        );
        match change {
            Change::Runs(runs) => {
                assert_eq!(resource::<Profile<Save>>(&mut engine).get().runs, runs);
            }
            Change::Volume(volume) => assert_eq!(master_volume(&engine), volume),
            Change::Key(Some(key)) => assert_eq!(scan_key(&mut engine), Some(key)),
            Change::Key(None) => {}
        }
    }
    scratch.finish();
    good
}

#[cfg(test)]
mod tests;
