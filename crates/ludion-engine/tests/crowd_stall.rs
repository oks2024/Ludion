//! The motor stall check: whether any marcher stops in the crowd fight or in a small scene, and
//! what each run showed. Parry's capsule-versus-cuboid answers lost precision on a large box and
//! stalled motors; the motor now answers that pair in closed form, and
//! `crowd_stall_one_motor_walks` holds the first stalled pose walking.
//!
//! - **One soldier.** Runs a crowd fight for 1,400 ticks — the check config
//!   (`CrowdConfig::check(Motors::All).fighting()`, `crowd_stall_check`) or the crowd bench's
//!   (`CrowdConfig::bench(Motors::All).fighting()`, `crowd_stall_bench_check`) — and finds every marcher that walks 0.5 m or less in some 96-tick window from tick 100.
//!   For the earliest, it saves the `Transform`, `CharacterMotorState` and requested displacement
//!   from just before it stops, then replays that one move for 120 ticks on a one-motor scene with
//!   the crowd's floor, physics block and motor, with and without the saved motor state.
//! - **Many soldiers.** 500 motors walk straight back and forth 30 m along z with no navigation for
//!   4,000 ticks, changing one thing per arm: the downward push, the floor, the speed, the spacing
//!   and where on the floor they walk. A stall is 0.5 m or less in 96 ticks; windows near a turn
//!   are skipped.
//!
//! Prints a table and writes `target/crowd-stall-<os>.json` (`crowd-stall-bench-<os>.json` for the
//! bench config). CPU only; ignored by default. Run it in
//! release:
//!
//! ```text
//! cargo test -p ludion-engine --release --test it -- crowd_stall --ignored --nocapture
//! ```

use std::path::Path;

use ludion_components::{Name, NavSteering};
use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use ludion_engine::{Engine, Transform, move_characters};
use ludion_physics::{CharacterMotor, CharacterMotorState, MotorError, MoveReport, PhysicsWorld};
use serde_json::{Value, json};

use crate::crowd_bench::{WARMUP_TICKS, marchers, xz};
use crate::crowd_driver::{CrowdConfig, MAP, Motors, builder, scene};
use crate::crowd_scene::{FIGHT_WATCH, MARCH_MIN};

const SCHEMA_VERSION: u32 = 1;
/// The check config's crowd run that finds the stalls, and the first tick a window may start on;
/// the bench config watches the crowd bench's measured frames instead.
const TRACE_TICKS: usize = 1400;
const WATCH_FROM: usize = 100;
const BENCH_MEASURED: usize = 1200;
/// Asked speeds under this, in m/s, count as the navigation standing the marcher still.
const STANDING: f32 = 0.1;
/// A tick that moves a soldier less than this counts as stopped.
const STOPPED: f32 = 0.005;
/// The crowd's downward push per tick, in metres.
const PUSH: f32 = 0.1;
const REPLAY_TICKS: usize = 120;

const FIELD_MOTORS: usize = 500;
const FIELD_COLUMNS: usize = 50;
const FIELD_TICKS: usize = 4000;
const LEG: f32 = 30.0;
const SPEED: f32 = 4.0;
/// Windows that start this many ticks either side of a turn are skipped.
const TURN_MARGIN: usize = 2;
/// The traced soldiers' area: the field's centre on z for the position arm.
const TRACED_Z: f32 = 70.0;

const HEAD: &str = "format: 1\nseed: 1\nphysics:\n  space: free\n  layers:\n    - name: agents\n      ignores:\n        - agents\nentities:\n";
const MOTOR: &str =
    "      CharacterMotor:\n        radius: 0.28\n        height: 1.6\n        layer: agents\n";

/// The floor under the motors.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Floor {
    /// The crowd's: one 512 m box, 1 m thick.
    Box,
    /// 32 m tiles, 1 m thick.
    Tiles,
    /// One 512 m box, 2 m thick.
    Thick,
}

