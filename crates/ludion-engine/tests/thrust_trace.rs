//! The `thrust` trace channel: one line per `ThrustMotor` entity per tick, the report only when a
//! `move_thrust` call succeeded, the same bytes on every run, and no trace of having been traced.

use std::path::PathBuf;

use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::components::{Name, Transform};
use ludion_engine::{
    Engine, LeanRecord, ThrustContactRecord, ThrustRecord, ThrustReportRecord, TraceChannel,
    TraceRecord, move_thrust, trace, write_jsonl,
};
use ludion_physics::{MotorLeanState, ThrustIntent, ThrustLinear, ThrustTurn};
use ludion_protocol::{Command, ResponseBody};
use ludion_sim::InputScript;
use ludion_spatial::Velocity;

const TICKS: u64 = 90;
/// The entities that carry a `ThrustMotor`, in id order.
const MOTORS: [&str; 4] = ["turner", "sprung", "leaner", "idle"];

fn block(v: [f32; 3], indent: usize) -> String {
    let pad = " ".repeat(indent);
    v.iter().map(|c| format!("\n{pad}- {c:?}")).collect()
}

fn entity(name: &str, at: [f32; 3]) -> String {
    format!(
        "  - name: {name}
    components:
      Transform:
        translation:{}
",
        block(at, 10)
    )
}

fn motor_sphere(name: &str, at: [f32; 3], motor: &str) -> String {
    format!(
        "{}      Collider:
        shape:
          sphere:
            radius: 0.5
        body: kinematic
      ThrustMotor:
        acceleration: 20.0
{motor}",
        entity(name, at)
    )
}

fn wall(name: &str, at: [f32; 3], tag: &str) -> String {
    format!(
        "{}      Collider:
        shape:
          box:
            half_extents:{}
        body: static
{tag}",
        entity(name, at),
        block([3.0, 3.0, 0.5], 14)
    )
}

/// A body that turns into a tagged wall, a sprung one that meets an untagged wall, one with a
/// leaning child and one nothing drives.
fn scene() -> String {
    let spring = "        plane:
          axes: xz
          at: 0.25
          spring:
            response: 4.0
            max_offset: 1.0
";
    let entities = [
        motor_sphere("turner", [0.0, 0.0, 0.0], ""),
        motor_sphere("sprung", [20.0, 0.75, 0.0], spring),
        motor_sphere("leaner", [-20.0, 0.0, 0.0], ""),
        format!(
            "{}      Parent:
        index: 2
        generation: 0
      MotorLean: {{}}
",
            entity("pivot", [0.0, 0.4, 0.0])
        ),
        motor_sphere("idle", [40.0, 0.0, 0.0], ""),
        wall(
            "brick_wall",
            [0.0, 0.0, -4.0],
            "      SurfaceTag:\n        surface: brick\n",
        ),
        wall("bare_wall", [20.0, 0.0, -4.0], ""),
    ]
    .concat();
    format!(
        "format: 1\nseed: 5\nphysics:\n  space: free\n  surfaces:\n    - brick\nentities:\n{entities}"
    )
}

fn named(world: &mut World, wanted: &str) -> EntityId {
    world
        .query_ids::<(&Name,)>()
        .find(|(_, (name,))| name.0 == wanted)
        .map(|(id, _)| id)
        .unwrap_or_else(|| panic!("no entity `{wanted}`"))
}

/// The ticks on which the driving system makes its calls.
fn driven(tick: u64) -> bool {
    tick % 10 != 7
}

fn drive(world: &mut World, ctx: &SystemCtx) {
    if !driven(ctx.frame.as_u64()) {
        return;
    }
    for (name, yaw) in [("turner", 0.1), ("sprung", 0.0), ("leaner", 0.5)] {
        let body = named(world, name);
        let intent = ThrustIntent {
            linear: ThrustLinear::Axes {
                forward: 1.0,
                right: 0.0,
                up: 0.0,
            },
            turn: ThrustTurn::Rates {
                pitch: 0.0,
                yaw,
                roll: 0.0,
            },
        };
        let _ = move_thrust(world, body, intent);
    }
}

