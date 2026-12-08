//! Counts and times of the queries a motor's solve makes, collected only under the `profiler`
//! feature. Measurement only: nothing here is read by the solve, hashed or snapshotted.

/// What one [`MotorQueryRow`] measures, in row order.
#[derive(Clone, Copy, Debug)]
pub(crate) enum QueryKind {
    Contacts,
    RefineQuery,
    RefineMemoHit,
    CastSlide,
    CastStepUp,
    CastProbe,
    ProbePlaneRest,
    ProbeRim,
    ProbeSteep,
    /// Its time is also inside the cast or contacts row that asked.
    PropFree,
    SlideIteration,
    GridContactTriangle,
    GridCastTriangle,
    GridNewtonStep,
    GridCastWide,
    /// Of the visited triangles, those a distance bound skipped.
    GridContactCulled,
    GridCastCulled,
    ParryCast,
    ParryContact,
}

/// The row names, indexed by [`QueryKind`].
const NAMES: [&str; 19] = [
    "contacts (depenetrate)",
    "refine query",
    "refine memo hit",
    "cast (slide)",
    "cast (step up)",
    "cast (probe)",
    "probe_down (plane_rest)",
    "probe_down (rim)",
    "probe_down (steep)",
    "prop_free",
    "slide iterations",
    "grid contact triangles",
    "grid cast triangles",
    "grid newton steps",
    "grid cast wide",
    "grid contact culled",
    "grid cast culled",
    "parry fallback (cast)",
    "parry fallback (contact)",
];

/// What the motors' solves asked the physics world since the last
/// [`take_motor_query_stats`](crate::PhysicsWorld::take_motor_query_stats).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MotorQueryStats {
    /// Motor solves run.
    pub solves: u64,
    /// The whole solves' time, summed over the threads that ran them.
    pub solve_nanos: u64,
    /// One row per kind of query or counter, in a fixed order.
    pub rows: Vec<MotorQueryRow>,
}

/// One kind of query in [`MotorQueryStats`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotorQueryRow {
    /// The kind, such as `cast (slide)`.
    pub name: &'static str,
    /// How many times it ran.
    pub calls: u64,
    /// The time inside it, summed over threads; 0 for a row that only counts.
    pub nanos: u64,
}

impl Default for MotorQueryStats {
    fn default() -> Self {
        MotorQueryStats {
            solves: 0,
            solve_nanos: 0,
            rows: NAMES
                .iter()
                .map(|&name| MotorQueryRow {
                    name,
                    calls: 0,
                    nanos: 0,
                })
                .collect(),
        }
    }
}

#[cfg(feature = "profiler")]
impl MotorQueryStats {
    pub(crate) fn add(&mut self, kind: QueryKind, calls: u64, nanos: u64) {
        let row = &mut self.rows[kind as usize];
        row.calls += calls;
        row.nanos += nanos;
    }

    pub(crate) fn merge(&mut self, other: &MotorQueryStats) {
        self.solves += other.solves;
        self.solve_nanos += other.solve_nanos;
        for (row, more) in self.rows.iter_mut().zip(&other.rows) {
            row.calls += more.calls;
            row.nanos += more.nanos;
        }
    }
}

#[cfg(feature = "profiler")]
thread_local! {
    /// The counts bumped below the solver; a solve never leaves its thread.
    static COUNTS: [std::cell::Cell<u64>; NAMES.len()] =
        const { [const { std::cell::Cell::new(0) }; NAMES.len()] };
}

/// Counts one `kind` on this thread.
#[inline(always)]
pub(crate) fn count(kind: QueryKind) {
    #[cfg(feature = "profiler")]
    COUNTS.with(|counts| {
        let cell = &counts[kind as usize];
        cell.set(cell.get() + 1);
    });
    #[cfg(not(feature = "profiler"))]
    let _ = kind;
}

/// Zeroes this thread's counts, adding them to `into` when given.
#[cfg(feature = "profiler")]
pub(crate) fn drain_counts(into: Option<&mut MotorQueryStats>) {
    COUNTS.with(|counts| {
        let taken = counts.each_ref().map(|cell| cell.replace(0));
        if let Some(stats) = into {
            for (row, calls) in stats.rows.iter_mut().zip(taken) {
                row.calls += calls;
            }
        }
    });
}