impl Floor {
    fn label(self) -> &'static str {
        match self {
            Floor::Box => "one 512 m box",
            Floor::Tiles => "32 m tiles",
            Floor::Thick => "one 2 m thick box",
        }
    }

    /// The floor entities, each a cube mesh and a static box collider with its top at y = 0.
    fn text(self) -> String {
        let solid = |name: String, at: [f32; 3], size: [f32; 3]| {
            format!(
                "  - name: {name}\n    components:\n      Transform:\n        translation:\n          - {:?}\n          - {:?}\n          - {:?}\n        rotation:\n          - 0.0\n          - 0.0\n          - 0.0\n        scale:\n          - {:?}\n          - {:?}\n          - {:?}\n      Mesh:\n        shape: cube\n        color:\n          - 0.42\n          - 0.44\n          - 0.4\n          - 1.0\n      Collider:\n        shape:\n          box:\n            half_extents:\n              - {:?}\n              - {:?}\n              - {:?}\n        body: static\n",
                at[0],
                at[1],
                at[2],
                size[0],
                size[1],
                size[2],
                size[0] / 2.0,
                size[1] / 2.0,
                size[2] / 2.0
            )
        };
        match self {
            Floor::Box => solid("floor".into(), [0.0, -0.5, 0.0], [MAP, 1.0, MAP]),
            Floor::Thick => solid("floor".into(), [0.0, -1.0, 0.0], [MAP, 2.0, MAP]),
            Floor::Tiles => {
                let n = (MAP / TILE) as usize;
                let mut out = String::new();
                for i in 0..n {
                    for j in 0..n {
                        let at = [
                            -MAP / 2.0 + TILE * (i as f32 + 0.5),
                            -0.5,
                            -MAP / 2.0 + TILE * (j as f32 + 0.5),
                        ];
                        out += &solid(format!("floor-{i}-{j}"), at, [TILE, 1.0, TILE]);
                    }
                }
                out
            }
        }
    }

    /// The floor entity's name under `at`.
    fn under(self, at: [f32; 3]) -> String {
        match self {
            Floor::Box | Floor::Thick => "floor".into(),
            Floor::Tiles => {
                let cell = |v: f32| ((v + MAP / 2.0) / TILE).floor() as usize;
                format!("floor-{}-{}", cell(at[0]), cell(at[2]))
            }
        }
    }
}

const TILE: f32 = 32.0;

fn named(engine: &Engine, wanted: &str) -> EntityId {
    let world = engine.world();
    world
        .entities()
        .find(|&e| {
            world
                .get::<Name>(e)
                .ok()
                .flatten()
                .is_some_and(|n| n.0 == wanted)
        })
        .unwrap_or_else(|| panic!("the scene has a `{wanted}`"))
}

fn motors(world: &mut World) -> Vec<EntityId> {
    let mut ids: Vec<EntityId> = world
        .query_ids::<(&CharacterMotor,)>()
        .map(|(id, _)| id)
        .collect();
    ids.sort();
    ids
}

fn length(a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
    ludion_core::math::sqrt(dx * dx + dz * dz)
}

/// The first `start` at or after `from` whose `FIGHT_WATCH` steps sum to `MARCH_MIN` or less, skipping
/// starts `skip` rejects.
fn first_stall(steps: &[f32], from: usize, skip: impl Fn(usize) -> bool) -> Option<usize> {
    (from..=steps.len().saturating_sub(FIGHT_WATCH))
        .filter(|&a| !skip(a))
        .find(|&a| steps[a..a + FIGHT_WATCH].iter().sum::<f32>() <= MARCH_MIN)
}

/// The watched marcher's requested displacement, written the way `crowd_move` builds it.
struct Watch {
    id: EntityId,
    displacement: Option<[f32; 3]>,
}

fn watch(world: &mut World, ctx: &SystemCtx) {
    let Some(id) = world.resource::<Watch>().map(|w| w.id) else {
        return;
    };
    let v = world
        .get::<NavSteering>(id)
        .ok()
        .flatten()
        .map(|s| s.velocity);
    if let (Some(v), Some(w)) = (v, world.resource_mut::<Watch>()) {
        w.displacement = Some([v[0] * ctx.dt, -PUSH, v[2] * ctx.dt]);
    }
}