fn booted(name: &str) -> Engine {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("ludion-thrust-trace-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut engine = Engine::builder()
        .project_root(dir)
        .system("drive", drive)
        .build()
        .expect("boots");
    engine.load_inline_scene(&scene()).unwrap();
    engine
}

fn step(engine: &mut Engine, channels: &[TraceChannel]) -> Vec<TraceRecord> {
    trace(engine, &InputScript::new(), 1, channels).unwrap()
}

fn thrust_of(record: TraceRecord) -> ThrustRecord {
    match record {
        TraceRecord::Thrust(record) => record,
        other => panic!("expected a thrust line, got {other:?}"),
    }
}

fn line(record: ThrustRecord) -> String {
    serde_json::to_string(&TraceRecord::Thrust(record)).unwrap()
}

#[test]
fn a_thrust_line_with_a_contact_leads_with_channel_and_flattens_the_report() {
    let record = ThrustRecord {
        tick: 7,
        entity: "body".into(),
        position: [1.0, 0.5, -2.0],
        forward: [0.0, 0.0, -1.0],
        up: [0.0, 1.0, 0.0],
        offset: Some(0.5),
        report: Some(ThrustReportRecord {
            velocity: [0.0, 0.0, -4.0],
            angular_velocity: [0.0, 1.5, 0.0],
            speed: 4.0,
            moved: [0.0, 0.0, -0.0625],
            contacts: vec![ThrustContactRecord {
                entity: "wall".into(),
                point: [1.0, 0.5, -3.0],
                normal: [0.0, 0.0, 1.0],
                impact_speed: 4.0,
                surface: Some("brick".into()),
            }],
            stuck: false,
            turn_blocked: false,
        }),
        leans: vec![LeanRecord {
            entity: "pivot".into(),
            roll_deg: 12.5,
            pitch_deg: -1.5,
        }],
    };
    assert_eq!(
        line(record),
        r#"{"channel":"thrust","tick":7,"entity":"body","position":[1.0,0.5,-2.0],"forward":[0.0,0.0,-1.0],"up":[0.0,1.0,0.0],"offset":0.5,"velocity":[0.0,0.0,-4.0],"angular_velocity":[0.0,1.5,0.0],"speed":4.0,"moved":[0.0,0.0,-0.0625],"contacts":[{"entity":"wall","point":[1.0,0.5,-3.0],"normal":[0.0,0.0,1.0],"impact_speed":4.0,"surface":"brick"}],"stuck":false,"turn_blocked":false,"leans":[{"entity":"pivot","roll_deg":12.5,"pitch_deg":-1.5}]}"#
    );
}

#[test]
fn a_thrust_line_without_a_report_keeps_only_the_pose() {
    let record = ThrustRecord {
        tick: 0,
        entity: "body".into(),
        position: [1.0, 0.5, -2.0],
        forward: [0.0, 0.0, -1.0],
        up: [0.0, 1.0, 0.0],
        offset: None,
        report: None,
        leans: Vec::new(),
    };
    assert_eq!(
        line(record),
        r#"{"channel":"thrust","tick":0,"entity":"body","position":[1.0,0.5,-2.0],"forward":[0.0,0.0,-1.0],"up":[0.0,1.0,0.0]}"#
    );
}

#[test]
fn thrust_lines_follow_the_motors_tick_by_tick() {
    let mut engine = booted("run");
    let ids = MOTORS.map(|name| named(engine.world_mut(), name));
    assert!(ids.is_sorted());
    let pivot = named(engine.world_mut(), "pivot");
    let mut surfaces = std::collections::BTreeSet::new();
    let mut heading = [0.0, 0.0, -1.0];
    let mut leaned = false;
    for tick in 0..TICKS {
        let lines: Vec<ThrustRecord> = step(&mut engine, &[TraceChannel::Thrust])
            .into_iter()
            .map(thrust_of)
            .collect();
        let names: Vec<&str> = lines.iter().map(|line| line.entity.as_str()).collect();
        assert_eq!(names, MOTORS, "tick {tick}");
        let world = engine.world();
        for (line, id) in lines.iter().zip(ids) {
            let at = format!("tick {tick}, {}", line.entity);
            assert_eq!(line.tick, tick);
            let pose = world.get::<Transform>(id).unwrap().unwrap();
            assert_eq!(line.position, pose.translation, "{at}");
            // The first tick has no physics world yet, so its calls fail.
            let reported = tick > 0 && driven(tick) && line.entity != "idle";
            assert_eq!(line.report.is_some(), reported, "{at}");
            if let Some(report) = &line.report {
                let velocity = world.get::<Velocity>(id).unwrap().unwrap();
                assert_eq!(report.velocity, velocity.linear, "{at}");
                for contact in &report.contacts {
                    surfaces.insert((contact.entity.clone(), contact.surface.clone()));
                }
            }
            let offset = (line.entity == "sprung").then(|| pose.translation[1] - 0.25);
            assert_eq!(line.offset, offset, "{at}");
            if line.entity == "leaner" {
                let state = world.get::<MotorLeanState>(pivot).unwrap();
                let want: Vec<LeanRecord> = state
                    .map(|state| LeanRecord {
                        entity: "pivot".into(),
                        roll_deg: state.roll_deg,
                        pitch_deg: state.pitch_deg,
                    })
                    .into_iter()
                    .collect();
                assert_eq!(line.leans, want, "{at}");
                leaned |= line.leans.iter().any(|lean| lean.roll_deg.abs() > 1.0);
            } else {
                assert!(line.leans.is_empty(), "{at}");
            }
        }
        heading = lines[0].forward;
        assert!((lines[0].up[1] - 1.0).abs() < 1e-4, "{:?}", lines[0].up);
    }
    assert!(heading[0] < -0.1, "the turner turned left: {heading:?}");
    assert!(leaned, "the leaner never leaned");
    assert_eq!(
        surfaces.into_iter().collect::<Vec<_>>(),
        [
            ("bare_wall".to_string(), None),
            ("brick_wall".to_string(), Some("brick".to_string())),
        ]
    );
}

fn jsonl(name: &str) -> Vec<u8> {
    let mut engine = booted(name);
    let records = trace(
        &mut engine,
        &InputScript::new(),
        TICKS,
        &[TraceChannel::Thrust],
    )
    .unwrap();
    let mut out = Vec::new();
    write_jsonl(&records, &mut out).unwrap();
    out
}

#[test]
fn two_thrust_traces_are_the_same_bytes() {
    let first = jsonl("first");
    assert!(!first.is_empty());
    assert_eq!(first, jsonl("second"));
}

#[test]
fn the_thrust_trace_is_the_same_at_one_and_eight_threads() {
    #[allow(clippy::disallowed_methods)]
    let [one, eight] = std::thread::scope(|scope| {
        [(1, "t1"), (8, "t8")]
            .map(|(n, name)| scope.spawn(move || par::with_threads(n, || jsonl(name))))
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
            })
    });
    assert_eq!(one, eight);
}

