//! The AI level driver: [`ai_levels_step`] sets every agent's `AiRate` from its distance to the
//! nearest [`AiFocus`] hero, in the bands of the world's one [`AiLevels`] director.
//!
//! **Bands.** Closer than `near_m` → `full`; closer than `mid_m` → `reduced` at
//! `mid_period_ticks`; beyond → `group_only` for a member of a live `Group`, else `reduced` at
//! `far_period_ticks`. A band is left only `hysteresis_m` past its outer edge, and entered only
//! inside its own edge, so an agent standing on an edge does not flap. With
//! `perceiver_period_ticks` set, the same band also writes the agent's `Perceiver.period_ticks`.
//!
//! **Scheduling.** A game registers the components with [`register`] and schedules
//! `… mover → ai_levels_step → ai_tick::<M>`. `ai_tick` reads `AiRate` at dispatch, so a band
//! change applies the same tick; positions are read as they stand when the step runs. A world
//! without `AiLevels` is untouched; with more than one, the lowest entity id drives and `L4128` is
//! reported once.
//!
//! **Determinism.** Serial, in ascending entity order, with `f32` add and multiply only (squared
//! distances, no square root). The current band is read back from the agent's own `AiRate`, so the
//! driver keeps no state of its own: the only hashed writes are `AiRate` and `Perceiver.period_ticks`,
//! each made only when the value changes, each a pure function of positions and the current rate.
//! Heroes are sim entities with a pose, never the camera.

use ludion_ai::{AiLevel, AiRate, Group, GroupMember};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::{Registry, SystemCtx, World};

use crate::components::{AiFocus, AiLevels, Perceiver, register_ai_levels_components};
use crate::diagnostics::{is_latched, report};
use crate::hierarchy::world_transform;

/// Registers the AI level components ([`AiFocus`], [`AiLevels`]) for
/// [`EngineBuilder::components`]. Opt-in, so no other game's registration order or world hash
/// moves.
///
/// ```
/// let mut registry = ludion_ecs::Registry::new();
/// ludion_engine::ai_levels::register(&mut registry).unwrap();
/// assert!(registry.get("AiLevels").is_some());
/// ```
///
/// [`EngineBuilder::components`]: crate::EngineBuilder::components
pub fn register(registry: &mut Registry) -> Result<(), Diagnostic> {
    register_ai_levels_components(registry)
}

/// An agent's distance band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Band {
    Near,
    Mid,
    Far,
}

impl Band {
    /// The band an `AiRate` was written for: `full` is near, `reduced` at the mid period is mid,
    /// anything else is far.
    fn of(rate: &AiRate, levels: &AiLevels) -> Band {
        match rate.level {
            AiLevel::Full => Band::Near,
            AiLevel::Reduced if rate.period_ticks == levels.mid_period_ticks => Band::Mid,
            _ => Band::Far,
        }
    }

    fn index(self) -> usize {
        match self {
            Band::Near => 0,
            Band::Mid => 1,
            Band::Far => 2,
        }
    }
}

/// The band after `current` for an agent `d2` square metres from the nearest hero.
pub(crate) fn band(current: Band, d2: f32, levels: &AiLevels) -> Band {
    let h = levels.hysteresis_m;
    let near = levels.near_m * levels.near_m;
    let mid = levels.mid_m * levels.mid_m;
    let near_out = (levels.near_m + h) * (levels.near_m + h);
    let mid_out = (levels.mid_m + h) * (levels.mid_m + h);
    match current {
        Band::Near if d2 <= near_out => Band::Near,
        Band::Near if d2 <= mid_out => Band::Mid,
        Band::Near => Band::Far,
        Band::Mid if d2 < near => Band::Near,
        Band::Mid if d2 > mid_out => Band::Far,
        Band::Mid => Band::Mid,
        Band::Far if d2 < near => Band::Near,
        Band::Far if d2 < mid => Band::Mid,
        Band::Far => Band::Far,
    }
}

/// Sets every [`AiRate`] agent's level from its distance to the nearest [`AiFocus`] hero, in the
/// bands of the lowest-id [`AiLevels`]; a no-op without one.
pub fn ai_levels_step(world: &mut World, _ctx: &SystemCtx) {
    let mut directors: Vec<EntityId> = world
        .query_ids::<(&AiLevels,)>()
        .map(|(id, _)| id)
        .collect();
    directors.sort();
    let Some(&director) = directors.first() else {
        return;
    };
    if directors.len() > 1 {
        report_duplicate(world, director, directors.len());
    }
    let Some(levels) = world.component::<AiLevels>(director).cloned() else {
        return;
    };

    let mut heroes: Vec<EntityId> = world.query_ids::<(&AiFocus,)>().map(|(id, _)| id).collect();
    heroes.sort();
    let heroes: Vec<[f32; 3]> = heroes
        .into_iter()
        .filter_map(|id| world_transform(world, id).map(|pose| pose.trs.translation))
        .collect();

    let mut agents: Vec<EntityId> = world.query_ids::<(&AiRate,)>().map(|(id, _)| id).collect();
    agents.sort();
    for agent in agents {
        let Some(at) = world_transform(world, agent).map(|pose| pose.trs.translation) else {
            continue;
        };
        let Some(rate) = world.component::<AiRate>(agent) else {
            continue;
        };
        let d2 = heroes
            .iter()
            .map(|hero| {
                let (x, y, z) = (at[0] - hero[0], at[1] - hero[1], at[2] - hero[2]);
                x * x + y * y + z * z
            })
            .fold(f32::INFINITY, f32::min);
        let next = band(Band::of(rate, &levels), d2, &levels);
        let wanted = match next {
            Band::Near => AiRate {
                level: AiLevel::Full,
                ..rate.clone()
            },
            Band::Mid => AiRate {
                level: AiLevel::Reduced,
                period_ticks: levels.mid_period_ticks,
            },
            Band::Far if in_live_group(world, agent) => AiRate {
                level: AiLevel::GroupOnly,
                ..rate.clone()
            },
            Band::Far => AiRate {
                level: AiLevel::Reduced,
                period_ticks: levels.far_period_ticks,
            },
        };
        if *rate != wanted
            && let Some(rate) = world.component_mut::<AiRate>(agent)
        {
            *rate = wanted;
        }
        if let Some(periods) = levels.perceiver_period_ticks {
            let period = periods[next.index()];
            if world
                .component::<Perceiver>(agent)
                .is_some_and(|perceiver| perceiver.period_ticks != period)
                && let Some(perceiver) = world.component_mut::<Perceiver>(agent)
            {
                perceiver.period_ticks = period;
            }
        }
    }
}