fn crowd(config: CrowdConfig) -> Engine {
    let mut engine = builder(config)
        .system("stall_watch", watch)
        .build()
        .expect("the crowd engine builds");
    engine
        .load_inline_scene(&scene(config))
        .expect("the crowd scene loads");
    engine
}

/// The earliest stalled marcher's state from the tick before it stops.
struct Saved {
    id: EntityId,
    window: usize,
    stop_tick: usize,
    transform: Transform,
    state: CharacterMotorState,
    displacement: [f32; 3],
}

/// One marcher's tick: the speed its navigation asked for and what its move report saw.
#[derive(Clone, Copy, Default)]
struct Seen {
    asked: f32,
    wall_motors: u8,
    wall_others: u8,
}

fn seen(engine: &Engine, ids: &[EntityId]) -> Vec<Seen> {
    let world = engine.world();
    let physics = world.resource::<PhysicsWorld>();
    ids.iter()
        .map(|&id| {
            let asked = world
                .get::<NavSteering>(id)
                .ok()
                .flatten()
                .map_or(0.0, |s| length([0.0, 0.0], [s.velocity[0], s.velocity[2]]));
            let mut out = Seen {
                asked,
                ..Seen::default()
            };
            if let Some((_, report)) = physics.and_then(|p| p.last_move_report(id)) {
                for wall in &report.walls {
                    let motor = world
                        .get::<CharacterMotor>(wall.entity)
                        .ok()
                        .flatten()
                        .is_some();
                    if motor {
                        out.wall_motors = out.wall_motors.saturating_add(1);
                    } else {
                        out.wall_others = out.wall_others.saturating_add(1);
                    }
                }
            }
            out
        })
        .collect()
}

/// A stalled marcher's class over its stall window: navigation standing it still, blocked by
/// walls or other motors, or a motor stall (asked to walk, nothing in its way, not moving).
fn classify(window: &[Seen]) -> String {
    let standing = window.iter().filter(|s| s.asked < STANDING).count();
    let walking: Vec<&Seen> = window.iter().filter(|s| s.asked >= STANDING).collect();
    let blocked = walking
        .iter()
        .filter(|s| s.wall_motors + s.wall_others > 0)
        .count();
    let motors = walking
        .iter()
        .map(|s| u32::from(s.wall_motors))
        .sum::<u32>();
    let others = walking
        .iter()
        .map(|s| u32::from(s.wall_others))
        .sum::<u32>();
    let class = if standing * 2 >= window.len() {
        "not asked (navigation stands it)"
    } else if blocked * 2 >= walking.len() {
        "blocked (walls or motors in its way)"
    } else {
        "motor stall (asked, nothing in its way)"
    };
    format!(
        "{class}: {standing} of {} ticks standing, {blocked} walking ticks blocked, wall hits {motors} motor / {others} other",
        window.len()
    )
}

/// A stalled marcher: its id, first window start, class and position at the window's start.
type Stalled = (EntityId, usize, String, [f32; 2]);

