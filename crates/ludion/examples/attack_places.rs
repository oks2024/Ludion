//! **Soldiers queue around two heroes; only a few attack each one at a time.**
//!
//! Two heroes stand 40 m apart, each with `AttackPlaces`: a ring of 8 places and a `limit` of how
//! many attack at once. Every soldier carries an `Attacker` naming its hero.
//! `ludion::attack_places::attack_places_step` resolves each soldier to `attacking` or `waiting` on
//! a ring place, or `refused` when the ring is full, and writes the place's world point; the
//! soldiers walk there. While `hero_a` fights alone the game raises its `limit` by one every
//! [`GROW_TICKS`] up to [`MAX_LIMIT`]; when an ally arrives at [`ALLY_TICK`] it drops back to
//! [`ALLY_LIMIT`] and the latest admitted attackers go back to waiting. At [`DEATH_TICK`] one
//! attacker falls and the earliest waiter takes its turn.
//!
//! The step decides who attacks and where the rest stand; damage, courage and timing stay in the
//! game.
//!
//! Everything above the harness divider is copyable into a real game.
//!
//! Run it headless (prints each hero's limit and how many attack, wait and are refused, once a
//! second):
//!
//! ```text
//! cargo run -p ludion --example attack_places
//! ```

use ludion::attack_places::{AttackPlaces, AttackState, Attacker, attack_places_step};
use ludion::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// Marks a hero whose attack limit follows the pressure schedule.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Pressure {}

/// A soldier's walking speed, in metres per gameplay tick along each axis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Walk {
    pub speed: f32,
}

/// Ticks between two raises of a lone hero's limit.
pub const GROW_TICKS: u64 = 60;
/// The highest limit a lone hero reaches.
pub const MAX_LIMIT: u32 = 6;
/// The tick an ally joins `hero_a`.
pub const ALLY_TICK: u64 = 420;
/// `hero_a`'s limit once the ally is there.
pub const ALLY_LIMIT: u32 = 2;
/// How far from its hero a soldier without a place stops, in metres.
pub const WAIT_M: f32 = 4.0;

/// The limit the pressure schedule gives a hero on gameplay tick `tick`.
pub fn pressure_limit(tick: u64) -> u32 {
    if tick >= ALLY_TICK {
        ALLY_LIMIT
    } else {
        (1 + tick / GROW_TICKS).min(u64::from(MAX_LIMIT)) as u32
    }
}

/// Rewrites the `limit` of every hero under [`Pressure`] from the schedule.
fn pressure(world: &mut World, ctx: &SystemCtx) {
    if !ctx.game_advanced() {
        return;
    }
    let limit = pressure_limit(ctx.game_time.ticks());
    let heroes: Vec<EntityId> = world
        .query_ids::<(&Pressure,)>()
        .map(|(id, _)| id)
        .collect();
    for hero in heroes {
        if let Some(places) = world.component_mut::<AttackPlaces>(hero)
            && places.limit != limit
        {
            places.limit = limit;
        }
    }
}

/// Moves `from` at most `speed` metres toward `to` along each horizontal axis.
fn step_toward(from: &mut [f32; 3], to: [f32; 3], speed: f32) {
    for axis in [0, 2] {
        from[axis] += (to[axis] - from[axis]).clamp(-speed, speed);
    }
}

/// Walks each soldier to its place when it holds one, else toward its target until [`WAIT_M`]
/// away.
fn soldier_walk(world: &mut World, ctx: &SystemCtx) {
    if !ctx.game_advanced() {
        return;
    }
    let mut soldiers: Vec<(EntityId, f32, Attacker)> = world
        .query_ids::<(&Walk, &Attacker)>()
        .map(|(id, (walk, attacker))| (id, walk.speed, attacker.clone()))
        .collect();
    soldiers.sort_by_key(|&(id, ..)| id);
    for (id, speed, attacker) in soldiers {
        let goal = match (attacker.point, attacker.target) {
            (Some(point), _) => Some(point),
            (None, Some(target)) => world.component::<Transform>(target).and_then(|hero| {
                let at = world.component::<Transform>(id)?.translation;
                let (dx, dz) = (hero.translation[0] - at[0], hero.translation[2] - at[2]);
                (dx * dx + dz * dz > WAIT_M * WAIT_M).then_some(hero.translation)
            }),
            (None, None) => None,
        };
        if let Some(goal) = goal
            && let Some(transform) = world.component_mut::<Transform>(id)
        {
            step_toward(&mut transform.translation, goal, speed);
        }
    }
}

/// The game: register the components, then pressure → walk → attack places.
pub fn game() -> EngineBuilder {
    Engine::builder()
        .components(|registry| {
            registry.register::<Pressure>("Pressure")?;
            registry.register::<Walk>("Walk")?;
            ludion::attack_places::register(registry)
        })
        .system("pressure", pressure)
        .system("soldier_walk", soldier_walk)
        .system("attack_places", attack_places_step)
}

/// `hero_a` alone under pressure at the origin; `hero_b` 40 m away with a fixed limit of 3.
pub const SCENE: &str = "\
format: 1
seed: 1
entities:
  - name: hero_a
    components:
      Transform:
        translation:
          - 0
          - 0
          - 0
      AttackPlaces:
        limit: 1
        ring:
          radius: 1.6
          count: 8
      Pressure: {}
  - name: hero_b
    components:
      Transform:
        translation:
          - 40
          - 0
          - 0
      AttackPlaces:
        limit: 3
        ring:
          radius: 1.6
          count: 8
";

// --- Harness (not part of the game) ---------------------------------------------------------------