fn hashes_and_snapshot(name: &str, channels: &[TraceChannel]) -> (Vec<u64>, Vec<u8>) {
    let mut engine = booted(name);
    let hashes = (0..TICKS)
        .map(|_| {
            step(&mut engine, channels);
            engine.world_hash().unwrap().as_u64()
        })
        .collect();
    let snapshot = match engine.execute(Command::EngineSnapshot).unwrap().body {
        ResponseBody::Snapshot { snapshot } => serde_json::to_vec(&snapshot).unwrap(),
        other => panic!("expected a snapshot, got {other:?}"),
    };
    (hashes, snapshot)
}

#[test]
fn tracing_thrust_never_perturbs_the_hash_or_snapshot() {
    let (hashes, snapshot) = hashes_and_snapshot("traced", &[TraceChannel::Thrust]);
    let (plain_hashes, plain_snapshot) = hashes_and_snapshot("plain", &[]);
    assert_eq!(hashes, plain_hashes, "per-tick hashes");
    assert_eq!(snapshot, plain_snapshot, "snapshot bytes");
}

#[test]
fn the_thrust_channel_parses_and_is_named_by_the_unknown_channel_error() {
    assert_eq!("thrust".parse(), Ok(TraceChannel::Thrust));
    let error = "thrusters".parse::<TraceChannel>().unwrap_err();
    assert!(error.contains("`thrust`,"), "{error}");
}