/// Every stalled marcher in `ticks` of the crowd run, windows from `watch_from`, and the earliest
/// one's saved state.
fn trace_crowd(
    config: CrowdConfig,
    watch_from: usize,
    ticks: usize,
) -> (Vec<Stalled>, usize, Option<Saved>) {
    let mut engine = crowd(config);
    let ids = marchers(&mut engine);
    let mut last = xz(&engine, &ids);
    let mut steps = vec![Vec::with_capacity(ticks); ids.len()];
    let mut seens = vec![Vec::with_capacity(ticks); ids.len()];
    let mut track = Vec::with_capacity(ticks);
    for _ in 0..ticks {
        engine.advance_live();
        let now = xz(&engine, &ids);
        for ((path, a), b) in steps.iter_mut().zip(&last).zip(&now) {
            path.push(length(*a, *b));
        }
        for (column, s) in seens.iter_mut().zip(seen(&engine, &ids)) {
            column.push(s);
        }
        track.push(now.clone());
        last = now;
    }
    // `steps[i][t]` is tick `t + 1`'s movement.
    let mut stalled: Vec<(EntityId, usize, usize)> = ids
        .iter()
        .zip(&steps)
        .enumerate()
        .filter_map(|(i, (&id, path))| {
            first_stall(path, watch_from - 1, |_| false).map(|a| (id, a + 1, i))
        })
        .collect();
    stalled.sort_by_key(|&(id, window, _)| (window, id));
    let marching = ids.len();
    let classes: Vec<Stalled> = stalled
        .iter()
        .map(|&(id, window, i)| {
            let class = classify(&seens[i][window - 1..window - 1 + FIGHT_WATCH]);
            (id, window, class, track[window - 1][i])
        })
        .collect();
    let Some(&(id, window, i)) = stalled.first() else {
        return (Vec::new(), marching, None);
    };
    let stop_tick = (window..window + FIGHT_WATCH)
        .find(|&t| steps[i][t - 1] < STOPPED)
        .unwrap_or(window);

    // A second run up to the tick before the stop, then that tick for its displacement.
    let mut engine = crowd(config);
    for _ in 0..stop_tick - 1 {
        engine.advance_live();
    }
    assert_eq!(
        xz(&engine, &[id]),
        vec![track[stop_tick - 2][i]],
        "the second crowd run repeats the first"
    );
    let world = engine.world_mut();
    let transform = world
        .get::<Transform>(id)
        .ok()
        .flatten()
        .cloned()
        .expect("a Transform");
    let state = world
        .get::<CharacterMotorState>(id)
        .ok()
        .flatten()
        .cloned()
        .expect("a motor state");
    world.insert_resource(Watch {
        id,
        displacement: None,
    });
    engine.advance_live();
    let displacement = engine
        .world()
        .resource::<Watch>()
        .and_then(|w| w.displacement)
        .expect("the watch saw the move");
    let saved = Saved {
        id,
        window,
        stop_tick,
        transform,
        state,
        displacement,
    };
    (classes, marching, Some(saved))
}

/// The one-motor replay's input and its reports.
#[derive(Default)]
struct Drive {
    moves: Vec<(EntityId, [f32; 3])>,
    reports: Vec<Result<MoveReport, MotorError>>,
}

fn drive(world: &mut World, _ctx: &SystemCtx) {
    let Some(moves) = world.resource::<Drive>().map(|d| d.moves.clone()) else {
        return;
    };
    if moves.is_empty() {
        return;
    }
    let mut out = vec![Err(MotorError::NoPhysicsWorld); moves.len()];
    move_characters(world, &moves, &mut out);
    if let Some(d) = world.resource_mut::<Drive>() {
        d.reports = out;
    }
}

/// One replay of the saved move on the one-motor scene.
struct Replay {
    steps: Vec<f32>,
    reports: Vec<String>,
    stall: Option<usize>,
}

impl Replay {
    fn json(&self) -> Value {
        json!({
            "stalled": self.stall.is_some(),
            "first_stall_window_tick": self.stall,
            "moved_total_m": self.steps.iter().sum::<f32>(),
            "stopped_ticks": self.steps.iter().filter(|&&s| s < STOPPED).count(),
            "moved_per_tick_m": self.steps,
            "move_reports": self.reports,
        })
    }

    fn line(&self) -> String {
        format!(
            "{} m in {REPLAY_TICKS} ticks, {} stopped ticks, {}",
            self.steps.iter().sum::<f32>(),
            self.steps.iter().filter(|&&s| s < STOPPED).count(),
            match self.stall {
                Some(t) => format!("stalls from tick {t}"),
                None => "no stall".into(),
            }
        )
    }
}

