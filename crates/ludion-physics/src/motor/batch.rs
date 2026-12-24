//! [`move_characters`]: many motors moved in one call, their casts run in parallel.

use ludion_core::collections::StableSet;
use ludion_core::ids::EntityId;
use ludion_core::par;
use ludion_ecs::{Parent, World};
use ludion_spatial::ParentPose;

use super::component::PlatformPose;
use super::mover::{Outcome, Prepared, Solver, apply, platform_after, prepare};
use super::query_stats::PhaseClock;
use super::report::{MotorError, MoveReport};
use crate::pose::PhysicsPose;
use crate::world::PhysicsWorld;

/// Motors solved per parallel task. A contract constant: results involve no reduction, so they do
/// not depend on it.
const MOTOR_CHUNK: usize = 16;

struct Slot {
    index: usize,
    entity: EntityId,
    prepared: Prepared,
    solved: Option<(Outcome, Option<PlatformPose>)>,
}

/// Moves every `(entity, displacement)` in `moves` as [`move_character`](crate::move_character)
/// would, with the casts of all of them run in parallel over fixed chunks; `out[i]` is the result of
/// `moves[i]`.
///
/// **The carry rule.** Every support pose a call reads (the carry it is due and the support it
/// records as `platform`) is the **tick-start pose**: the world as it was when the batch began.
/// Writes apply afterwards, in slice order. With no support moving during the batch, the results are
/// bit-identical to calling `move_character` once per entry in slice order, at any thread count,
/// and do not depend on the slice order. A motor standing on another motor is therefore carried by
/// that support's motion over the previous tick: a one-tick lag that loses no motion.
///
/// **Duplicates.** An entity listed twice moves on its first entry only; later entries get
/// [`MotorError::DuplicateInBatch`]. Merge the displacements instead.
///
/// There is no [`MoveConstraint`](crate::MoveConstraint) in a batch: a motor that needs an explicit
/// one goes through `move_character_with`; the engine's lane motors go through
/// `ludion_engine::move_character`. Call it from a system registered **before**
/// [`install`](crate::install)'s, as for `move_character`.
///
/// # Panics
/// Panics if `moves` and `out` differ in length.
///
/// ```no_run
/// # use ludion_ecs::{SystemCtx, World};
/// # use ludion_physics::{move_characters, MotorError, MoveReport, NoParent, PhysicsPose};
/// # use ludion_core::ids::EntityId;
/// fn walk<P: PhysicsPose>(world: &mut World, _ctx: &SystemCtx, crowd: &[EntityId]) {
///     let moves: Vec<_> = crowd.iter().map(|id| (*id, [0.05, -0.2, 0.0])).collect();
///     let mut out = vec![Err(MotorError::NoPhysicsWorld); moves.len()];
///     move_characters::<P, NoParent>(world, &moves, &mut out);
///     let landed = out.iter().flatten().filter(|report| report.landed).count();
/// }
/// ```
pub fn move_characters<P: PhysicsPose, R: ParentPose>(
    world: &mut World,
    moves: &[(EntityId, [f32; 3])],
    out: &mut [Result<MoveReport, MotorError>],
) {
    assert_eq!(
        moves.len(),
        out.len(),
        "move_characters: {} moves but {} output slots",
        moves.len(),
        out.len()
    );

    let mut clock = PhaseClock::start();
    let mut seen = StableSet::new();
    let mut unique = Vec::with_capacity(moves.len());
    for (index, &(entity, displacement)) in moves.iter().enumerate() {
        if seen.insert(entity) {
            unique.push((index, entity, displacement));
        } else {
            out[index] = Err(MotorError::DuplicateInBatch(entity));
        }
    }

    let shared: &World = world;
    let prepared = par::par_map_chunks(&unique, MOTOR_CHUNK, |_, chunk| {
        chunk
            .iter()
            .map(|&(_, entity, displacement)| prepare::<P, R>(shared, entity, displacement))
            .collect::<Vec<_>>()
    });
    let mut slots = Vec::with_capacity(unique.len());
    for (&(index, entity, _), prepared) in unique.iter().zip(prepared.into_iter().flatten()) {
        match prepared {
            Ok(prepared) => slots.push(Slot {
                index,
                entity,
                prepared,
                solved: None,
            }),
            Err(error) => out[index] = Err(error),
        }
    }
    clock.end(0);

    {
        let Some(physics) = shared.resource::<PhysicsWorld>() else {
            return;
        };
        let parents = shared.read_column::<Parent>();
        par::par_chunks(&mut slots, MOTOR_CHUNK, |_, chunk| {
            for slot in chunk {
                let prepared = &slot.prepared;
                let outcome = Solver::new(
                    shared,
                    physics,
                    slot.entity,
                    &prepared.checked,
                    prepared.yaw,
                    &parents,
                )
                .solve(
                    prepared.feet,
                    prepared.displacement,
                    prepared.was_grounded,
                    None,
                    prepared.carry.as_ref(),
                );
                let platform_now = platform_after::<P, R>(shared, physics, &outcome);
                slot.solved = Some((outcome, platform_now));
            }
        });
    }
    clock.end(1);

    for slot in slots {
        if let Some((outcome, platform_now)) = slot.solved {
            out[slot.index] = Ok(apply::<P>(
                world,
                slot.entity,
                slot.prepared.tick,
                outcome,
                platform_now,
                slot.prepared.push,
            ));
        }
    }
    clock.end(2);
    #[cfg(feature = "profiler")]
    if let Some(physics) = world.resource::<PhysicsWorld>() {
        clock.report(&physics.motor_stats);
    }
}
