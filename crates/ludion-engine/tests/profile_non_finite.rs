//! A profile that holds an infinite float or a NaN loses nothing: it is carried whole across every
//! rebuild of the world, it is not written over the save, and a load that meets a value it cannot
//! hold gives up that value alone.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use ludion_engine::{
    CheckpointConfig, Checkpoints, Engine, EngineBuilder, Profile, ReplayPlayback,
    ReplayPlaybackConfig, RunRecording, RunRecordingConfig, RunSave, SceneSwitch, drive_hashes,
    replay_hashes_with,
};
use ludion_protocol::command::{EngineRestoreParams, SimStepParams};
use ludion_protocol::profile::ProfileMigrationEntry;
use ludion_protocol::{Command, ResponseBody};
use ludion_testkit::ScratchDir;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
struct Save {
    runs: u32,
    best: f32,
    bonus: Option<f32>,
    history: Vec<f32>,
    #[serde(skip)]
    session: u32,
}

/// An optional number whose default is a number: a `null` in the file must stay `None`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct Boosted {
    best: f32,
    bonus: Option<f32>,
}

impl Default for Boosted {
    fn default() -> Self {
        Boosted {
            best: 2.5,
            bonus: Some(1.5),
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct NoRecordYet {
    best_time: f32,
    splits: Vec<f32>,
    records: BTreeMap<String, f32>,
}

impl Default for NoRecordYet {
    fn default() -> Self {
        NoRecordYet {
            best_time: f32::INFINITY,
            splits: vec![f32::NAN],
            records: BTreeMap::from([("reef".to_string(), f32::NEG_INFINITY)]),
        }
    }
}

/// What the simulation sees of the profile.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Default)]
struct Seen {
    runs: u32,
    finite: u32,
    session: u32,
}

fn project(world: &mut ludion_ecs::World, ctx: &ludion_ecs::SystemCtx) {
    if ctx.frame.as_u64() == 1
        && let Some(profile) = world.resource_mut::<Profile<Save>>()
        && profile.get().runs == 0
    {
        profile.get_mut().session = 9;
    }
    let Some(save) = world.resource::<Profile<Save>>().map(|p| p.get().clone()) else {
        return;
    };
    for (seen,) in world.query::<(&mut Seen,)>() {
        seen.runs = save.runs;
        seen.finite = u32::from(save.best.is_finite());
        seen.session = save.session;
    }
}

const HUB: &str = "format: 1\nname: hub\nseed: 5\nentities:\n  - name: spawn\n    components:\n      Seen:\n        runs: 0\n        finite: 0\n        session: 0\n      Transform:\n        translation:\n          - 0.0\n          - 0.0\n          - 0.0\n";
const DISTRICT: &str = "format: 1\nname: district\nseed: 5\nentities:\n  - name: spawn\n    components:\n      Seen:\n        runs: 0\n        finite: 0\n        session: 0\n      Transform:\n        translation:\n          - 1.0\n          - 0.0\n          - 0.0\n";

/// A canonical profile with no checksum line.
const GOOD: &str = "format: 1\nkind: profile\nruns: 7\nbest: 3.5\nbonus: null\nhistory: []\n";

fn fresh_dir(name: &str) -> ScratchDir {
    let dir = ScratchDir::new(&format!("profile-finite-{name}"));
    std::fs::write(dir.join("hub.yaml"), HUB).unwrap();
    std::fs::write(dir.join("district.yaml"), DISTRICT).unwrap();
    dir
}

fn write_profile(dir: &Path, text: &str) {
    std::fs::create_dir_all(dir.join("save")).unwrap();
    std::fs::write(dir.join("save/profile.yaml"), text).unwrap();
}

fn read_profile(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("save/profile.yaml")).unwrap()
}

/// The contents of every backup of the profile.
fn backups(dir: &Path) -> Vec<String> {
    let Ok(folder) = std::fs::read_dir(dir.join("save")) else {
        return Vec::new();
    };
    folder
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("profile.yaml.bak."))
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect()
}

fn game(dir: &Path) -> EngineBuilder {
    Engine::builder()
        .project_root(dir)
        .components(|registry| registry.register::<Seen>("Seen"))
        .system("project", project)
        .profile::<Save>()
        .persist_profile()
        .run_save()
        .checkpoints(CheckpointConfig::default())
        .run_recordings(RunRecordingConfig::default())
        .replay_playback(ReplayPlaybackConfig::default())
}

fn boot(dir: &Path) -> Engine {
    let mut engine = game(dir).build().expect("boots");
    engine.load_inline_scene(HUB).unwrap();
    engine
}

fn frame(engine: &mut Engine) {
    engine.advance_live();
    assert!(engine.take_system_panic().is_none());
}

fn resource<T: Send + Sync + 'static>(engine: &mut Engine) -> &mut T {
    engine.world_mut().resource_mut::<T>().expect("installed")
}