fn replay(saved: &Saved, copy_state: bool, floor: Floor, push: f32, speed: f32) -> Replay {
    let t = &saved.transform;
    let soldier = format!(
        "  - name: soldier\n    components:\n      Transform:\n        translation:\n          - {:?}\n          - {:?}\n          - {:?}\n{MOTOR}",
        t.translation[0], t.translation[1], t.translation[2]
    );
    let mut engine = Engine::builder()
        .system("stall_drive", drive)
        .build()
        .expect("the one-motor engine builds");
    engine
        .load_inline_scene(&format!("{HEAD}{}{soldier}", floor.text()))
        .expect("the one-motor scene loads");
    let id = named(&engine, "soldier");
    let ground = named(&engine, &floor.under(t.translation));
    let world = engine.world_mut();
    let ground_at = world
        .get::<Transform>(ground)
        .ok()
        .flatten()
        .expect("the floor's Transform")
        .translation;
    *world
        .get_mut::<Transform>(id)
        .ok()
        .flatten()
        .expect("a Transform") = *t;
    if copy_state {
        let mut state = saved.state.clone();
        // The ground and its pose become this floor's, so the move starts on it.
        state.ground = state.ground.map(|_| ground);
        if let Some(platform) = &mut state.platform {
            platform.translation = ground_at;
        }
        world.insert(id, state).expect("inserts the motor state");
    }
    world.insert_resource(Drive::default());
    // Tick 0 builds the physics world; the move starts on tick 1.
    engine.advance_live();
    assert_eq!(
        engine.world().get::<Transform>(id).ok().flatten(),
        Some(t),
        "the first tick kept the saved Transform"
    );

    let scale = speed / SPEED;
    let d = saved.displacement;
    let displacement = [d[0] * scale, -push, d[2] * scale];
    engine
        .world_mut()
        .resource_mut::<Drive>()
        .expect("the drive")
        .moves = vec![(id, displacement)];
    let mut last = xz(&engine, &[id])[0];
    let (mut steps, mut reports) = (Vec::new(), Vec::new());
    for _ in 0..REPLAY_TICKS {
        engine.advance_live();
        let now = xz(&engine, &[id])[0];
        steps.push(length(last, now));
        last = now;
        let report = &engine
            .world()
            .resource::<Drive>()
            .expect("the drive")
            .reports;
        reports.push(format!("{:?}", report.first()));
    }
    let stall = first_stall(&steps, 0, |_| false).map(|a| a + 1);
    Replay {
        steps,
        reports,
        stall,
    }
}

/// One many-motor arm: the single change from the base.
#[derive(Clone, Copy, Debug)]
struct Field {
    push: f32,
    floor: Floor,
    speed: f32,
    spacing: f32,
    centre_z: f32,
}

const BASE: Field = Field {
    push: PUSH,
    floor: Floor::Box,
    speed: SPEED,
    spacing: 10.0,
    centre_z: 0.0,
};

/// Ticks per 30 m leg at `speed`.
fn leg_ticks(speed: f32, dt: f32) -> u64 {
    (LEG / speed / dt).round() as u64
}

/// The field's walk: every motor `+z` on even legs, `-z` on odd, in one batch in id order.
#[derive(Clone, Copy)]
struct Walk {
    push: f32,
    speed: f32,
}

fn walk(world: &mut World, ctx: &SystemCtx) {
    let Some(&Walk { push, speed }) = world.resource::<Walk>() else {
        return;
    };
    let leg = leg_ticks(speed, ctx.dt);
    let dir = if (ctx.frame.as_u64() / leg).is_multiple_of(2) {
        1.0
    } else {
        -1.0
    };
    let moves: Vec<(EntityId, [f32; 3])> = motors(world)
        .into_iter()
        .map(|id| (id, [0.0, -push, dir * speed * ctx.dt]))
        .collect();
    let mut out = vec![Err(MotorError::NoPhysicsWorld); moves.len()];
    move_characters(world, &moves, &mut out);
}