/// Whether `agent`'s `GroupMember` names a live entity with `Group`.
fn in_live_group(world: &World, agent: EntityId) -> bool {
    world
        .component::<GroupMember>(agent)
        .and_then(|member| member.group)
        .is_some_and(|group| world.is_alive(group) && world.has::<Group>(group))
}

/// `L4128`, once: more than one `AiLevels`.
fn report_duplicate(world: &mut World, director: EntityId, count: usize) {
    if is_latched(world, code::AI_LEVELS_DUPLICATE, "ai_levels_step") {
        return;
    }
    let named = crate::scene_physics::entity_label(world, director);
    report(
        world,
        code::AI_LEVELS_DUPLICATE,
        "ai_levels_step",
        format!(
            "{count} entities have `AiLevels`; {named}, the lowest id, drives the bands and the \
             others are ignored: keep a single `AiLevels`"
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels() -> AiLevels {
        AiLevels::default() // near 20, mid 60, hysteresis 4
    }

    fn at(current: Band, d: f32) -> Band {
        band(current, d * d, &levels())
    }

    #[test]
    fn near_holds_to_near_plus_h_then_mid_to_mid_plus_h() {
        assert_eq!(at(Band::Near, 0.0), Band::Near);
        assert_eq!(at(Band::Near, 23.9), Band::Near);
        assert_eq!(at(Band::Near, 24.0), Band::Near);
        assert_eq!(at(Band::Near, 24.1), Band::Mid);
        assert_eq!(at(Band::Near, 64.0), Band::Mid);
        assert_eq!(at(Band::Near, 64.1), Band::Far);
    }

    #[test]
    fn mid_enters_near_inside_near_and_leaves_past_mid_plus_h() {
        assert_eq!(at(Band::Mid, 19.9), Band::Near);
        assert_eq!(at(Band::Mid, 20.0), Band::Mid);
        assert_eq!(at(Band::Mid, 16.0), Band::Near);
        assert_eq!(at(Band::Mid, 24.0), Band::Mid);
        assert_eq!(at(Band::Mid, 60.0), Band::Mid);
        assert_eq!(at(Band::Mid, 64.0), Band::Mid);
        assert_eq!(at(Band::Mid, 64.1), Band::Far);
    }

    #[test]
    fn far_enters_inside_each_edge() {
        assert_eq!(at(Band::Far, 19.9), Band::Near);
        assert_eq!(at(Band::Far, 20.0), Band::Mid);
        assert_eq!(at(Band::Far, 59.9), Band::Mid);
        assert_eq!(at(Band::Far, 60.0), Band::Far);
        assert_eq!(at(Band::Far, 56.0), Band::Mid);
        assert_eq!(at(Band::Far, 64.0), Band::Far);
        assert_eq!(band(Band::Far, f32::INFINITY, &levels()), Band::Far);
        assert_eq!(band(Band::Near, f32::INFINITY, &levels()), Band::Far);
    }

    #[test]
    fn zero_hysteresis_is_plain_thresholds() {
        let levels = AiLevels {
            hysteresis_m: 0.0,
            ..AiLevels::default()
        };
        for current in [Band::Near, Band::Mid, Band::Far] {
            assert_eq!(band(current, 19.9 * 19.9, &levels), Band::Near);
            assert_eq!(band(current, 40.0 * 40.0, &levels), Band::Mid);
            assert_eq!(band(current, 60.1 * 60.1, &levels), Band::Far);
        }
    }

    #[test]
    fn the_band_is_read_back_from_the_rate() {
        let levels = levels();
        let rate = |level, period_ticks| AiRate {
            level,
            period_ticks,
        };
        assert_eq!(Band::of(&rate(AiLevel::Full, 7), &levels), Band::Near);
        assert_eq!(Band::of(&rate(AiLevel::Reduced, 4), &levels), Band::Mid);
        assert_eq!(Band::of(&rate(AiLevel::Reduced, 8), &levels), Band::Far);
        assert_eq!(Band::of(&rate(AiLevel::GroupOnly, 4), &levels), Band::Far);
    }
}
