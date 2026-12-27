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
fn input_path(target: &str, share: usize) -> PathBuf {
    let binary = std::env::current_exe().expect("the test binary");
    let folder = binary.ancestors().nth(2).expect("the profile folder");
    let name = match share {
        0 => format!("{target}.bin"),
        _ => format!("{target}-{share}.bin"),
    };
    folder.join("fuzz-inputs").join(name)
}

/// Runs `target` on `threads` of its own, so that an input that hangs fails the test; at least
/// `floor` of its inputs have to get past its reader.
fn run(target: &str, inputs_run: usize, floor: usize, threads: usize) {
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

    let mut inputs = Inputs::new(target, without);
    let mut shares = vec![Vec::new(); threads];
    for iteration in 0..inputs_run {
        let mut input = Vec::new();
        inputs.next_into(&mut input);
        shares[iteration % threads].push((iteration, input));
    }
    let (done, results) = mpsc::channel();
    let start = Instant::now();
    for (share, inputs) in shares.into_iter().enumerate() {
        let at = input_path(target, share);
        std::fs::create_dir_all(at.parent().expect("a folder")).expect("the input folder");
        let done = done.clone();
        std::thread::spawn(move || {
            let mut taken = 0;
            for (iteration, input) in inputs {
                std::fs::write(&at, &input).expect("the input file");
                match panic::catch_unwind(AssertUnwindSafe(|| harness(&input))) {
                    Ok(accepted) => taken += usize::from(accepted),
                    Err(_) => return done.send(Err((iteration, at))),
                }
            }
            // The counts are the thread's own, so the shares add up.
            done.send(Ok((taken, useful_ok())))
        });
    }
    let (mut taken, mut useful) = (0, [0; USEFUL_KINDS.len()]);
    for _ in 0..threads {
        let left = DEADLINE.saturating_sub(start.elapsed());
        match results.recv_timeout(left) {
            Ok(Ok((of_share, ok))) => {
                taken += of_share;
                for (sum, count) in useful.iter_mut().zip(ok) {
                    *sum += count;
                }
            }
            Ok(Err((iteration, at))) => panic!(
                "{target}: iteration {iteration} failed, input at {}",
                at.display()
            ),
            Err(_) => panic!(
                "{target}: not done after {DEADLINE:?}, inputs at {}",
                input_path(target, 0).display()
            ),
        }
    }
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
    ($($target:ident: $count:literal, $floor:literal, $threads:literal,)*) => {
        $(
            #[test]
            fn $target() {
                run(stringify!($target), $count, $floor, $threads);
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
    scene_parse: 2000, 1, 1,
    protocol_envelope: 2000, 1, 1,
    frame_header: 2000, 1, 1,
    replay_reader: 2000, 1, 1,
    canonical_idempotence: 2000, 1, 1,
    kind_roundtrip: 2000, 1, 1,
    png_decode: 2000, 1, 1,
    wav_decode: 2000, 1, 1,
    restore_snapshot: 400, 20, 1,
    gltf_import: 2000, 120, 1,
    font_bake: 400, 1, 1,
    ogg_stream: 2000, 16, 1,
    ktx2_read: 2000, 37, 1,
    cube_lut: 2000, 19, 1,
    viewer_frame: 2000, 20, 1,
    commands: 300, 120, 1,
    run_save: 200, 25, 2,
    checkpoint_file: 200, 25, 2,
    player_files: 400, 17, 2,
}