/// Runs `run` and returns its result with the nanoseconds it took.
#[cfg(feature = "profiler")]
// The crate's one clock read: a span is reported to tools and never reaches the simulation.
#[allow(clippy::disallowed_methods)]
pub(crate) fn clocked<T>(run: impl FnOnce() -> T) -> (T, u64) {
    let start = std::time::Instant::now();
    let out = run();
    (out, start.elapsed().as_nanos() as u64)
}

#[cfg(all(test, feature = "profiler"))]
mod tests {
    use ludion_core::ids::EntityId;
    use ludion_core::time::{FrameIndex, TickRate};
    use ludion_ecs::{Schedule, SystemCtx, World};
    use ludion_spatial::{Body, Collider, Shape};
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    use super::MotorQueryStats;
    use crate::{
        CharacterMotor, MotorError, NoParent, PhysicsPose, PhysicsSettings, PhysicsSpace,
        PhysicsWorld, move_characters,
    };

    #[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Default)]
    struct Placed {
        translation: [f32; 3],
        rotation: [f32; 4],
    }

    impl PhysicsPose for Placed {
        fn translation(&self) -> [f32; 3] {
            self.translation
        }
        fn set_translation(&mut self, translation: [f32; 3]) {
            self.translation = translation;
        }
        fn rotation_quat(&self) -> [f32; 4] {
            self.rotation
        }
        fn set_rotation_quat(&mut self, rotation: [f32; 4]) {
            self.rotation = rotation;
        }
    }

    const MOTORS: usize = 4;
    const TICKS: u64 = 10;

    fn at(translation: [f32; 3]) -> Placed {
        Placed {
            translation,
            rotation: [0.0, 0.0, 0.0, 1.0],
        }
    }

    /// The motors' feet after walking a flat heightfield, and the stats when `read`.
    fn walk(read: bool) -> (Vec<[u32; 3]>, MotorQueryStats) {
        let mut world = World::new();
        let mut schedule = Schedule::new();
        crate::install::<Placed, NoParent>(&mut schedule, PhysicsSettings::new(PhysicsSpace::Free));
        let ground = world.spawn();
        world.insert(ground, at([0.0; 3])).unwrap();
        let collider = Collider {
            shape: Shape::Heightfield {
                rows: 11,
                cols: 11,
                heights: vec![0.0; 121],
                scale: [10.0, 1.0, 10.0],
            },
            body: Body::new_static(),
            layer: None,
            sensor: false,
        };
        world.insert(ground, collider).unwrap();
        let motors: Vec<EntityId> = (0..MOTORS)
            .map(|i| {
                let id = world.spawn();
                world
                    .insert(id, at([-3.0, 0.02, 2.0 * i as f32 - 3.0]))
                    .unwrap();
                world.insert(id, CharacterMotor::default()).unwrap();
                id
            })
            .collect();
        let step = |world: &mut World, schedule: &mut Schedule, frame: u64| {
            schedule.run(
                world,
                &SystemCtx::new(FrameIndex::new(frame), TickRate::DEFAULT),
            );
        };
        step(&mut world, &mut schedule, 0);
        let moves: Vec<_> = motors.iter().map(|&id| (id, [0.05, -0.1, 0.01])).collect();
        let mut total = MotorQueryStats::default();
        for frame in 1..=TICKS {
            let mut out = vec![Err(MotorError::NoPhysicsWorld); MOTORS];
            move_characters::<Placed, NoParent>(&mut world, &moves, &mut out);
            assert!(out.iter().all(Result::is_ok), "{out:?}");
            if read {
                let physics = world.resource::<PhysicsWorld>().unwrap();
                total.merge(&physics.take_motor_query_stats().unwrap());
            }
            step(&mut world, &mut schedule, frame);
        }
        let feet = motors
            .iter()
            .map(|&id| {
                let pose = world.get::<Placed>(id).unwrap().unwrap();
                pose.translation.map(f32::to_bits)
            })
            .collect();
        (feet, total)
    }

    #[test]
    fn solves_and_queries_are_counted_without_moving_a_motor() {
        let (read_feet, stats) = walk(true);
        let (feet, _) = walk(false);
        assert_eq!(read_feet, feet);
        assert_eq!(stats.solves, MOTORS as u64 * TICKS);
        for name in [
            "contacts (depenetrate)",
            "cast (slide)",
            "grid cast triangles",
        ] {
            let row = stats.rows.iter().find(|row| row.name == name).unwrap();
            assert!(row.calls > 0, "{name}: {stats:?}");
        }
    }
}