/// The field's stall counts: motors with a stall, and motor-ticks inside a stall window.
struct FieldResult {
    stalled_motors: usize,
    stalled_motor_ticks: usize,
    motor_ticks: usize,
    first: Option<(usize, usize)>,
}

fn run_field(field: Field) -> FieldResult {
    let rows = FIELD_MOTORS / FIELD_COLUMNS;
    let mut text = String::from(HEAD);
    text += &field.floor.text();
    for i in 0..FIELD_MOTORS {
        let x = ((i % FIELD_COLUMNS) as f32 - (FIELD_COLUMNS - 1) as f32 / 2.0) * field.spacing;
        let z = field.centre_z
            + ((i / FIELD_COLUMNS) as f32 - (rows - 1) as f32 / 2.0) * field.spacing
            - LEG / 2.0;
        text += &format!(
            "  - name: motor-{i}\n    components:\n      Transform:\n        translation:\n          - {x:?}\n          - 0.0\n          - {z:?}\n{MOTOR}"
        );
    }
    let mut engine = Engine::builder()
        .system("stall_walk", walk)
        .build()
        .expect("the field engine builds");
    engine.load_inline_scene(&text).expect("the field loads");
    engine.world_mut().insert_resource(Walk {
        push: field.push,
        speed: field.speed,
    });
    let ids = motors(engine.world_mut());
    let mut last = xz(&engine, &ids);
    let mut steps = vec![Vec::with_capacity(FIELD_TICKS); ids.len()];
    for _ in 0..FIELD_TICKS {
        engine.advance_live();
        let now = xz(&engine, &ids);
        for ((path, a), b) in steps.iter_mut().zip(&last).zip(&now) {
            path.push(length(*a, *b));
        }
        last = now;
    }

    // `steps[i][t]` is tick `t`'s movement; a turn falls on each multiple of the leg.
    let leg = leg_ticks(field.speed, 1.0 / 60.0) as usize;
    let near_turn = |a: usize| {
        (a / leg..=(a + FIGHT_WATCH) / leg + 1)
            .map(|k| k * leg)
            .any(|turn| turn + TURN_MARGIN >= a && turn <= a + FIGHT_WATCH + TURN_MARGIN)
    };
    let (mut stalled_motors, mut stalled_motor_ticks, mut first) = (0, 0, None);
    for (i, path) in steps.iter().enumerate() {
        let mut covered = vec![false; path.len()];
        for a in 0..=path.len() - FIGHT_WATCH {
            if !near_turn(a) && path[a..a + FIGHT_WATCH].iter().sum::<f32>() <= MARCH_MIN {
                covered[a..a + FIGHT_WATCH].fill(true);
            }
        }
        let n = covered.iter().filter(|&&c| c).count();
        if n > 0 {
            stalled_motors += 1;
            stalled_motor_ticks += n;
            if first.is_none() {
                first = Some((i, covered.iter().position(|&c| c).unwrap_or(0)));
            }
        }
    }
    FieldResult {
        stalled_motors,
        stalled_motor_ticks,
        motor_ticks: ids.len() * FIELD_TICKS,
        first,
    }
}

fn field_arms() -> Vec<(&'static str, Field)> {
    vec![
        ("base", BASE),
        ("push 0.02", Field { push: 0.02, ..BASE }),
        ("push 0.0", Field { push: 0.0, ..BASE }),
        (
            "floor 32 m tiles",
            Field {
                floor: Floor::Tiles,
                ..BASE
            },
        ),
        (
            "floor 2 m thick",
            Field {
                floor: Floor::Thick,
                ..BASE
            },
        ),
        ("speed 2", Field { speed: 2.0, ..BASE }),
        ("speed 8", Field { speed: 8.0, ..BASE }),
        (
            "neighbours 1.2 m",
            Field {
                spacing: 1.2,
                ..BASE
            },
        ),
        (
            "traced area",
            Field {
                centre_z: TRACED_Z,
                ..BASE
            },
        ),
    ]
}

