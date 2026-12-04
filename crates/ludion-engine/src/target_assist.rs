//! Target help: [`target_assist_step`] picks one target per [`TargetAssist`] entity from the
//! `spatial3d` index, keeps it until another is clearly better, tests clear view with a physics
//! ray, and writes the pick to [`TargetAssistState`]. The scoring is `ludion_spatial::target`.
//!
//! **Scheduling.** A game registers the components with [`register`] and schedules
//! `spatial3d::rebuild::<Transform, TransformHierarchy>` → `target_assist_step`. The game writes
//! [`TargetAssistInput`] (stick and a one-shot switch) before the step and turns toward the pick
//! itself. Without an `Index3d` resource the step reports `L1346` once and does nothing.
//!
//! **Determinism.** Heroes run serially in ascending entity order; each pick is a pure function of
//! the world (the index, the last completed physics step, the previous state), so the result is the
//! same at any thread count and after a restore. All picks are gathered before any is written.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math;
use ludion_ecs::{Registry, SystemCtx, World};
use ludion_physics::{PhysicsWorld, QueryFilter, Sweep, SweepFilter};
use ludion_spatial::ParentPose;
use ludion_spatial::spatial3d::{Filter, Handle, Index3d, SpatialVolume};
use ludion_spatial::target::{self, Candidate, Side, TargetQuery, TargetScratch};

use crate::components::{
    TargetAssist, TargetAssistInput, TargetAssistState, TargetSwitch, Transform,
    register_target_assist_components,
};
use crate::diagnostics::{is_latched, report};
use crate::hierarchy::TransformHierarchy;

/// Registers the target assist components ([`TargetAssist`], [`TargetAssistInput`],
/// [`TargetAssistState`]) for [`EngineBuilder::components`]. Opt-in, so no other game's
/// registration order or world hash moves.
///
/// ```
/// let mut registry = ludion_ecs::Registry::new();
/// ludion_engine::target_assist::register(&mut registry).unwrap();
/// assert!(registry.get("TargetAssist").is_some());
/// ```
///
/// [`EngineBuilder::components`]: crate::EngineBuilder::components
pub fn register(registry: &mut Registry) -> Result<(), Diagnostic> {
    register_target_assist_components(registry)
}

/// One hero's tick result, written after every hero is chosen.
struct Outcome {
    hero: EntityId,
    state: TargetAssistState,
    /// The `sweep_filter` error text when `blocked_by` names an undeclared layer.
    unknown_layer: Option<String>,
}

/// Picks a target for every [`TargetAssist`] entity with a `Transform` and writes
/// [`TargetAssistState`]; clears [`TargetAssistInput::switch`] once read.
pub fn target_assist_step(world: &mut World, _ctx: &SystemCtx) {
    let mut heroes: Vec<(EntityId, TargetAssist)> = world
        .query_ids::<(&TargetAssist, &Transform)>()
        .map(|(id, (assist, _))| (id, assist.clone()))
        .collect();
    if heroes.is_empty() {
        return;
    }
    if world.resource::<Index3d>().is_none() {
        report_no_index(world);
        return;
    }
    heroes.sort_by_key(|(id, _)| *id);
    let outcomes = choose_all(world, &heroes);
    for outcome in outcomes {
        if let Some(error) = outcome.unknown_layer {
            report_unknown_layer(world, outcome.hero, &error);
        }
        let _ = world.insert(outcome.hero, outcome.state);
        if let Ok(Some(input)) = world.get_mut::<TargetAssistInput>(outcome.hero) {
            input.switch = None;
        }
    }
}

