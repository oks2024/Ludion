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
    /// Nested: its time is also inside the cast or contacts row that asked.
    PropFree,
    SlideIteration,
    GridContactTriangle,
    GridCastTriangle,
    GridNewtonStep,
    GridCastWide,
    /// Of the visited triangles, those a distance bound skipped.
    GridContactCulled,
    /// Nested in the cast row that asked; motor targets have their own row.
    ParryCast,
    /// Nested in the contacts or refine row that asked; motor targets have their own row.
    ParryContact,
    /// The solve's one BVH walk.
    Gather,
    /// The leaves that walk kept; a count.
    GatherLeaves,
    /// The parry casts against a kinematic capsule, which is what another motor's body is. Nested
    /// like [`ParryCast`](QueryKind::ParryCast), and not counted there.
    MotorPairCast,
    /// The contact twin of [`MotorPairCast`](QueryKind::MotorPairCast).
    MotorPairContact,
}

/// The row names, indexed by [`QueryKind`].
const NAMES: [&str; 22] = [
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
    "parry fallback (cast)",
    "parry fallback (contact)",
    "gather (BVH walk)",
    "gather kept leaves",
    "parry motor pair (cast)",
    "parry motor pair (contact)",
];

/// The rows whose time is also inside another row's. Their clock reads are inside those rows and
/// [`MotorQueryStats::solve_nanos`], so splits compare only between builds with the same rows.
const NESTED: [QueryKind; 5] = [
    QueryKind::PropFree,
    QueryKind::ParryCast,
    QueryKind::ParryContact,
    QueryKind::MotorPairCast,
    QueryKind::MotorPairContact,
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
    /// The wall time of [`move_characters`](crate::move_characters)'s parallel prepare, parallel
    /// solve and serial apply, summed over the calls. Not part of `solve_nanos`.
    pub batch_nanos: [u64; 3],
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

impl MotorQueryRow {
    /// Whether this row's time is also inside another row's, so that a sum of rows must skip it.
    pub fn is_nested(&self) -> bool {
        NESTED.iter().any(|&kind| NAMES[kind as usize] == self.name)
    }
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
            batch_nanos: [0; 3],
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
        for (total, more) in self.batch_nanos.iter_mut().zip(other.batch_nanos) {
            *total += more;
        }
    }
}

#[cfg(feature = "profiler")]
thread_local! {
    /// The `(calls, nanos)` bumped below the solver; a solve never leaves its thread.
    static COUNTS: [std::cell::Cell<(u64, u64)>; NAMES.len()] =
        const { [const { std::cell::Cell::new((0, 0)) }; NAMES.len()] };
}

#[cfg(feature = "profiler")]
fn bump(kind: QueryKind, calls: u64, nanos: u64) {
    COUNTS.with(|counts| {
        let cell = &counts[kind as usize];
        let (c, n) = cell.get();
        cell.set((c + calls, n + nanos));
    });
}

/// Counts one `kind` on this thread.
#[inline(always)]
pub(crate) fn count(kind: QueryKind) {
    count_many(kind, 1);
}

/// Counts `calls` of `kind` on this thread.
#[inline(always)]
pub(crate) fn count_many(kind: QueryKind, calls: u64) {
    #[cfg(feature = "profiler")]
    bump(kind, calls, 0);
    #[cfg(not(feature = "profiler"))]
    let _ = (kind, calls);
}

/// Runs `run`, counted and timed on this thread under `kind()`; `kind` is only asked in a
/// `profiler` build.
#[inline(always)]
pub(crate) fn timed_count<T>(kind: impl FnOnce() -> QueryKind, run: impl FnOnce() -> T) -> T {
    #[cfg(feature = "profiler")]
    {
        let kind = kind();
        let (out, nanos) = clocked(run);
        bump(kind, 1, nanos);
        out
    }
    #[cfg(not(feature = "profiler"))]
    {
        let _ = kind;
        run()
    }
}

/// Zeroes this thread's counts, adding them to `into` when given.
#[cfg(feature = "profiler")]
pub(crate) fn drain_counts(into: Option<&mut MotorQueryStats>) {
    COUNTS.with(|counts| {
        let taken = counts.each_ref().map(|cell| cell.replace((0, 0)));
        if let Some(stats) = into {
            for (row, (calls, nanos)) in stats.rows.iter_mut().zip(taken) {
                row.calls += calls;
                row.nanos += nanos;
            }
        }
    });
}

#[cfg(feature = "profiler")]
// The crate's clock reads: a span is reported to tools and never reaches the simulation.
#[allow(clippy::disallowed_methods)]
fn now() -> std::time::Instant {
    std::time::Instant::now()
}

/// Runs `run` and returns its result with the nanoseconds it took.
#[cfg(feature = "profiler")]
#[allow(clippy::disallowed_methods)]
pub(crate) fn clocked<T>(run: impl FnOnce() -> T) -> (T, u64) {
    let start = now();
    let out = run();
    (out, start.elapsed().as_nanos() as u64)
}

/// The wall time of a batch's consecutive phases; empty without the `profiler` feature.
pub(crate) struct PhaseClock {
    #[cfg(feature = "profiler")]
    last: std::time::Instant,
    #[cfg(feature = "profiler")]
    nanos: [u64; 3],
}

impl PhaseClock {
    #[inline(always)]
    pub(crate) fn start() -> Self {
        PhaseClock {
            #[cfg(feature = "profiler")]
            last: now(),
            #[cfg(feature = "profiler")]
            nanos: [0; 3],
        }
    }

    /// Gives the time since the last call (or the start) to `phase`.
    #[inline(always)]
    pub(crate) fn end(&mut self, phase: usize) {
        #[cfg(feature = "profiler")]
        {
            let at = now();
            self.nanos[phase] += at.duration_since(self.last).as_nanos() as u64;
            self.last = at;
        }
        #[cfg(not(feature = "profiler"))]
        let _ = phase;
    }

    /// Adds the phases to `stats`.
    #[cfg(feature = "profiler")]
    pub(crate) fn report(&self, stats: &std::sync::Mutex<MotorQueryStats>) {
        let mut stats = stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (total, nanos) in stats.batch_nanos.iter_mut().zip(self.nanos) {
            *total += nanos;
        }
    }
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