/// Soldiers around `hero_a` and `hero_b`, and how far from their hero they start.
pub const SOLDIERS_A: usize = 24;
pub const SOLDIERS_B: usize = 8;
pub const START_M: f32 = 10.0;
/// Every soldier's speed, in metres per tick along each axis.
pub const SPEED: f32 = 0.08;
/// The tick the harness kills one of `hero_a`'s attackers.
pub const DEATH_TICK: u64 = 480;
/// The last tick the harness runs.
pub const LAST_TICK: u64 = 600;

/// The two heroes and their soldiers, in spawn order.
pub struct Battle {
    pub heroes: [EntityId; 2],
    pub soldiers: [Vec<EntityId>; 2],
}

/// The first entity named `name`.
pub fn find(world: &World, name: &str) -> EntityId {
    world
        .entities()
        .find(|&id| matches!(world.get::<Name>(id), Ok(Some(n)) if n.0 == name))
        .unwrap_or_else(|| panic!("the scene has no entity named {name}"))
}

/// An entity's position.
pub fn position(world: &World, id: EntityId) -> [f32; 3] {
    world
        .component::<Transform>(id)
        .map_or([0.0; 3], |t| t.translation)
}

/// Spawns `count` soldiers evenly on a circle of [`START_M`] around `hero`, each attacking it.
fn spawn_around(world: &mut World, hero: EntityId, count: usize) -> Vec<EntityId> {
    let centre = position(world, hero);
    (0..count)
        .map(|i| {
            let theta = core::f32::consts::TAU * (i as f32 + 0.5) / count as f32;
            let translation = [
                centre[0] + START_M * math::cos(theta),
                centre[1],
                centre[2] + START_M * math::sin(theta),
            ];
            let soldier = world.spawn();
            let transform = Transform {
                translation,
                ..Transform::default()
            };
            world.insert(soldier, transform).unwrap();
            world.insert(soldier, Walk { speed: SPEED }).unwrap();
            let attacker = Attacker {
                target: Some(hero),
                ..Attacker::default()
            };
            world.insert(soldier, attacker).unwrap();
            soldier
        })
        .collect()
}

/// Spawns both heroes' soldiers.
pub fn spawn(world: &mut World) -> Battle {
    let heroes = [find(world, "hero_a"), find(world, "hero_b")];
    let soldiers = [
        spawn_around(world, heroes[0], SOLDIERS_A),
        spawn_around(world, heroes[1], SOLDIERS_B),
    ];
    Battle { heroes, soldiers }
}

/// The engine with the scene loaded and the soldiers spawned.
pub fn build() -> Result<(Engine, Battle), String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.load_inline_scene(SCENE).map_err(|diagnostics| {
        diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    let battle = spawn(engine.world_mut());
    Ok((engine, battle))
}

/// Every live attacker of `hero` with its state, in ascending entity order.
pub fn attackers_of(world: &World, hero: EntityId) -> Vec<(EntityId, Attacker)> {
    let mut out: Vec<(EntityId, Attacker)> = world
        .entities()
        .filter_map(|id| world.component::<Attacker>(id).map(|a| (id, a.clone())))
        .filter(|(_, a)| a.target == Some(hero))
        .collect();
    out.sort_by_key(|&(id, _)| id);
    out
}

/// How many of `hero`'s attackers are attacking, waiting and refused.
pub fn tally(world: &World, hero: EntityId) -> [usize; 3] {
    let mut counts = [0; 3];
    for (_, attacker) in attackers_of(world, hero) {
        match attacker.state {
            AttackState::Attacking => counts[0] += 1,
            AttackState::Waiting => counts[1] += 1,
            AttackState::Refused => counts[2] += 1,
            AttackState::Idle => {}
        }
    }
    counts
}

/// A hero's current `limit`.
pub fn limit(world: &World, hero: EntityId) -> u32 {
    world.component::<AttackPlaces>(hero).map_or(0, |p| p.limit)
}

/// Despawns the attacking holder of `hero` with the lowest id; returns it.
pub fn kill_one_attacker(world: &mut World, hero: EntityId) -> Option<EntityId> {
    let victim = attackers_of(world, hero)
        .into_iter()
        .find(|(_, a)| a.state == AttackState::Attacking)
        .map(|(id, _)| id)?;
    world.despawn(victim).ok()?;
    Some(victim)
}

/// Advances one frame, killing one of `hero_a`'s attackers first on [`DEATH_TICK`]; returns the
/// fallen soldier, if any.
pub fn advance(engine: &mut Engine, battle: &Battle) -> Option<EntityId> {
    let fallen = (engine.frame().as_u64() == DEATH_TICK)
        .then(|| kill_one_attacker(engine.world_mut(), battle.heroes[0]))
        .flatten();
    engine.advance_live();
    fallen
}

fn main() -> ExitCode {
    let (mut engine, battle) = match build() {
        Ok(built) => built,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "{} soldiers on hero_a, {} on hero_b; 8 places each",
        battle.soldiers[0].len(),
        battle.soldiers[1].len()
    );
    while engine.frame().as_u64() <= LAST_TICK {
        let tick = engine.frame().as_u64();
        if let Some(fallen) = advance(&mut engine, &battle) {
            println!("t={tick} an attacker of hero_a falls ({fallen:?})");
        }
        if tick.is_multiple_of(60) {
            let world = engine.world();
            let line = ["hero_a", "hero_b"]
                .iter()
                .zip(battle.heroes)
                .map(|(name, hero)| {
                    let [attacking, waiting, refused] = tally(world, hero);
                    format!(
                        "{name} limit {} attack {attacking} wait {waiting} refused {refused:>2}",
                        limit(world, hero)
                    )
                });
            println!(
                "t={:>2}s {}",
                tick / 60,
                line.collect::<Vec<_>>().join("  |  ")
            );
        }
    }
    ExitCode::SUCCESS
}