/// Every hero's pick, read-only over the world.
fn choose_all(world: &World, heroes: &[(EntityId, TargetAssist)]) -> Vec<Outcome> {
    let Some(index) = world.resource::<Index3d>() else {
        return Vec::new();
    };
    let physics = world.resource::<PhysicsWorld>();
    let mut handles: Vec<Handle> = Vec::new();
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut scratch = TargetScratch::default();
    let mut outcomes = Vec::with_capacity(heroes.len());
    for (hero, assist) in heroes {
        let hero = *hero;
        let filter = match physics {
            Some(physics) if !assist.blocked_by.is_empty() => {
                match physics.sweep_filter(&QueryFilter::new().include_set(&assist.blocked_by)) {
                    Ok(filter) => Some(filter),
                    Err(error) => {
                        outcomes.push(Outcome {
                            hero,
                            state: TargetAssistState::default(),
                            unknown_layer: Some(error.to_string()),
                        });
                        continue;
                    }
                }
            }
            _ => None,
        };
        let Some((origin, rotation)) = pose(world, hero) else {
            continue;
        };
        let forward = math::quat_rotate(rotation, [0.0, 0.0, -1.0]);
        let facing_yaw_deg = target::yaw_toward([0.0; 3], forward).unwrap_or(0.0);
        let keep = world
            .get::<TargetAssistState>(hero)
            .ok()
            .flatten()
            .and_then(|state| state.target);
        let input = world
            .get::<TargetAssistInput>(hero)
            .ok()
            .flatten()
            .copied()
            .unwrap_or_default();

        index.overlap_sphere(
            origin,
            assist.max_distance + assist.keep_distance_slack,
            &Filter::new(assist.candidate_layers).excluding(Handle::entity(hero)),
            &mut handles,
        );
        candidates.clear();
        candidates.extend(handles.iter().filter_map(|&handle| {
            let id = handle.as_entity().filter(|&id| world.is_alive(id))?;
            let (position, _) = pose(world, id)?;
            position
                .iter()
                .all(|c| c.is_finite())
                .then_some(Candidate { handle, position })
        }));
        if candidates.len() > assist.max_candidates as usize {
            candidates.sort_by(|a, b| {
                distance_sq(origin, a.position)
                    .total_cmp(&distance_sq(origin, b.position))
                    .then(a.handle.cmp(&b.handle))
            });
            candidates.truncate(assist.max_candidates as usize);
        }
        if let Some(kept) = keep
            && kept != hero
            && !candidates.iter().any(|c| c.handle == Handle::entity(kept))
            && let Some(position) = kept_position(world, kept, assist.candidate_layers)
        {
            candidates.push(Candidate {
                handle: Handle::entity(kept),
                position,
            });
        }

        let query = TargetQuery {
            origin,
            facing_yaw_deg,
            stick: input.stick,
            max_distance: assist.max_distance,
            max_angle_deg: assist.max_angle_deg,
            angle_weight: assist.angle_weight,
            distance_weight: assist.distance_weight,
            keep: keep.map(Handle::entity),
            keep_margin: assist.keep_margin,
            keep_angle_slack_deg: assist.keep_angle_slack_deg,
            keep_distance_slack: assist.keep_distance_slack,
            max_view_checks: assist.max_view_checks,
        };
        let eye = [origin[0], origin[1] + assist.eye_height, origin[2]];
        let clear_view = |handle: Handle, position: [f32; 3]| {
            let aim = [position[0], position[1] + assist.target_height, position[2]];
            clear_view(physics, filter.as_ref(), hero, eye, handle, aim)
        };
        let choice = match (input.switch, keep) {
            (Some(switch), Some(current)) => {
                let side = match switch {
                    TargetSwitch::Left => Side::Left,
                    TargetSwitch::Right => Side::Right,
                };
                target::switch(
                    &query,
                    Handle::entity(current),
                    side,
                    &candidates,
                    &mut scratch,
                    clear_view,
                )
            }
            _ => target::choose(&query, &candidates, &mut scratch, clear_view),
        };
        outcomes.push(Outcome {
            hero,
            state: TargetAssistState {
                target: choice.pick.and_then(|pick| pick.handle.as_entity()),
                view_checks: choice.view_checks,
            },
            unknown_layer: None,
        });
    }
    outcomes
}

fn distance_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
}

/// `entity`'s world translation and rotation quat: composed through its `Parent` chain, else its
/// own `Transform` (the rule the `spatial3d` feed uses).
fn pose(world: &World, entity: EntityId) -> Option<([f32; 3], [f32; 4])> {
    if let Some(pose) = TransformHierarchy::world_pose(world, entity) {
        return Some(pose);
    }
    let transform = world.get::<Transform>(entity).ok().flatten()?;
    Some((
        transform.translation,
        math::euler_xyz_degrees_to_quat(transform.rotation),
    ))
}

/// The kept target's world centre when it is alive and still a candidate on `layers`.
fn kept_position(world: &World, kept: EntityId, layers: u32) -> Option<[f32; 3]> {
    if !world.is_alive(kept) {
        return None;
    }
    let volume = world.get::<SpatialVolume>(kept).ok().flatten()?;
    if volume.layers & layers == 0 {
        return None;
    }
    pose(world, kept).map(|(translation, _)| translation)
}

/// A blocker hit this close to the aim point does not hide it: a surface touching the aim point
/// (the floor under a target's feet, the target's own perch) is contact, not cover. Metres.
const VIEW_END_EPS: f32 = 0.01;

/// Whether nothing on the blocker layers lies between `eye` and `aim`. No physics world or no
/// blocker layers is clear.
fn clear_view(
    physics: Option<&PhysicsWorld>,
    filter: Option<&SweepFilter>,
    hero: EntityId,
    eye: [f32; 3],
    handle: Handle,
    aim: [f32; 3],
) -> bool {
    let (Some(physics), Some(filter)) = (physics, filter) else {
        return true;
    };
    let delta = [aim[0] - eye[0], aim[1] - eye[1], aim[2] - eye[2]];
    let len = math::sqrt(delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]);
    if len == 0.0 {
        return true;
    }
    let sweep = Sweep::new(eye, delta, 0.0).excluding(hero);
    let target = handle.as_entity();
    physics
        .first_hit_skipping(&sweep, filter, target.as_slice())
        .is_none_or(|hit| hit.distance >= len - VIEW_END_EPS)
}

/// `L1346`, once per session.
fn report_no_index(world: &mut World) {
    if is_latched(world, code::TARGET_ASSIST_NO_INDEX, "target_assist_step") {
        return;
    }
    report(
        world,
        code::TARGET_ASSIST_NO_INDEX,
        "target_assist_step",
        "`target_assist_step` ran but no `Index3d` resource exists, so no target can be found: \
         schedule `spatial3d::rebuild::<Transform, TransformHierarchy>` before it",
    );
}

/// `L1345`, once per entity: its `blocked_by` names an undeclared physics layer.
fn report_unknown_layer(world: &mut World, hero: EntityId, error: &str) {
    let key = format!("target_assist:{hero}");
    if is_latched(world, code::TARGET_ASSIST_INVALID, &key) {
        return;
    }
    let named = crate::scene_physics::entity_label(world, hero);
    report(
        world,
        code::TARGET_ASSIST_INVALID,
        key,
        format!(
            "{named}'s `TargetAssist.blocked_by` is unusable ({error}), so it gets no target: \
             declare the layer in `physics.layers`, or remove it from `blocked_by`"
        ),
    );
}
