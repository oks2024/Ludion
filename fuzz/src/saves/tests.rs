//! The committed seeds of the save targets: how they are written, that each is taken, and how the
//! usual damage is refused.

use super::*;

fn corpus(target: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("corpus")
        .join(target)
}

fn seed(target: &str, name: &str) -> Vec<u8> {
    std::fs::read(corpus(target).join(name)).expect("a seed")
}

/// Every check, the second boot among them.
const WHOLE: Plan = Plan {
    repair: true,
    other_build: false,
    op: Op::Load,
    again: true,
};

#[test]
fn each_save_seed_is_taken() {
    type TakenBy = fn(&[u8], Plan) -> bool;
    let targets: [(&str, TakenBy, &[&str]); 3] = [
        ("run_save", run_save_on, &["suspend.json"]),
        (
            "checkpoint_file",
            checkpoint_on,
            &["disk.json", "named.json"],
        ),
        (
            "player_files",
            player_file_on,
            &[
                "bindings.yaml",
                // Written by hand: a number its field cannot hold, which no engine writes.
                "profile-overflow.yaml",
                "profile.yaml",
                "settings.yaml",
            ],
        ),
    ];
    for (target, taken, names) in targets {
        for name in names {
            let data = seed(target, name);
            assert!(data.len() < 50_000, "{name} is {} bytes", data.len());
            // Repaired: a seed of another build would be refused for that alone.
            assert!(taken(&data, WHOLE), "{target}/{name} is refused");
        }
        assert_eq!(tree(&corpus(target)).len(), names.len(), "{target}");
    }
}

/// The loaded world is the seed's: its entities, its frame and its random numbers.
fn assert_world_of(engine: &mut Engine, saved: &Value) {
    assert_eq!(entities(saved).len(), 2, "the seed's entities");
    let loaded = snapshot_of(engine);
    assert_eq!(entities(&loaded), entities(saved));
    for field in ["frame", "seed", "rng", "scene_name"] {
        assert!(!saved[field].is_null(), "the seed has no {field}");
        assert_eq!(loaded[field], saved[field], "{field}");
    }
}

#[test]
fn each_save_seed_loads_its_own_values() {
    let file = repaired_envelope(&seed("run_save", "suspend.json"));
    let scratch = Scratch::new("values");
    scratch.plant("save/suspend.json", &file);
    let mut engine = suspending(&scratch.root);
    resource::<RunSave>(&mut engine).resume();
    frame(&mut engine);
    assert_world_of(&mut engine, &saved_world(&file, "snapshot"));
    scratch.finish();

    for (name, rel) in [
        ("disk.json", "save/checkpoint.json"),
        ("named.json", "save/checkpoints/one.json"),
    ] {
        let file = repaired_envelope(&seed("checkpoint_file", name));
        let scratch = Scratch::new("values");
        scratch.plant(rel, &file);
        let mut engine = checkpointing(&scratch.root);
        let checkpoints = resource::<Checkpoints>(&mut engine);
        if name == "named.json" {
            checkpoints.load_file("one");
        } else {
            checkpoints.load_disk();
        }
        frame(&mut engine);
        assert_world_of(&mut engine, &saved_world(&file, "slot"));
        scratch.finish();
    }

    let scratch = Scratch::new("values");
    for name in ["profile.yaml", "settings.yaml", "bindings.yaml"] {
        let data = seed("player_files", name);
        let (which, file) = split_line(&data);
        scratch.plant(Doc::named(which).expect("a kind").rel(), file);
    }
    let mut engine = playing(&scratch.root);
    assert!(engine.boot_warnings().is_empty());
    assert_eq!(
        *resource::<Profile<Save>>(&mut engine).get(),
        seed_profile()
    );
    let view = engine
        .world()
        .resource::<SettingsView>()
        .expect("installed");
    assert_eq!(view.volume(Bus::Master), 0.8);
    assert_eq!(view.brightness(), 0.25);
    assert_eq!(view.rumble(), 0.5);
    assert!(view.subtitles());
    assert_eq!(view.language(), Some("fr"));
    let actions = resource::<Actions>(&mut engine);
    for (action, key) in SEED_KEYS {
        let bindings = actions.bindings(action).expect("an action");
        assert_eq!(bindings[0].key, Some(key), "{action}");
    }
    scratch.finish();
}

#[test]
fn a_profile_that_gives_up_a_value_at_load_is_backed_up_by_the_save() {
    let data = seed("player_files", "profile-overflow.yaml");
    let (_, file) = split_line(&data);
    let scratch = Scratch::new("given-up");
    scratch.plant(Doc::Profile.rel(), file);
    change_and_save(&mut playing(&scratch.root), Doc::Profile);
    scratch.written(Doc::Profile.rel(), file);
    scratch.assert_kept(file);
    scratch.finish();
}

