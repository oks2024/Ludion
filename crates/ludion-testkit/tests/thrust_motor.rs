//! The gallery `thrust-motor` scene's CPU proofs: under `common::thrust_builder` three bodies of one
//! `ThrustMotor` tuning each go round their pillars, one of them bouncing off a bumper every lap, with
//! a per-tick `WorldHash` trace that a second machine must reproduce.

mod common;

use std::path::PathBuf;

use common::{THRUST_LANES, THRUST_LAP, THRUST_TICKS};
use ludion::prelude::{MotorLeanState, PhysicsWorld, Velocity};
use ludion_core::codes::CODES;
use ludion_core::ids::EntityId;
use ludion_core::math::{euler_xyz_degrees_to_quat, quat_rotate};
use ludion_ecs::World;
use ludion_engine::diagnostics::Diagnostics;
use ludion_engine::{Engine, Name, Transform};

const TICKS: usize = THRUST_TICKS as usize;
const LAP: usize = THRUST_LAP as usize;
/// Ticks the bodies get to reach their path.
const SETTLE: usize = 120;
/// How far each body may be from its path point once settled, in metres: held, free, sprung.
const PATH_BOUND: [f32; 3] = [4.0, 1.0, 4.0];
/// The z of the pillars, and how near in z a body counts as beside one.
const PILLAR_Z: f32 = 5.7;
const BESIDE: f32 = 1.5;
/// How far in x a body is from the lane centre when it passes clear of a pillar's side.
const CLEAR: f32 = 1.5;
const SPRUNG_AT: f32 = 1.2;
const MAX_OFFSET: f32 = 1.0;

fn gallery_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/gallery")
}

fn scene_path() -> PathBuf {
    gallery_root().join(common::THRUST_SCENE)
}

fn build() -> Engine {
    let mut engine = common::thrust_builder()
        .project_root(gallery_root())
        .build()
        .expect("the thrust engine builds");
    engine
        .load_inline_scene(&std::fs::read_to_string(scene_path()).expect("the committed scene"))
        .expect("the committed scene loads");
    engine
}

fn named(world: &mut World, wanted: &str) -> EntityId {
    world
        .query_ids::<(&Name,)>()
        .find(|(_, (name,))| name.0 == wanted)
        .map(|(id, _)| id)
        .unwrap_or_else(|| panic!("no entity named {wanted}"))
}

/// What one body did on one tick.
#[derive(Default)]
struct Sample {
    at: [f32; 3],
    /// The speed along the body's own right, in m/s.
    sideways: f32,
    /// The roll of its pivot, in degrees.
    roll: f32,
    /// The obstacles met: name, impact speed and the velocity along the normal afterwards.
    contacts: Vec<(String, f32, f32)>,
    stuck: bool,
}

/// The bodies' samples per tick, in the order of [`THRUST_LANES`].
fn observe(engine: &mut Engine) -> Vec<[Sample; 3]> {
    let names: Vec<(EntityId, String)> = engine
        .world_mut()
        .query_ids::<(&Name,)>()
        .map(|(id, (name,))| (id, name.0.clone()))
        .collect();
    (0..TICKS)
        .map(|_| {
            engine.advance_live();
            let world = engine.world();
            let physics = world
                .resource::<PhysicsWorld>()
                .expect("the scene has physics");
            std::array::from_fn(|i| {
                let body = THRUST_LANES[i].0;
                let pose = world.get::<Transform>(body).unwrap().unwrap();
                let rotation = euler_xyz_degrees_to_quat(pose.rotation);
                let right = quat_rotate(rotation, [1.0, 0.0, 0.0]);
                let velocity = world
                    .get::<Velocity>(body)
                    .unwrap()
                    .map_or([0.0; 3], |v| v.linear);
                // The lean pivot is the entity after its body.
                let pivot = EntityId::new(body.index() + 1, 0);
                let roll = world
                    .get::<MotorLeanState>(pivot)
                    .unwrap()
                    .map_or(0.0, |lean| lean.roll_deg);
                let report = physics.thrust_report(body);
                let contacts = report.map_or_else(Vec::new, |report| {
                    report
                        .contacts
                        .iter()
                        .map(|contact| {
                            let name = names
                                .iter()
                                .find(|(id, _)| *id == contact.entity)
                                .map_or_else(String::new, |(_, name)| name.clone());
                            let after =
                                (0..3).map(|k| report.velocity[k] * contact.normal[k]).sum();
                            (name, contact.impact_speed, after)
                        })
                        .collect()
                });
                Sample {
                    at: pose.translation,
                    sideways: (0..3).map(|k| velocity[k] * right[k]).sum(),
                    roll,
                    contacts,
                    stuck: report.is_some_and(|report| report.stuck),
                }
            })
        })
        .collect()
}

fn assert_no_diagnostics(engine: &Engine) {
    let diagnostics = engine.world().resource::<Diagnostics>().unwrap();
    for entry in CODES {
        let reported: Vec<&str> = diagnostics.reported(entry.code).collect();
        assert!(reported.is_empty(), "{}: {reported:?}", entry.code);
    }
}

