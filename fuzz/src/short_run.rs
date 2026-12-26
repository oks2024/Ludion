//! A short fixed run of every target, a part of `scripts/check.mjs`: inputs made from its own seeds,
//! the same each time, fewer of them for a target whose inputs are slow.

use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::{Once, mpsc};
use std::time::{Duration, Instant};

use crate::readers::{USEFUL_KINDS, useful_ok};
use crate::{Inputs, TARGETS};

/// A run that takes longer has met an input that does not end.
const DEADLINE: Duration = Duration::from_secs(300);

/// Where the input being run lies, under the build folder: it stays there when the run fails.
fn input_path(target: &str) -> PathBuf {
    let binary = std::env::current_exe().expect("the test binary");
    let folder = binary.ancestors().nth(2).expect("the profile folder");
    folder.join("fuzz-inputs").join(format!("{target}.bin"))
}

/// Runs `target`; at least `floor` of its inputs have to get past its reader.
fn run(target: &str, inputs_run: usize, floor: usize) {
    static NO_GPU: Once = Once::new();
    // SAFETY: every test passes here before it runs its target, and only `std` reads the
    // environment, under the lock `set_var` takes.
    NO_GPU.call_once(|| unsafe { std::env::set_var("LUDION_FORBID_GPU", "1") });
    // The restore of a damaged physics block can ask for terabytes and abort the process.
    let without: &[&str] = match target {
        "restore_snapshot" => &["physics.json"],
        _ => &[],
    };
    let harness = TARGETS
        .iter()
        .find(|(name, _)| *name == target)
        .expect("a target")
        .1;
    let path = input_path(target);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("the input folder");

    let mut inputs = Inputs::new(target, without);
    let (done, result) = mpsc::channel();
    let at = path.clone();
    // On a thread of its own, so that an input that hangs fails the test.
    std::thread::spawn(move || {
        let mut input = Vec::new();
        let mut taken = 0;
        for iteration in 0..inputs_run {
            inputs.next_into(&mut input);
            std::fs::write(&at, &input).expect("the input file");
            match panic::catch_unwind(AssertUnwindSafe(|| harness(&input))) {
                Ok(accepted) => taken += usize::from(accepted),
                Err(_) => return done.send(Err(iteration)),
            }
        }
        done.send(Ok((taken, useful_ok())))
    });
    let start = Instant::now();
    let (taken, useful) = match result.recv_timeout(DEADLINE) {
        Ok(Ok(done)) => done,
        Ok(Err(iteration)) => panic!(
            "{target}: iteration {iteration} failed, input at {}",
            path.display()
        ),
        Err(_) => panic!(
            "{target}: not done after {DEADLINE:?}, input at {}",
            path.display()
        ),
    };
    println!(
        "{target}: {taken} of {inputs_run} taken in {:.1?}",
        start.elapsed()
    );
    assert!(
        taken >= floor,
        "{target}: {taken} inputs taken, {floor} expected"
    );
    if target == "commands" {
        println!("{target}: Ok of {USEFUL_KINDS:?}: {useful:?}");
        for (kind, count) in USEFUL_KINDS.into_iter().zip(useful) {
            assert!(count > 0, "no `{kind}` command succeeded");
        }
    }
}

macro_rules! short_runs {
    ($($target:ident: $count:literal, $floor:literal,)*) => {
        $(
            #[test]
            fn $target() {
                run(stringify!($target), $count, $floor);
            }
        )*

        #[test]
        fn every_target_has_a_short_run() {
            let run = [$(stringify!($target)),*];
            let targets: Vec<_> = TARGETS.iter().map(|(name, _)| *name).collect();
            assert_eq!(run.as_slice(), targets.as_slice());
        }
    };
}

short_runs! {
    scene_parse: 2000, 1,
    protocol_envelope: 2000, 1,
    frame_header: 2000, 1,
    replay_reader: 2000, 1,
    canonical_idempotence: 2000, 1,
    kind_roundtrip: 2000, 1,
    png_decode: 2000, 1,
    wav_decode: 2000, 1,
    restore_snapshot: 400, 20,
    gltf_import: 2000, 120,
    font_bake: 400, 1,
    ogg_stream: 2000, 16,
    ktx2_read: 2000, 37,
    cube_lut: 2000, 19,
    viewer_frame: 2000, 20,
    commands: 300, 120,
}