fn profile(engine: &mut Engine) -> &mut Profile<Save> {
    resource::<Profile<Save>>(engine)
}

fn unbounded() -> Save {
    Save {
        runs: 7,
        best: f32::INFINITY,
        bonus: Some(f32::NAN),
        history: vec![1.0, f32::NEG_INFINITY],
        session: 9,
    }
}

/// `Debug` text, since a NaN equals nothing.
fn shown(engine: &mut Engine) -> String {
    format!("{:?}", profile(engine).get())
}

fn hold_unbounded(engine: &mut Engine) -> String {
    *profile(engine).get_mut() = unbounded();
    format!("{:?}", unbounded())
}

fn switch(engine: &mut Engine) {
    resource::<SceneSwitch>(engine).request("district.yaml", "spawn", Vec::new());
    frame(engine);
    assert!(
        engine.last_transition_error().is_none(),
        "the switch landed"
    );
}

fn restart(engine: &mut Engine) {
    resource::<SceneSwitch>(engine).restart(Vec::new());
    frame(engine);
    assert!(
        engine.last_transition_error().is_none(),
        "the restart landed"
    );
}

fn restore_checkpoint(engine: &mut Engine) {
    resource::<Checkpoints>(engine).capture("here");
    frame(engine);
    resource::<Checkpoints>(engine).restore("here");
    frame(engine);
    assert!(
        resource::<Checkpoints>(engine).last_restore().is_some(),
        "the checkpoint was restored"
    );
}

fn record(dir: &Path) {
    let mut engine = boot(dir);
    resource::<RunRecording>(&mut engine).start("run");
    for _ in 0..5 {
        frame(&mut engine);
    }
    resource::<RunRecording>(&mut engine).stop();
    frame(&mut engine);
}

fn play_to_the_end(engine: &mut Engine, return_to: &str) {
    resource::<ReplayPlayback>(engine).play("run", return_to);
    engine.advance_live();
    assert_eq!(engine.playing(), Some("run"));
    for _ in 0..40 {
        engine.advance_live();
    }
    assert_eq!(engine.playing(), None);
}

#[test]
fn a_non_finite_profile_is_whole_after_the_boot_load() {
    let dir = fresh_dir("boot");
    let mut engine = game(&dir).build().unwrap();
    let held = hold_unbounded(&mut engine);
    engine.load_inline_scene(HUB).unwrap();
    assert_eq!(shown(&mut engine), held);
}

#[test]
fn a_non_finite_profile_is_whole_after_each_rebuild() {
    type Rebuilding = fn(&mut Engine);
    let rebuilds: [(&str, Rebuilding); 3] = [
        ("switch", switch),
        ("restart", restart),
        ("checkpoint", restore_checkpoint),
    ];
    for (name, rebuild) in rebuilds {
        let dir = fresh_dir(name);
        let mut engine = boot(&dir);
        let held = hold_unbounded(&mut engine);
        rebuild(&mut engine);
        assert_eq!(shown(&mut engine), held, "{name}");
        assert!(engine.profile_migration().is_clean(), "{name}");
    }
}

#[test]
fn a_non_finite_profile_is_whole_after_a_playback() {
    for (name, return_to) in [("return", "hub.yaml"), ("fallback", "back.yaml")] {
        let dir = fresh_dir(name);
        std::fs::write(dir.join("back.yaml"), "not a scene\n").unwrap();
        record(&dir);
        let mut engine = boot(&dir);
        let held = hold_unbounded(&mut engine);
        play_to_the_end(&mut engine, return_to);
        assert_eq!(shown(&mut engine), held, "{name}");
    }
}

