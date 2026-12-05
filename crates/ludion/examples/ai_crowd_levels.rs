//! **Two heroes walk through a crowd; soldiers think at full rate only near one of them.**
//!
//! A grid of soldiers stands still while two heroes cross it on straight paths. Every soldier has
//! an `AiRate`; `ludion::ai_levels::ai_levels_step` rewrites it each tick from the soldier's
//! distance to the nearer hero, in the bands of the one `AiLevels` director: `full` within
//! [`NEAR_M`], `reduced` every [`MID_PERIOD`] ticks within [`MID_M`], and beyond that `group_only`
//! for a squad member (its squad's own mind thinks for it) or `reduced` every [`FAR_PERIOD`] ticks
//! for the rest. A soldier goes `Alert` while it runs at full rate.
//!
//! **The game opts in and schedules the step.** `register_machine::<Soldier>` and
//! `ludion::ai_levels::register` add the components; `hero_walk` moves the heroes, then
//! `ai_levels_step` sets the levels, then `ai_tick::<Soldier>` runs the minds — so a band change
//! applies the same tick.
//!
//! Everything above the harness divider is copyable into a real game.
//!
//! Run it headless (prints how many soldiers run at each level, once a second):
//!
//! ```text
//! cargo run -p ludion --example ai_crowd_levels
//! ```

use ludion::ai::{AiLevel, AiRate, Cx, Group, GroupMember, Machine, Mind, Step, ai_tick};
use ludion::ai_levels::{AiFocus, ai_levels_step};
use ludion::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Soldier {
    Root,
    Idle,
    Alert,
}

/// A soldier's (or squad's) record of its own updates, in gameplay ticks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Drill {
    /// How many update walks ran.
    pub updates: u32,
    /// The gameplay tick of the last one.
    pub last_update: u64,
    /// The longest gap between two of them.
    pub max_gap: u64,
}

impl Machine for Soldier {
    type Blackboard = Drill;
    type Event = ();
    const NAME: &'static str = "Soldier";
    const ROOT: Self = Soldier::Root;
    const ALL: &'static [Self] = &[Soldier::Root, Soldier::Idle, Soldier::Alert];

    fn parent(s: Self) -> Option<Self> {
        (s != Soldier::Root).then_some(Soldier::Root)
    }
    fn initial(s: Self) -> Option<Self> {
        (s == Soldier::Root).then_some(Soldier::Idle)
    }
    fn update(cx: &mut Cx<'_, Self>, s: Self) -> Step<Self> {
        if s == Soldier::Root {
            let now = cx.ctx.game_time.ticks();
            if cx.bb.updates > 0 {
                cx.bb.max_gap = cx.bb.max_gap.max(now - cx.bb.last_update);
            }
            cx.bb.updates += 1;
            cx.bb.last_update = now;
            return Step::Stay;
        }
        let full = cx
            .world
            .component::<AiRate>(cx.agent)
            .is_some_and(|rate| rate.level == AiLevel::Full);
        match (s, full) {
            (Soldier::Idle, true) => Step::Go(Soldier::Alert),
            (Soldier::Alert, false) => Step::Go(Soldier::Idle),
            _ => Step::Stay,
        }
    }
}

/// A hero's straight walk: metres added to its position every gameplay tick.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Walk {
    pub step: [f32; 3],
}

/// Moves every hero one step along its walk, on the ticks gameplay time moves.
fn hero_walk(world: &mut World, ctx: &SystemCtx) {
    if !ctx.game_advanced() {
        return;
    }
    let walks: Vec<(EntityId, [f32; 3])> = world
        .query_ids::<(&Walk,)>()
        .map(|(id, (walk,))| (id, walk.step))
        .collect();
    for (id, step) in walks {
        if let Some(transform) = world.component_mut::<Transform>(id) {
            for (axis, delta) in transform.translation.iter_mut().zip(step) {
                *axis += delta;
            }
        }
    }
}

/// The game: register the machine and the level components, then heroes → levels → minds.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|registry| {
            ludion::ai::register_machine::<Soldier>(registry)?;
            registry.register::<Drill>("Drill")?;
            registry.register::<Walk>("Walk")?;
            ludion::ai_levels::register(registry)
        })
        .system("hero_walk", hero_walk)
        .system("ai_levels", ai_levels_step)
        .system("soldier_ai", ai_tick::<Soldier>)
}

/// The director's bands: `full` closer than 8 m, `reduced` every 4 ticks closer than 20 m, a band
/// left 4 m past its edge; beyond, `group_only` or `reduced` every 8 ticks.
pub const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: director
    components:
      AiLevels:
        near_m: 8
        mid_m: 20
        hysteresis_m: 4
        mid_period_ticks: 4
        far_period_ticks: 8
";

// --- Harness (not part of the game) ---------------------------------------------------------------

/// The director's bands, as [`SCENE`] writes them.
pub const NEAR_M: f32 = 8.0;
pub const MID_M: f32 = 20.0;
pub const HYSTERESIS_M: f32 = 4.0;
pub const MID_PERIOD: u32 = 4;
pub const FAR_PERIOD: u32 = 8;

/// Soldiers per side of the square grid, and the metres between two of them.
pub const GRID: usize = 14;
pub const SPACING: f32 = 3.0;