#[test]
fn the_bodies_go_round_their_pillars_every_lap() {
    let mut engine = build();
    let seen = observe(&mut engine);
    for (i, (body, lane)) in THRUST_LANES.into_iter().enumerate() {
        let worst = (SETTLE..TICKS)
            .map(|tick| {
                let at = seen[tick][i].at;
                let goal = common::eight(lane, tick as u64);
                ((at[0] - goal[0]).powi(2) + (at[2] - goal[2]).powi(2)).sqrt()
            })
            .fold(0.0, f32::max);
        assert!(worst < PATH_BOUND[i], "{body:?} is {worst} m off its path");
        for lap in 0..2 {
            for pillar in [PILLAR_Z, -PILLAR_Z] {
                let beside: Vec<f32> = (lap * LAP..(lap + 1) * LAP)
                    .filter(|&tick| (seen[tick][i].at[2] - pillar).abs() < BESIDE)
                    .map(|tick| seen[tick][i].at[0] - lane)
                    .collect();
                let low = beside.iter().copied().fold(f32::MAX, f32::min);
                let high = beside.iter().copied().fold(f32::MIN, f32::max);
                assert!(
                    low < -CLEAR && high > CLEAR,
                    "{body:?} passes both sides of the pillar at z {pillar} in lap {lap}: {low} .. {high}"
                );
            }
        }
        assert!(
            seen.iter().all(|tick| !tick[i].stuck),
            "{body:?} is never stuck"
        );
    }
    assert_no_diagnostics(&engine);
}

#[test]
fn each_tuning_shows_what_it_is_for() {
    let mut engine = build();
    let seen = observe(&mut engine);
    let range = |i: usize, f: fn(&Sample) -> f32| {
        seen.iter()
            .map(|tick| f(&tick[i]))
            .fold((f32::MAX, f32::MIN), |(low, high), v| {
                (low.min(v), high.max(v))
            })
    };
    let (held, free, sprung) = (0, 1, 2);
    assert!(
        seen.iter()
            .all(|tick| tick[held].at[1].to_bits() == 0.5_f32.to_bits()),
        "held stays on its plane, bit for bit"
    );
    let (low, high) = range(free, |s| s.at[1]);
    let side = range(free, |s| s.sideways.abs()).1;
    assert!(high - low > 2.0, "free climbs and dives: {low} .. {high}");
    assert!(side > 1.0, "free moves sideways: {side}");

    let (low, high) = range(sprung, |s| s.at[1]);
    let offset = (high - SPRUNG_AT).max(SPRUNG_AT - low);
    assert!(offset > 0.3, "sprung leaves its plane: {offset}");
    assert!(
        offset <= MAX_OFFSET + 1e-5,
        "sprung stays in reach: {offset}"
    );

    for (i, (body, _)) in THRUST_LANES.into_iter().enumerate() {
        let (low, high) = range(i, |s| s.roll);
        assert!(
            low < -10.0 && high > 10.0,
            "{body:?} rolls both ways: {low} .. {high}"
        );
    }
    for i in [held, free] {
        assert!(
            seen.iter().all(|tick| tick[i].contacts.is_empty()),
            "body {i} meets nothing"
        );
    }
}

#[test]
fn the_sprung_body_bounces_off_the_bumper_every_lap() {
    let mut engine = build();
    named(engine.world_mut(), "bumper");
    let seen = observe(&mut engine);
    for lap in 0..2 {
        assert!(
            seen[lap * LAP..(lap + 1) * LAP]
                .iter()
                .any(|sample| sample[2]
                    .contacts
                    .iter()
                    .any(|(name, impact, after)| name == "bumper"
                        && *impact > 0.5
                        && *after > 0.0)),
            "lap {lap} bounces off the bumper"
        );
    }
}

/// One `<tick:04> <hash:016x>` line per tick.
fn run(n: usize) -> Vec<String> {
    let mut engine = build();
    (0..n)
        .map(|tick| {
            engine.advance_live();
            let hash = engine.world_hash().unwrap().as_u64();
            format!("{tick:04} {hash:016x}")
        })
        .collect()
}

#[test]
fn two_runs_have_the_same_trace() {
    assert_eq!(run(LAP), run(LAP));
}

#[test]
fn the_run_matches_the_committed_cross_arch_trace() {
    let trace = run(LAP);
    let path = scene_path().with_extension("trace.txt");
    if ludion_core::bless::bless_requested() {
        let header = "\
# Per-tick WorldHash of the thrust-motor scene, stepped under the thrust_builder driver\n\
# (crates/ludion-testkit/tests/common/mod.rs), over one lap of the figure eight.\n\
# Recorded with: LUDION_BLESS=1 cargo nextest run -p ludion-testkit --test thrust_motor -E 'test(/committed_cross_arch_trace/)'\n\
# Recorded on an unpinned Apple-silicon Mac; the RTX 3090 and the M4 must reproduce this file\n\
# byte-identically; a mismatch is a finding, never re-record to pass.\n";
        std::fs::write(&path, format!("{header}{}\n", trace.join("\n")))
            .expect("the gallery directory is committed");
        return;
    }
    let text = std::fs::read_to_string(&path).expect("the committed trace");
    let committed: Vec<&str> = text
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .collect();
    assert_eq!(committed.len(), LAP, "the committed trace covers one lap");
    for (tick, (actual, expected)) in trace.iter().zip(&committed).enumerate() {
        assert_eq!(actual, expected, "the trace diverges at tick {tick}");
    }
    let mut distinct: Vec<&String> = trace.iter().collect();
    distinct.sort_unstable();
    distinct.dedup();
    assert!(distinct.len() > LAP / 2, "the run barely changes state");
}