/// The containers of a saved world: the target, the seed, where it goes and what runs it.
type Container = (
    &'static str,
    &'static str,
    &'static str,
    fn(&[u8], Plan) -> bool,
);

const CONTAINERS: [Container; 3] = [
    ("run_save", "suspend.json", "save/suspend.json", run_save_on),
    (
        "checkpoint_file",
        "disk.json",
        "save/checkpoint.json",
        checkpoint_on,
    ),
    (
        "checkpoint_file",
        "named.json",
        "save/checkpoints/one.json",
        checkpoint_on,
    ),
];

const OTHER_BUILD: Plan = Plan {
    other_build: true,
    ..WHOLE
};

/// An engine on `file`, planted under `rel`, and what a load of it answered.
fn load_planted(rel: &str, file: &[u8]) -> (Scratch, Engine, Option<RefusalKind>) {
    let scratch = Scratch::new("other-build");
    scratch.plant(rel, file);
    let run = rel == "save/suspend.json";
    let mut engine = if run {
        suspending(&scratch.root)
    } else {
        checkpointing(&scratch.root)
    };
    if run {
        resource::<RunSave>(&mut engine).resume();
    } else if rel == "save/checkpoint.json" {
        resource::<Checkpoints>(&mut engine).load_disk();
    } else {
        resource::<Checkpoints>(&mut engine).load_file("one");
    }
    frame(&mut engine);
    let refused = if run {
        match resource::<RunSave>(&mut engine).last_resume() {
            Some(ResumeOutcome::Resumed { .. }) => None,
            Some(ResumeOutcome::Refused { kind, .. }) => Some(*kind),
            outcome => panic!("{rel}: {outcome:?}"),
        }
    } else {
        match resource::<Checkpoints>(&mut engine).last_restore() {
            Some(RestoreOutcome::Restored { .. }) => None,
            Some(RestoreOutcome::Refused { kind, .. }) => Some(*kind),
            outcome => panic!("{rel}: {outcome:?}"),
        }
    };
    (scratch, engine, refused)
}

#[test]
fn a_seed_of_another_game_build_loads_its_own_values() {
    for (target, name, rel, taken) in CONTAINERS {
        let data = seed(target, name);
        assert!(taken(&data, OTHER_BUILD), "{name} is refused");
        let file = other_build_envelope(&data);
        let (scratch, mut engine, refused) = load_planted(rel, &file);
        assert_eq!(refused, None, "{name}");
        assert_world_of(&mut engine, &saved_world(&file, body_of_bytes(&file)));
        scratch.finish();
    }
}

fn body_of_bytes(file: &[u8]) -> &'static str {
    body_of(&serde_json::from_slice(file).expect("an envelope"))
}

#[test]
fn a_component_of_another_game_build_refuses_the_load_and_keeps_the_file() {
    for (target, name, rel, taken) in CONTAINERS {
        let mut file: Value =
            serde_json::from_slice(&seed(target, name)).expect("a seed is an envelope");
        let body = body_of(&file);
        file[body]["entities"][0]["components"]["Unbuilt"] = json!({});
        let data = serde_json::to_vec(&file).expect("JSON writes");
        assert!(!taken(&data, OTHER_BUILD), "{name} is taken");
        let file = other_build_envelope(&data);
        let (scratch, mut engine, refused) = load_planted(rel, &file);
        assert_eq!(refused, Some(RefusalKind::OtherBuild), "{name}");
        if rel == "save/suspend.json" {
            resource::<RunSave>(&mut engine).suspend();
        } else if rel == "save/checkpoint.json" {
            resource::<Checkpoints>(&mut engine).capture("held");
            resource::<Checkpoints>(&mut engine).persist("held");
        } else {
            resource::<Checkpoints>(&mut engine).persist_file("one", "after");
        }
        frame(&mut engine);
        scratch.assert_kept(&file);
        scratch.finish();

        // Deleted instead: a named file is the game's to delete, the others are kept.
        let (scratch, mut engine, refused) = load_planted(rel, &file);
        assert_eq!(refused, Some(RefusalKind::OtherBuild), "{name}");
        if rel == "save/suspend.json" {
            resource::<RunSave>(&mut engine).discard();
        } else if rel == "save/checkpoint.json" {
            resource::<Checkpoints>(&mut engine).discard_disk();
        } else {
            resource::<Checkpoints>(&mut engine).discard_file("one");
        }
        frame(&mut engine);
        assert!(!scratch.root.join(rel).exists(), "{name} is not discarded");
        if rel == "save/checkpoints/one.json" {
            assert!(!scratch.saves().values().any(|held| *held == file));
        } else {
            scratch.assert_kept(&file);
        }
        scratch.finish();
    }
}