#[test]
fn a_failed_load_leaves_a_non_finite_profile_as_it_was() {
    let dir = fresh_dir("failed");
    let mut engine = boot(&dir);
    let held = hold_unbounded(&mut engine);
    engine.load_inline_scene("not a scene\n").unwrap_err();
    assert_eq!(shown(&mut engine), held);
    resource::<SceneSwitch>(&mut engine).request("missing.yaml", "spawn", Vec::new());
    frame(&mut engine);
    assert_eq!(shown(&mut engine), held);
    resource::<Checkpoints>(&mut engine).restore("missing");
    frame(&mut engine);
    assert_eq!(shown(&mut engine), held);
}

#[test]
fn a_profile_keeps_its_boot_report_and_drops_a_pending_save_over_the_boot_load() {
    for bounded in [true, false] {
        let dir = fresh_dir("report");
        write_profile(&dir, &format!("{GOOD}gone: 1\n"));
        let mut engine = game(&dir).build().unwrap();
        let report = engine.profile_migration().clone();
        assert!(!report.is_clean());
        if !bounded {
            hold_unbounded(&mut engine);
        }
        profile(&mut engine).save();
        engine.load_inline_scene(HUB).unwrap();
        frame(&mut engine);
        assert_eq!(engine.profile_migration(), &report);
        assert!(engine.profile_save_error().is_none(), "bounded: {bounded}");
        assert_eq!(read_profile(&dir), format!("{GOOD}gone: 1\n"));
    }
}

#[test]
fn a_finite_profile_report_is_clean_after_each_rebuild() {
    let rebuilds: [fn(&mut Engine); 3] = [switch, restart, restore_checkpoint];
    for rebuild in rebuilds {
        let dir = fresh_dir("clean");
        write_profile(&dir, &format!("{GOOD}gone: 1\n"));
        let mut engine = boot(&dir);
        assert!(!engine.profile_migration().is_clean(), "the boot report");
        rebuild(&mut engine);
        assert!(engine.profile_migration().is_clean());
        assert_eq!(profile(&mut engine).get().runs, 7);
    }
}

fn told(engine: &Engine) -> u64 {
    let entries = engine.reported_diagnostics().entries().iter();
    entries
        .filter(|entry| entry.diagnostic.code.as_str() == "L1122")
        .map(|entry| entry.times)
        .sum()
}

#[test]
fn a_profile_with_a_non_finite_value_is_not_written_and_each_field_is_told_once() {
    let dir = fresh_dir("save");
    write_profile(&dir, GOOD);
    let mut engine = boot(&dir);
    hold_unbounded(&mut engine);
    for _ in 0..3 {
        profile(&mut engine).save();
        frame(&mut engine);
    }
    assert_eq!(read_profile(&dir), GOOD, "the good file stays");
    let error = engine.profile_save_error().expect("refused").clone();
    for named in ["/best", "/bonus", "/history/1", "inf", "NaN"] {
        assert!(error.message.contains(named), "{named}: {}", error.message);
    }
    assert_eq!(told(&engine), 1, "told once");

    profile(&mut engine).get_mut().best = 4.0;
    profile(&mut engine).get_mut().bonus = None;
    profile(&mut engine).get_mut().history.clear();
    profile(&mut engine).save();
    frame(&mut engine);
    assert!(engine.profile_save_error().is_none());
    assert!(read_profile(&dir).contains("best: 4.0"));

    profile(&mut engine).get_mut().best = f32::INFINITY;
    profile(&mut engine).save();
    frame(&mut engine);
    assert_eq!(told(&engine), 2, "a field that was mended is told again");
}