fn bits(v: [f32; 3]) -> Vec<String> {
    v.iter().map(|x| format!("{:#010x}", x.to_bits())).collect()
}

#[test]
#[ignore = "release-mode CPU run of several thousand ticks; run explicitly (see the module docs)"]
fn crowd_stall_check() {
    stall_check(
        CrowdConfig::check(Motors::All).fighting(),
        "check(All).fighting()",
        "crowd-stall",
        WATCH_FROM,
        TRACE_TICKS,
    );
}

#[test]
#[ignore = "release-mode CPU run of several thousand ticks; run explicitly (see the module docs)"]
fn crowd_stall_bench_check() {
    stall_check(
        CrowdConfig::bench(Motors::All).fighting(),
        "bench(All).fighting()",
        "crowd-stall-bench",
        WARMUP_TICKS,
        WARMUP_TICKS + BENCH_MEASURED,
    );
}

/// The stall check on the crowd run of `config` (`label` in the report) over `ticks`, windows
/// starting from `watch_from`, written to `target/<file>-<os>.json`.
fn stall_check(config: CrowdConfig, label: &str, file: &str, watch_from: usize, ticks: usize) {
    let release = !cfg!(debug_assertions);
    println!(
        "crowd stall check, {label} ({}); not a pass check",
        if release {
            "release"
        } else {
            "not valid: debug build"
        }
    );

    let (stalled, marching, saved) = trace_crowd(config, watch_from, ticks);
    println!(
        "  crowd: {} of {marching} marchers walk {MARCH_MIN} m or less in some {FIGHT_WATCH}-tick \
         window from tick {watch_from} to {ticks}",
        stalled.len()
    );
    for (id, window, class, at) in &stalled {
        println!("    {id:?} from tick {window} at {at:?}: {class}");
    }
    let mut one = json!({ "found": false });
    if let Some(saved) = &saved {
        println!(
            "  first: {:?}, window from tick {}, stopped on tick {}, displacement {:?}",
            saved.id, saved.window, saved.stop_tick, saved.displacement
        );
        let with_state = replay(saved, true, Floor::Box, PUSH, SPEED);
        let without_state = replay(saved, false, Floor::Box, PUSH, SPEED);
        println!("  one soldier, saved motor state:   {}", with_state.line());
        println!(
            "  one soldier, default motor state: {}",
            without_state.line()
        );
        let mut arms = Vec::new();
        if with_state.stall.is_some() || without_state.stall.is_some() {
            let copy = with_state.stall.is_some();
            let one_arms = [
                ("push 0.02", Floor::Box, 0.02, SPEED),
                ("push 0.0", Floor::Box, 0.0, SPEED),
                ("floor 32 m tiles", Floor::Tiles, PUSH, SPEED),
                ("floor 2 m thick", Floor::Thick, PUSH, SPEED),
                ("speed 2", Floor::Box, PUSH, 2.0),
                ("speed 8", Floor::Box, PUSH, 8.0),
            ];
            for (name, floor, push, speed) in one_arms {
                let r = replay(saved, copy, floor, push, speed);
                println!("    {name:<18} {}", r.line());
                arms.push(json!({ "arm": name, "copied_state": copy, "result": r.json() }));
            }
        }
        one = json!({
            "found": true,
            "entity": format!("{:?}", saved.id),
            "window_start_tick": saved.window,
            "stop_tick": saved.stop_tick,
            "transform": {
                "translation_bits": bits(saved.transform.translation),
                "rotation_bits": bits(saved.transform.rotation),
                "scale_bits": bits(saved.transform.scale),
                "translation": saved.transform.translation,
            },
            "motor_state": serde_json::to_value(&saved.state).expect("serializes"),
            "displacement": saved.displacement,
            "displacement_bits": bits(saved.displacement),
            "saved_state": with_state.json(),
            "default_state": without_state.json(),
            "arms": arms,
        });
    } else {
        println!("  not reproduced here: no marcher stalled in the crowd run");
    }

    println!("  many soldiers ({FIELD_MOTORS} motors, {FIELD_TICKS} ticks):");
    let mut fields = Vec::new();
    for (name, field) in field_arms() {
        let r = run_field(field);
        if r.stalled_motors == 0 {
            println!("    {name:<18} no stalls in {} motor-ticks", r.motor_ticks);
        } else {
            println!(
                "    {name:<18} {} motors stalled, {} stalled motor-ticks of {}, first motor {} from tick {}",
                r.stalled_motors,
                r.stalled_motor_ticks,
                r.motor_ticks,
                r.first.map_or(0, |f| f.0),
                r.first.map_or(0, |f| f.1)
            );
        }
        fields.push(json!({
            "arm": name,
            "push_m_per_tick": field.push,
            "floor": field.floor.label(),
            "speed_m_s": field.speed,
            "spacing_m": field.spacing,
            "centre_z": field.centre_z,
            "stalled_motors": r.stalled_motors,
            "stalled_motor_ticks": r.stalled_motor_ticks,
            "motor_ticks": r.motor_ticks,
            "first_stall": r.first.map(|(m, t)| json!({ "motor": m, "tick": t })),
        }));
    }
    let base_clean = fields[0]["stalled_motors"] == json!(0);
    if base_clean {
        println!("    base arm: not reproduced here");
    }

    let os = std::env::consts::OS;
    let report = json!({
        "schema_version": SCHEMA_VERSION,
        "os": os,
        "build": if release { "release" } else { "debug" },
        "status": "separate from the pass check; reports what each run showed",
        "stall_rule": format!("{MARCH_MIN} m or less in some {FIGHT_WATCH}-tick window"),
        "crowd": {
            "config": label,
            "ticks": ticks,
            "watch_from_tick": watch_from,
            "marchers": marching,
            "stalled": stalled.iter().map(|(id, w, class, at)| json!({ "entity": format!("{id:?}"), "window_start_tick": w, "class": class, "at_xz": at })).collect::<Vec<_>>(),
        },
        "one_soldier": one,
        "many_soldiers": {
            "motors": FIELD_MOTORS,
            "ticks": FIELD_TICKS,
            "leg_m": LEG,
            "turn_margin_ticks": TURN_MARGIN,
            "base_reproduced": !base_clean,
            "arms": fields,
        },
    });
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("{file}-{os}.json"));
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&report).expect("serializes"),
    )
    .expect("writes the stall report");
    println!("  wrote {}", path.display());
}