/// What the profile seed holds.
fn seed_profile() -> Save {
    Save {
        runs: 7,
        name: "diver".to_string(),
        scale: 1.5,
        unlocked: vec!["lamp".to_string(), "rope".to_string()],
        best: BTreeMap::from([("reef".to_string(), 420)]),
        nested: Nested {
            depth: 3,
            label: "deep".to_string(),
        },
    }
}

/// The rebinds the bindings seed holds.
const SEED_KEYS: [(&str, Key); 2] = [("scan", Key::N), ("jump", Key::J)];

/// The member of an envelope that holds the saved world.
fn body_of(file: &Value) -> &'static str {
    if file["slot"].is_null() {
        "snapshot"
    } else {
        "slot"
    }
}

/// The damages of an envelope and the kind each is refused as.
fn damaged(file: &[u8]) -> [(&'static str, Vec<u8>, RefusalKind); 6] {
    let whole: Value = serde_json::from_slice(file).expect("an envelope");
    let changed = |change: fn(&mut Value)| {
        let mut file = whole.clone();
        change(&mut file);
        serde_json::to_vec(&file).expect("JSON writes")
    };
    [
        (
            "a wrong checksum",
            changed(|file| file["body_hash"] = json!("0000000000000000")),
            RefusalKind::Unreadable,
        ),
        (
            "a wrong head checksum over a right body",
            changed(|file| {
                let saved = serde_json::to_vec(&file[body_of(file)]).expect("JSON writes");
                file["body_hash"] = json!(WireHash::of_bytes(&saved).to_string());
                file["head_hash"] = json!("0000000000000000");
            }),
            RefusalKind::Unreadable,
        ),
        (
            "cut text",
            file[..file.len() / 2].to_vec(),
            RefusalKind::Unreadable,
        ),
        (
            "a newer format",
            changed(|file| file["format"] = json!(2)),
            RefusalKind::OtherBuild,
        ),
        (
            "another engine version",
            changed(|file| file["build"]["engine_version"] = json!("0.0.0-other")),
            RefusalKind::OtherBuild,
        ),
        (
            "a number above the f32 range",
            changed(|file| {
                let body = body_of(file);
                let walker = &mut file[body]["entities"][0]["components"]["Transform"];
                walker["translation"][0] = json!(1e39);
            }),
            RefusalKind::Unreadable,
        ),
    ]
}

#[test]
fn a_damaged_suspended_run_is_refused_by_its_kind() {
    let file = repaired_envelope(&seed("run_save", "suspend.json"));
    for (damage, bytes, expected) in damaged(&file) {
        let scratch = Scratch::new("kinds");
        scratch.plant("save/suspend.json", &bytes);
        let mut engine = suspending(&scratch.root);
        resource::<RunSave>(&mut engine).resume();
        frame(&mut engine);
        match resource::<RunSave>(&mut engine).last_resume() {
            Some(ResumeOutcome::Refused { kind, .. }) => assert_eq!(*kind, expected, "{damage}"),
            outcome => panic!("{damage}: {outcome:?}"),
        }
        resource::<RunSave>(&mut engine).suspend();
        frame(&mut engine);
        scratch.assert_kept(&bytes);
        scratch.finish();
    }
}

#[test]
fn a_damaged_checkpoint_is_refused_by_its_kind() {
    for name in ["disk.json", "named.json"] {
        let file = repaired_envelope(&seed("checkpoint_file", name));
        for (damage, bytes, expected) in damaged(&file) {
            let scratch = Scratch::new("kinds");
            let named = name == "named.json";
            let rel = if named {
                "save/checkpoints/one.json"
            } else {
                "save/checkpoint.json"
            };
            scratch.plant(rel, &bytes);
            let mut engine = checkpointing(&scratch.root);
            let checkpoints = resource::<Checkpoints>(&mut engine);
            // A disk slot refused at boot is moved aside: a later load finds no file.
            let at_boot = checkpoints.disk_refusal();
            if named {
                checkpoints.load_file("one");
            } else {
                checkpoints.load_disk();
            }
            frame(&mut engine);
            match resource::<Checkpoints>(&mut engine).last_restore() {
                Some(RestoreOutcome::Refused { kind, .. }) => {
                    assert_eq!(at_boot.unwrap_or(*kind), expected, "{name}: {damage}");
                }
                outcome => panic!("{name}: {damage}: {outcome:?}"),
            }
            let checkpoints = resource::<Checkpoints>(&mut engine);
            if named {
                checkpoints.persist_file("one", "after");
            } else {
                checkpoints.capture("held");
                checkpoints.persist("held");
            }
            frame(&mut engine);
            scratch.assert_kept(&bytes);
            scratch.finish();
        }
    }
}

/// Two damaged files, one after the other under one name, each met by a boot and written over:
/// both are still there.
fn assert_both_kept(rel: &str, damaged: [&[u8]; 2], write_over: impl Fn(&Path)) {
    let scratch = Scratch::new("twice");
    for file in damaged {
        scratch.plant(rel, file);
        write_over(&scratch.root);
    }
    for file in damaged {
        scratch.assert_kept(file);
    }
    scratch.finish();
}

fn two_envelopes(target: &str, name: &str) -> [Vec<u8>; 2] {
    let [wrong_checksum, _, cut, ..] = damaged(&repaired_envelope(&seed(target, name)));
    [wrong_checksum.1, cut.1]
}

#[test]
fn a_second_damaged_suspended_run_leaves_the_first_backup() {
    let [first, second] = two_envelopes("run_save", "suspend.json");
    assert_both_kept("save/suspend.json", [&first, &second], |root| {
        let mut engine = suspending(root);
        resource::<RunSave>(&mut engine).suspend();
        frame(&mut engine);
    });
}

#[test]
fn a_second_damaged_checkpoint_leaves_the_first_backup() {
    let [first, second] = two_envelopes("checkpoint_file", "disk.json");
    assert_both_kept("save/checkpoint.json", [&first, &second], |root| {
        let mut engine = checkpointing(root);
        let checkpoints = resource::<Checkpoints>(&mut engine);
        checkpoints.capture("held");
        checkpoints.persist("held");
        frame(&mut engine);
    });
    let [first, second] = two_envelopes("checkpoint_file", "named.json");
    assert_both_kept("save/checkpoints/one.json", [&first, &second], |root| {
        let mut engine = checkpointing(root);
        resource::<Checkpoints>(&mut engine).persist_file("one", "after");
        frame(&mut engine);
    });
}

#[test]
fn a_second_damaged_player_file_leaves_the_first_backup() {
    for doc in [Doc::Profile, Doc::Settings, Doc::Bindings] {
        assert_both_kept(doc.rel(), [b"format: [\n", b"kind: nope\n"], |root| {
            change_and_save(&mut playing(root), doc);
        });
    }
}

fn write_seed(target: &str, name: &str, first_line: &str, file: &Path) {
    let mut bytes = first_line.as_bytes().to_vec();
    bytes.extend(std::fs::read(file).expect("the written file"));
    std::fs::create_dir_all(corpus(target)).expect("the corpus folder");
    std::fs::write(corpus(target).join(name), bytes).expect("the seed");
}

/// `cargo test --manifest-path fuzz/Cargo.toml --lib --locked write_the_save_seeds -- --ignored`
#[test]
#[ignore = "writes the committed seeds"]
fn write_the_save_seeds() {
    let scratch = Scratch::new("seeds");
    let at = |rel: &str| scratch.root.join(rel);

    let mut engine = suspending(&scratch.root);
    for _ in 0..3 {
        frame(&mut engine);
    }
    resource::<RunSave>(&mut engine).suspend();
    frame(&mut engine);
    write_seed("run_save", "suspend.json", "", &at("save/suspend.json"));

    let mut engine = checkpointing(&scratch.root);
    for _ in 0..3 {
        frame(&mut engine);
    }
    let checkpoints = resource::<Checkpoints>(&mut engine);
    checkpoints.capture("held");
    checkpoints.persist("held");
    checkpoints.persist_file("one", "after the first room");
    frame(&mut engine);
    let (disk, named) = ("save/checkpoint.json", "save/checkpoints/one.json");
    write_seed("checkpoint_file", "disk.json", "", &at(disk));
    write_seed("checkpoint_file", "named.json", "", &at(named));

    let mut engine = playing(&scratch.root);
    let save = resource::<Profile<Save>>(&mut engine);
    *save.get_mut() = seed_profile();
    save.save();
    let settings = resource::<Settings>(&mut engine);
    settings.request_master_volume(0.8);
    settings.request_brightness(0.25);
    settings.request_rumble(0.5);
    settings.request_subtitles(true);
    settings.request_language("fr");
    settings.save();
    let actions = resource::<Actions>(&mut engine);
    for (action, key) in SEED_KEYS {
        let binding = BindingDoc {
            key: Some(key),
            ..BindingDoc::default()
        };
        actions.rebind(action, 0, binding).expect("a rebind");
    }
    actions.save();
    frame(&mut engine);
    for (first_line, name, rel) in [
        ("profile\n", "profile.yaml", "save/profile.yaml"),
        ("settings\n", "settings.yaml", "save/settings.yaml"),
        ("bindings\n", "bindings.yaml", "save/input-bindings.yaml"),
    ] {
        write_seed("player_files", name, first_line, &at(rel));
    }
    scratch.finish();
}