fn defaulted(engine: &Engine) -> Vec<String> {
    let entries = engine.profile_migration().entries.iter();
    entries
        .filter_map(|entry| match entry {
            ProfileMigrationEntry::FieldsDefaulted { fields } => Some(fields.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn a_profile_value_that_does_not_fit_costs_only_itself() {
    for bad in ["1.0e39", "null"] {
        let dir = fresh_dir("load");
        let text = GOOD.replace("best: 3.5", &format!("best: {bad}"));
        write_profile(&dir, &text);
        let mut engine = boot(&dir);
        let save = profile(&mut engine).get().clone();
        assert_eq!((save.runs, save.best), (7, 0.0), "{bad}");
        assert_eq!(defaulted(&engine), ["best"], "{bad}");
        assert_eq!(read_profile(&dir), text, "a load writes nothing");
        profile(&mut engine).save();
        frame(&mut engine);
        assert_eq!(backups(&dir), [text], "{bad}");
    }
}

#[test]
fn a_profile_null_in_an_optional_number_stays_none() {
    let dir = fresh_dir("optional");
    write_profile(&dir, "format: 1\nkind: profile\nbest: null\nbonus: null\n");
    let mut engine = Engine::builder()
        .profile::<Boosted>()
        .project_root(&*dir)
        .build()
        .unwrap();
    let save = resource::<Profile<Boosted>>(&mut engine).get();
    assert_eq!((save.best, save.bonus), (2.5, None));
    assert_eq!(defaulted(&engine), ["best"]);
}

#[test]
fn a_profile_value_with_no_default_to_take_still_resets_with_a_backup() {
    for (name, bad) in [
        (
            "list-null",
            GOOD.replace("history: []", "history:\n  - null"),
        ),
        (
            "list-big",
            GOOD.replace("history: []", "history:\n  - 1.0e39"),
        ),
        ("integer", GOOD.replace("runs: 7", "runs: -1")),
    ] {
        let dir = fresh_dir(name);
        write_profile(&dir, &bad);
        let engine = boot(&dir);
        let reset = engine
            .profile_migration()
            .entries
            .iter()
            .any(|entry| matches!(entry, ProfileMigrationEntry::Reset { .. }));
        assert!(reset, "{name}: {:?}", engine.profile_migration());
        assert_eq!(backups(&dir), [bad], "{name}");
    }
}

#[test]
fn a_profile_resumed_with_a_lost_value_backs_the_file_up_first() {
    let dir = fresh_dir("resume");
    write_profile(&dir, GOOD);
    let mut engine = boot(&dir);
    profile(&mut engine).get_mut().best = f32::INFINITY;
    resource::<RunSave>(&mut engine).suspend();
    frame(&mut engine);
    drop(engine);

    let mut engine = boot(&dir);
    resource::<RunSave>(&mut engine).resume();
    frame(&mut engine);
    let save = profile(&mut engine).get().clone();
    assert_eq!((save.runs, save.best), (7, 0.0), "that value alone");
    profile(&mut engine).save();
    frame(&mut engine);
    assert_eq!(backups(&dir), [GOOD.to_string()]);
}

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn steps(ticks: u32) -> Vec<Command> {
    vec![Command::SimStep(SimStepParams {
        ticks: ticks.into(),
        hash: false,
    })]
}

#[test]
fn a_recording_of_a_non_finite_profile_warns_and_replays_one_way() {
    let dir = fresh_dir("record");
    let mut engine = boot(&dir);
    profile(&mut engine).get_mut().best = f32::INFINITY;
    let sink = Sink::default();
    engine.set_recording(sink.clone()).unwrap();
    let warned = engine.reported_diagnostics().entries().iter().any(|entry| {
        entry.diagnostic.code.as_str() == "L1122" && entry.diagnostic.message.contains("/best")
    });
    assert!(warned, "the recording names the field");
    drive_hashes(&mut engine, steps(4)).unwrap();
    engine.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();

    let first = replay_hashes_with(game(&dir), &bytes, &dir).unwrap();
    let second = replay_hashes_with(game(&dir), &bytes, &dir).unwrap();
    assert_eq!(first, second);
    // The same run started from the text the header holds.
    write_profile(
        &dir,
        "format: 1\nkind: profile\nruns: 0\nbest: null\nbonus: null\nhistory: []\n",
    );
    let mut live = boot(&dir);
    assert_eq!(drive_hashes(&mut live, steps(4)).unwrap(), first);
}

/// Switches the district and later restarts it, from inside the simulation so a replay does too.
fn director(world: &mut ludion_ecs::World, ctx: &ludion_ecs::SystemCtx) {
    if let Some(switch) = world.resource_mut::<SceneSwitch>() {
        match ctx.frame.as_u64() {
            2 => switch.request("district.yaml", "spawn", Vec::new()),
            5 => switch.restart(Vec::new()),
            _ => {}
        }
    }
}

#[test]
fn a_skipped_profile_field_runs_the_same_live_replayed_and_sought() {
    let dir = fresh_dir("skip");
    let directed = || game(&dir).system("director", director);
    let boot_directed = || {
        let mut engine = directed().build().expect("boots");
        engine.load_inline_scene(HUB).unwrap();
        engine
    };
    let mut live = boot_directed();
    let sink = Sink::default();
    live.set_recording(sink.clone()).unwrap();
    let mut trace = drive_hashes(&mut live, steps(2)).unwrap();
    assert_eq!(profile(&mut live).get().session, 9);
    let snapshot = match live.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };
    trace.extend(
        drive_hashes(&mut live, steps(6))
            .unwrap()
            .into_iter()
            .skip(1),
    );
    assert_eq!(profile(&mut live).get().session, 0, "a carry drops it");
    live.stop_recording().unwrap();
    let bytes = sink.0.lock().unwrap().clone();
    let replayed = replay_hashes_with(directed(), &bytes, &dir).unwrap();
    assert_eq!(replayed, trace);

    let mut sought = boot_directed();
    sought
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap();
    let tail = drive_hashes(&mut sought, steps(6)).unwrap();
    assert_eq!(tail, trace[2..]);
}

#[test]
fn a_profile_type_whose_default_is_not_finite_fails_the_build() {
    let dir = fresh_dir("default");
    let Err(diagnostic) = Engine::builder()
        .profile::<NoRecordYet>()
        .project_root(&*dir)
        .build()
    else {
        panic!("a default no save can hold");
    };
    assert_eq!(diagnostic.code.as_str(), "L1326");
    for named in ["/best_time", "/splits/0", "/records/reef"] {
        let message = &diagnostic.message;
        assert!(message.contains(named), "{named}: {message}");
    }
    assert!(
        diagnostic
            .help
            .as_deref()
            .is_some_and(|help| help.contains("Option"))
    );
}

/// Reads the `null` an infinity is written as back into an infinity.
fn null_is_infinite<'de, D: serde::Deserializer<'de>>(value: D) -> Result<f32, D::Error> {
    Ok(Option::<f32>::deserialize(value)?.unwrap_or(f32::INFINITY))
}

/// A type whose `+inf` survives its own save.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct Endless {
    #[serde(deserialize_with = "null_is_infinite")]
    best: f32,
    runs: u32,
}

impl Default for Endless {
    fn default() -> Self {
        Endless {
            best: f32::INFINITY,
            runs: 0,
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct EndlessDebt {
    #[serde(deserialize_with = "null_is_infinite")]
    best: f32,
}

impl Default for EndlessDebt {
    fn default() -> Self {
        EndlessDebt {
            best: f32::NEG_INFINITY,
        }
    }
}

/// One field that survives its own save and one that does not.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct Pair {
    #[serde(deserialize_with = "null_is_infinite")]
    kept: f32,
    plain: f32,
}

impl Default for Pair {
    fn default() -> Self {
        Pair {
            kept: f32::INFINITY,
            plain: 0.0,
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
struct Pairs {
    list: Vec<Pair>,
    map: BTreeMap<String, Pair>,
}

impl Default for Pairs {
    fn default() -> Self {
        Pairs {
            list: vec![Pair::default()],
            map: BTreeMap::from([("a".to_string(), Pair::default())]),
        }
    }
}

trait Saved:
    Serialize
    + serde::de::DeserializeOwned
    + JsonSchema
    + Default
    + Clone
    + std::fmt::Debug
    + Send
    + Sync
    + 'static
{
}

impl<T> Saved for T where
    T: Serialize
        + serde::de::DeserializeOwned
        + JsonSchema
        + Default
        + Clone
        + std::fmt::Debug
        + Send
        + Sync
        + 'static
{
}

fn hosted<P: Saved>(dir: &Path) -> Engine {
    let mut engine = Engine::builder()
        .project_root(dir)
        .components(|registry| registry.register::<Seen>("Seen"))
        .profile::<P>()
        .persist_profile()
        .build()
        .expect("boots");
    engine.load_inline_scene(HUB).unwrap();
    engine
}

fn held<P: Saved>(engine: &mut Engine) -> P {
    resource::<Profile<P>>(engine).get().clone()
}

fn save<P: Saved>(engine: &mut Engine) {
    resource::<Profile<P>>(engine).save();
    frame(engine);
}

fn assert_quiet(engine: &Engine, dir: &Path) {
    assert!(
        engine.profile_migration().is_clean(),
        "{:?}",
        engine.profile_migration()
    );
    assert!(engine.boot_warnings().is_empty());
    assert!(engine.profile_save_error().is_none());
    assert_eq!(told(engine), 0);
    assert_eq!(backups(dir), Vec::<String>::new());
}

#[test]
fn a_profile_infinity_the_type_reads_back_is_an_ordinary_value() {
    let dir = fresh_dir("survivor");
    let mut engine = hosted::<Endless>(&dir);
    assert_eq!(held::<Endless>(&mut engine).best, f32::INFINITY);
    save::<Endless>(&mut engine);
    assert!(read_profile(&dir).contains("best: null"));
    restart(&mut engine);
    switch(&mut engine);
    assert_eq!(held::<Endless>(&mut engine).best, f32::INFINITY);
    assert_quiet(&engine, &dir);
    drop(engine);

    let mut engine = hosted::<Endless>(&dir);
    assert_eq!(held::<Endless>(&mut engine).best, f32::INFINITY);
    assert_quiet(&engine, &dir);

    write_profile(&dir, "format: 1\nkind: profile\nbest: null\nruns: 4\n");
    let mut engine = hosted::<Endless>(&dir);
    let save = held::<Endless>(&mut engine);
    assert_eq!((save.best, save.runs), (f32::INFINITY, 4));
    assert_quiet(&engine, &dir);
}

#[test]
fn a_profile_infinity_of_the_other_sign_is_still_refused_and_carried() {
    let dir = fresh_dir("sign");
    let mut engine = hosted::<Endless>(&dir);
    save::<Endless>(&mut engine);
    let file = read_profile(&dir);
    resource::<Profile<Endless>>(&mut engine).get_mut().best = f32::NEG_INFINITY;
    save::<Endless>(&mut engine);
    assert_eq!(read_profile(&dir), file);
    assert!(engine.profile_save_error().is_some());
    restart(&mut engine);
    assert_eq!(held::<Endless>(&mut engine).best, f32::NEG_INFINITY);

    let Err(diagnostic) = Engine::builder()
        .profile::<EndlessDebt>()
        .project_root(&*dir)
        .build()
    else {
        panic!("a -inf the type reads back as +inf");
    };
    assert_eq!(diagnostic.code.as_str(), "L1326");
}

#[test]
fn a_profile_field_that_is_lost_does_not_hide_one_that_survives() {
    let dir = fresh_dir("pair");
    let mut engine = hosted::<Pair>(&dir);
    resource::<Profile<Pair>>(&mut engine).get_mut().plain = f32::INFINITY;
    save::<Pair>(&mut engine);
    let error = engine
        .profile_save_error()
        .expect("refused")
        .message
        .clone();
    assert!(
        error.contains("/plain") && !error.contains("/kept"),
        "{error}"
    );
    restart(&mut engine);
    let pair = held::<Pair>(&mut engine);
    assert_eq!((pair.kept, pair.plain), (f32::INFINITY, f32::INFINITY));

    write_profile(&dir, "format: 1\nkind: profile\nkept: null\nplain: null\n");
    let mut engine = hosted::<Pair>(&dir);
    let pair = held::<Pair>(&mut engine);
    assert_eq!((pair.kept, pair.plain), (f32::INFINITY, 0.0));
    assert_eq!(defaulted(&engine), ["plain"]);
}

#[test]
fn a_profile_list_or_map_judges_each_value_on_its_own() {
    let dir = fresh_dir("pairs");
    let mut engine = hosted::<Pairs>(&dir);
    {
        let save = resource::<Profile<Pairs>>(&mut engine).get_mut();
        let lost = Pair {
            kept: f32::INFINITY,
            plain: f32::INFINITY,
        };
        save.list = vec![lost.clone(), lost.clone()];
        save.map.insert("a".to_string(), lost);
    }
    save::<Pairs>(&mut engine);
    let error = engine
        .profile_save_error()
        .expect("refused")
        .message
        .clone();
    for named in ["/list/0/plain", "/list/1/plain", "/map/a/plain"] {
        assert!(error.contains(named), "{named}: {error}");
    }
    assert!(!error.contains("kept"), "{error}");
    restart(&mut engine);
    let save = held::<Pairs>(&mut engine);
    assert_eq!(save.list[1].plain, f32::INFINITY);
    assert_eq!(save.map["a"].kept, f32::INFINITY);

    write_profile(
        &dir,
        "format: 1\nkind: profile\nlist:\n  - kept: null\n    plain: null\nmap:\n  a:\n    kept: null\n    plain: null\n",
    );
    let mut engine = hosted::<Pairs>(&dir);
    let save = held::<Pairs>(&mut engine);
    for pair in [&save.list[0], &save.map["a"]] {
        assert_eq!((pair.kept, pair.plain), (f32::INFINITY, 0.0));
    }
    assert_eq!(defaulted(&engine), ["list.0.plain", "map.a.plain"]);
}

fn suspend_warnings(engine: &Engine) -> (u64, Vec<String>) {
    let entries = engine.reported_diagnostics().entries().iter();
    let warnings = entries.filter(|entry| entry.diagnostic.message.contains("suspended run"));
    warnings.fold((0, Vec::new()), |(times, mut messages), entry| {
        messages.push(entry.diagnostic.message.clone());
        (times + entry.times, messages)
    })
}

#[test]
fn a_suspend_tells_each_profile_field_it_cannot_hold_once() {
    let dir = fresh_dir("suspend-warning");
    let mut engine = boot(&dir);
    hold_unbounded(&mut engine);
    profile(&mut engine).get_mut().bonus = Some(f32::NAN);
    for _ in 0..3 {
        resource::<RunSave>(&mut engine).suspend();
        frame(&mut engine);
    }
    assert!(engine.run_save_error().is_none(), "the suspend goes on");
    let (times, messages) = suspend_warnings(&engine);
    assert_eq!(times, 1, "{messages:?}");
    for named in ["/best", "/bonus"] {
        assert!(messages[0].contains(named), "{messages:?}");
    }
    profile(&mut engine).save();
    frame(&mut engine);
    assert!(
        engine.profile_save_error().is_some(),
        "the save says its own"
    );
    assert_eq!(suspend_warnings(&engine).0, 1);
    assert_eq!(told(&engine), 2);

    *profile(&mut engine).get_mut() = Save::default();
    resource::<RunSave>(&mut engine).suspend();
    frame(&mut engine);
    profile(&mut engine).get_mut().best = f32::INFINITY;
    resource::<RunSave>(&mut engine).suspend();
    frame(&mut engine);
    assert_eq!(suspend_warnings(&engine).0, 2, "told again once mended");
}

#[test]
fn a_failed_restore_leaves_a_non_finite_profile_as_it_was() {
    let dir = fresh_dir("failed-restore");
    let mut engine = boot(&dir);
    let mut snapshot = match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => snapshot,
        other => panic!("{other:?}"),
    };
    let at = "/entities/0/components/Transform/translation/0";
    *snapshot.pointer_mut(at).expect(at) = serde_json::json!(1.0e39);
    let held = hold_unbounded(&mut engine);
    engine
        .execute(Command::EngineRestore(EngineRestoreParams { snapshot }))
        .unwrap_err();
    assert_eq!(shown(&mut engine), held);
}