/// The first stalled marcher of the crowd run, as bits: its `Transform` the tick before it stopped
/// and the displacement it was asked for on the stop tick.
const STALL_AT: [u32; 3] = [0x4293_57ed, 0x3c23_d68e, 0x4243_42bb];
const STALL_YAW: u32 = 0xc333_4120;
const STALL_MOVE: [u32; 3] = [0x3a63_2554, 0xbdcc_cccd, 0x3d88_8595];

/// One motor on the crowd's 512 m box floor at the first stalled marcher's spot, with a default
/// motor state, is asked every tick for that marcher's displacement (about 4 m/s, 0.1 m down). It
/// walks the full 8 m in 120 ticks: the large box floor's queries are exact.
#[test]
fn crowd_stall_one_motor_walks() {
    let saved = Saved {
        id: EntityId::new(0, 0),
        window: 0,
        stop_tick: 0,
        transform: Transform {
            translation: STALL_AT.map(f32::from_bits),
            rotation: [0.0, f32::from_bits(STALL_YAW), 0.0],
            scale: [1.0; 3],
        },
        state: CharacterMotorState::default(),
        displacement: STALL_MOVE.map(f32::from_bits),
    };
    let r = replay(&saved, false, Floor::Box, PUSH, SPEED);
    let moved: f32 = r.steps.iter().sum();
    assert!(
        moved >= 7.5,
        "the motor walked {moved} m of 8 in {REPLAY_TICKS} ticks: it stalls on the large box floor"
    );
}