/// The heroes' start points and steps: A walks +X along z = 0, B walks −Z along x = 0; they cross
/// at the origin on tick 400.
pub const HERO_A: ([f32; 3], [f32; 3]) = ([-60.0, 0.0, 0.0], [0.15, 0.0, 0.0]);
pub const HERO_B: ([f32; 3], [f32; 3]) = ([0.0, 0.0, 60.0], [0.0, 0.0, -0.15]);

/// The last tick the harness runs: both heroes are 60 m past the origin.
pub const LAST_TICK: u64 = 800;

/// The crowd: the heroes, the soldiers in grid order and the squad entities.
pub struct Crowd {
    pub heroes: [EntityId; 2],
    pub soldiers: Vec<EntityId>,
    pub squads: Vec<EntityId>,
}

/// The position of grid cell `(row, col)`, centred on the origin.
pub fn cell(row: usize, col: usize) -> [f32; 3] {
    let half = (GRID - 1) as f32 * SPACING / 2.0;
    [
        col as f32 * SPACING - half,
        0.0,
        row as f32 * SPACING - half,
    ]
}

/// Whether the soldier at `(row, col)` is a squad member: a checkerboard, half of the crowd.
pub fn is_member(row: usize, col: usize) -> bool {
    (row + col).is_multiple_of(2)
}

/// Spawns two heroes, four squads (one per grid quadrant, each with its own mind) and the grid.
pub fn spawn(world: &mut World) -> Crowd {
    let at = |translation| Transform {
        translation,
        ..Transform::default()
    };
    let heroes = [HERO_A, HERO_B].map(|(start, step)| {
        let hero = world.spawn();
        world.insert(hero, at(start)).unwrap();
        world.insert(hero, AiFocus {}).unwrap();
        world.insert(hero, Walk { step }).unwrap();
        hero
    });
    let squads: Vec<EntityId> = (0..4)
        .map(|_| {
            let squad = world.spawn();
            world
                .insert(
                    squad,
                    Group {
                        kind: "squad".into(),
                    },
                )
                .unwrap();
            world.insert(squad, Mind::<Soldier>::default()).unwrap();
            squad
        })
        .collect();
    let mut soldiers = Vec::new();
    for row in 0..GRID {
        for col in 0..GRID {
            let soldier = world.spawn();
            world.insert(soldier, at(cell(row, col))).unwrap();
            world.insert(soldier, Mind::<Soldier>::default()).unwrap();
            world.insert(soldier, AiRate::default()).unwrap();
            if is_member(row, col) {
                let quadrant = 2 * (row * 2 / GRID) + col * 2 / GRID;
                let member = GroupMember {
                    group: Some(squads[quadrant]),
                    role: 0,
                };
                world.insert(soldier, member).unwrap();
            }
            soldiers.push(soldier);
        }
    }
    Crowd {
        heroes,
        soldiers,
        squads,
    }
}

/// The engine with the director loaded and the crowd spawned.
pub fn build() -> Result<(Engine, Crowd), String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.load_inline_scene(SCENE).map_err(|diagnostics| {
        diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    let crowd = spawn(engine.world_mut());
    Ok((engine, crowd))
}

/// Every rated soldier's current level, in ascending entity order.
pub fn levels(world: &World) -> Vec<(EntityId, AiLevel)> {
    let mut out: Vec<(EntityId, AiLevel)> = world
        .entities()
        .filter_map(|id| world.component::<AiRate>(id).map(|rate| (id, rate.level)))
        .collect();
    out.sort_by_key(|&(id, _)| id);
    out
}

/// An agent's (soldier's or squad's) update record.
pub fn drill(world: &World, id: EntityId) -> Drill {
    world.component::<Drill>(id).cloned().unwrap_or_default()
}

/// An entity's position.
pub fn position(world: &World, id: EntityId) -> [f32; 3] {
    world
        .component::<Transform>(id)
        .map_or([0.0; 3], |t| t.translation)
}

/// How many soldiers run at `full`, `reduced` and `group_only`.
pub fn counts(world: &World) -> [usize; 3] {
    let mut counts = [0; 3];
    for (_, level) in levels(world) {
        counts[match level {
            AiLevel::Full => 0,
            AiLevel::Reduced => 1,
            AiLevel::GroupOnly => 2,
        }] += 1;
    }
    counts
}

fn main() -> ExitCode {
    let (mut engine, crowd) = match build() {
        Ok(built) => built,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "{} soldiers ({} in 4 squads), 2 heroes",
        crowd.soldiers.len(),
        crowd.soldiers.len() / 2
    );
    while engine.frame().as_u64() <= LAST_TICK {
        let tick = engine.frame().as_u64();
        engine.advance_live();
        if tick.is_multiple_of(60) {
            let [full, reduced, group_only] = counts(engine.world());
            println!(
                "t={:>2}s full {full:>3}  reduced {reduced:>3}  group_only {group_only:>3}",
                tick / 60
            );
        }
    }
    let updates: u32 = crowd
        .soldiers
        .iter()
        .map(|&id| drill(engine.world(), id).updates)
        .sum();
    println!(
        "soldier updates: {updates} of {} at full rate",
        crowd.soldiers.len() as u64 * (LAST_TICK + 1)
    );
    ExitCode::SUCCESS
}
