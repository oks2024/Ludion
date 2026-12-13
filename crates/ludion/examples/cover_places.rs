//! **A player takes cover; six agents hide from its eye and hold their spots.**
//!
//! The scene has a low wall, a high wall, a wall with a window and two kinematic crates on the
//! `cover` layer. The `Player` attaches to the nearest place with a `CoverHolder`. Six agents then
//! ask `cover_candidates` for spots hidden from the player's eye when crouched, preferring one they
//! can lean out of standing, skip the held ones and claim the best; the queries of all of them are
//! issued in parallel. An agent whose claim is refused or lost chooses again. At [`PUSH_TICK`] the
//! harness pushes a crate that an agent holds: the hold is lost as `moving` and the agent hides
//! somewhere else.
//!
//! Everything above the harness divider is copyable into a real game.
//!
//! Run it headless (prints the holds once a second, and each lost hold as it happens):
//!
//! ```text
//! cargo run -p ludion --example cover_places
//! ```

use ludion::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::process::ExitCode;

// --- The game (copyable) -------------------------------------------------------------------------

/// The body the player drives; its `Transform` is at the feet.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy)]
struct Player {}

/// Attaches the player to the nearest place and reads what `cover_update` made of the claim.
fn take_cover(world: &mut World, _ctx: &SystemCtx) {
    let players: Vec<(EntityId, [f32; 3])> = world
        .query_ids::<(&Player, &Transform)>()
        .map(|(id, (_, transform))| (id, transform.translation))
        .collect();
    for (id, feet) in players {
        let holder = world.component::<CoverHolder>(id);
        let want = match holder.map(|holder| holder.state) {
            Some(CoverHoldState::Held) => {
                let spot = holder.and_then(|holder| holder.spot).expect("a held spot");
                let cover = world.resource::<Cover>().expect("cover is on");
                let stand = cover.position(spot).expect("the place exists");
                let [x, z] = cover.place(spot.place).expect("the place exists").facing;
                // A real game walks the body to `stand`; this one puts it there, facing the side.
                if let Some(transform) = world.component_mut::<Transform>(id) {
                    transform.translation = stand;
                    transform.rotation = [0.0, math::atan2(-x, -z).to_degrees(), 0.0];
                }
                continue;
            }
            // `holder.reason` says why (`Taken`, `Moving`, ...). Let go: the next tick claims anew.
            Some(CoverHoldState::Refused | CoverHoldState::Lost) => None,
            Some(CoverHoldState::Idle) | None => world
                .resource::<Cover>()
                .and_then(|cover| cover.spot_at(feet, 2.0)),
        };
        if let Some(holder) = world.component_mut::<CoverHolder>(id) {
            holder.want = want;
        } else {
            let holder = CoverHolder {
                want,
                ..CoverHolder::default()
            };
            world.insert(id, holder).expect("the player is alive");
        }
    }
}

/// An agent that hides from the player.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy)]
pub struct Hider {}

/// Rows per chunk: part of the determinism contract, so a constant, never the machine's thread count.
const CHUNK: usize = 2;

/// The best free spot that hides a crouched body from `eye`: one it can lean out of, else the
/// nearest.
fn pick(world: &World, id: EntityId, eye: [f32; 3], from: [f32; 3]) -> Option<CoverSpot> {
    let posture = |height: f32| {
        vec![SightPoint {
            offset: [0.0, height, 0.0],
            blocked_by: vec!["default".to_string(), "cover".to_string()].into(),
        }]
    };
    let mut request = CoverRequest::new(
        from,
        [from[0] - 15.0, from[1] - 1.0, from[2] - 15.0],
        [from[0] + 15.0, from[1] + 2.0, from[2] + 15.0],
        vec![CoverThreat { eye, entity: None }],
        vec![posture(0.7), posture(1.6)], // crouched, standing
    );
    request.body = Some(id);
    request.max_results = 64;
    let found = cover_candidates(world, &request).expect("a valid request");
    // One threat: exposure 0 is crouched, 1 standing; each posture has one point.
    let rank = |c: &CoverCandidate| {
        let leans = c.exposure[1]
            .lean
            .iter()
            .flatten()
            .any(|&hidden| hidden == 0);
        (!leans, c.distance)
    };
    found
        .iter()
        .filter(|c| c.held_by.is_none() && c.exposure[0].hidden == 1)
        .min_by(|a, b| {
            let (a, b) = (rank(a), rank(b));
            a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
        })
        .map(|c| c.spot)
}

/// Writes `want` on every hider that holds nothing.
fn hide(world: &mut World, _ctx: &SystemCtx) {
    let Some(eye) = world
        .query_ids::<(&Player, &Transform)>()
        .next()
        .map(|(_, (_, at))| {
            let [x, y, z] = at.translation;
            [x, y + 1.6, z]
        })
    else {
        return;
    };
    type Wants = Vec<(EntityId, Option<CoverSpot>)>;
    // Read only: every agent's query, over the engine's worker threads.
    let read: &World = world;
    let wants = read.par_join_fold::<(&Hider, &CoverHolder, &Transform), Wants, Wants>(
        CHUNK,
        |rows| {
            rows.filter_map(|(id, (_, holder, at))| match holder.state {
                CoverHoldState::Held => None,
                // Let go, and choose again on the next tick.
                CoverHoldState::Refused | CoverHoldState::Lost => Some((id, None)),
                CoverHoldState::Idle => Some((id, pick(read, id, eye, at.translation))),
            })
            .collect()
        },
        Vec::new(),
        |mut all, part| {
            all.extend(part);
            all
        },
    );
    for (id, want) in wants {
        if let Some(holder) = world.component_mut::<CoverHolder>(id) {
            holder.want = want;
        }
    }
}

/// The game: cover on the `cover` layer, then the player, then the agents.
pub fn game() -> EngineBuilder {
    let config = CoverConfig {
        layers: vec!["cover".to_string()].into(),
        ..CoverConfig::default()
    };
    Engine::builder()
        .cover(config)
        .components(|registry| {
            registry.register::<Player>("Player")?;
            registry.register::<Hider>("Hider")
        })
        .system("cover_update", cover_update)
        .system("take_cover", take_cover)
        .system("hide", hide)
}

/// The walls, the crates and the player; the agents arrive later.
pub const SCENE: &str = "\
format: 1
seed: 1
physics:
  space: free
  layers:
    - name: cover
entities:
  - name: floor
    components:
      Transform:
        translation:
          - 0.0
          - -0.5
          - 2.0
      Collider:
        shape:
          box:
            half_extents:
              - 15.0
              - 0.5
              - 15.0
        body: static
  - name: low_wall
    components:
      Transform:
        translation:
          - -7.0
          - 0.5
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 2.0
              - 0.5
              - 0.25
        body: static
        layer: cover
  - name: high_wall
    components:
      Transform:
        translation:
          - 0.0
          - 1.1
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 2.0
              - 1.1
              - 0.25
        body: static
        layer: cover
  - name: window_sill
    components:
      Transform:
        translation:
          - 7.0
          - 0.45
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 2.0
              - 0.45
              - 0.25
        body: static
        layer: cover
  - name: window_left
    components:
      Transform:
        translation:
          - 5.25
          - 1.55
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 0.25
              - 0.65
              - 0.25
        body: static
        layer: cover
  - name: window_right
    components:
      Transform:
        translation:
          - 8.75
          - 1.55
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 0.25
              - 0.65
              - 0.25
        body: static
        layer: cover
  - name: window_lintel
    components:
      Transform:
        translation:
          - 7.0
          - 2.35
          - 0.0
      Collider:
        shape:
          box:
            half_extents:
              - 2.0
              - 0.15
              - 0.25
        body: static
        layer: cover
  - name: yard_crate
    components:
      Transform:
        translation:
          - 3.5
          - 0.75
          - -4.0
      Collider:
        shape:
          box:
            half_extents:
              - 0.6
              - 0.75
              - 0.6
        body: kinematic
        layer: cover
  - name: player_crate
    components:
      Transform:
        translation:
          - 0.0
          - 0.75
          - 10.0
      Collider:
        shape:
          box:
            half_extents:
              - 0.6
              - 0.75
              - 0.6
        body: kinematic
        layer: cover
  - name: player
    components:
      Transform:
        translation:
          - 0.0
          - 0.0
          - 8.5
      Player: {}
";

// --- Harness (not part of the game) ---------------------------------------------------------------

/// The tick the six agents arrive, once the crates have rested and offer places.
pub const AGENTS_TICK: u64 = 30;
/// The tick the harness pushes a held crate.
pub const PUSH_TICK: u64 = 120;
/// How far it pushes it along x, in metres.
pub const PUSH_M: f32 = 1.5;
/// The last tick the harness runs.
pub const LAST_TICK: u64 = 300;
/// Where the agents arrive, as `[x, z]`.
pub const AGENTS: [[f32; 2]; 6] = [
    [-8.0, -3.0],
    [-5.0, -4.0],
    [-1.0, -3.0],
    [2.0, -6.0],
    [5.0, -4.0],
    [8.0, -3.0],
];

/// The first entity named `name`.
pub fn find(world: &World, name: &str) -> EntityId {
    world
        .entities()
        .find(|&id| matches!(world.get::<Name>(id), Ok(Some(n)) if n.0 == name))
        .unwrap_or_else(|| panic!("the scene has no entity named {name}"))
}

/// The engine with the scene loaded.
pub fn build() -> Result<Engine, String> {
    let mut engine = game().build().map_err(|d| d.to_string())?;
    engine.load_inline_scene(SCENE).map_err(|diagnostics| {
        diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    Ok(engine)
}

/// Spawns the agents at [`AGENTS`], each with an empty holder.
pub fn spawn_agents(world: &mut World) {
    for [x, z] in AGENTS {
        let agent = world.spawn();
        let at = Transform {
            translation: [x, 0.0, z],
            ..Transform::default()
        };
        world.insert(agent, at).unwrap();
        world.insert(agent, Hider {}).unwrap();
        world.insert(agent, CoverHolder::default()).unwrap();
    }
}

/// Every holder, the player's first, then the agents', in ascending entity order.
pub fn holders(world: &World) -> Vec<(EntityId, CoverHolder)> {
    let player = find(world, "player");
    let mut out: Vec<(EntityId, CoverHolder)> = world
        .entities()
        .filter_map(|id| world.component::<CoverHolder>(id).map(|h| (id, h.clone())))
        .collect();
    out.sort_by_key(|&(id, _)| (id != player, id));
    out
}

/// Pushes the yard crate if an agent holds a spot on it; returns that agent.
pub fn push_held_crate(world: &mut World) -> Option<EntityId> {
    let crate_ = find(world, "yard_crate");
    let (holder, _) = holders(world)
        .into_iter()
        .find(|(_, h)| h.state == CoverHoldState::Held && h.sources.contains(&crate_))?;
    world.component_mut::<Transform>(crate_)?.translation[0] += PUSH_M;
    Some(holder)
}

/// Advances one frame: the agents arrive on [`AGENTS_TICK`] and a held crate is pushed on
/// [`PUSH_TICK`], both before the frame runs. Returns the agent whose crate was pushed.
pub fn advance(engine: &mut Engine) -> Option<EntityId> {
    let tick = engine.frame().as_u64();
    if tick == AGENTS_TICK {
        spawn_agents(engine.world_mut());
    }
    let pushed = (tick == PUSH_TICK)
        .then(|| push_held_crate(engine.world_mut()))
        .flatten();
    engine.advance_live();
    pushed
}

fn main() -> ExitCode {
    let mut engine = match build() {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let mut refused = 0;
    let mut lost = 0;
    while engine.frame().as_u64() <= LAST_TICK {
        let tick = engine.frame().as_u64();
        if let Some(agent) = advance(&mut engine) {
            println!("t={tick} the crate {agent:?} holds is pushed");
        }
        let world = engine.world();
        for loss in world
            .resource::<CoverEvents>()
            .map_or(&[][..], CoverEvents::lost)
        {
            println!(
                "t={tick} {:?} lost its spot: {:?}",
                loss.entity, loss.reason
            );
            lost += 1;
        }
        let holders = holders(world);
        refused += holders
            .iter()
            .filter(|(_, h)| h.state == CoverHoldState::Refused)
            .count();
        if tick.is_multiple_of(60) {
            let held = holders
                .iter()
                .filter(|(_, h)| h.state == CoverHoldState::Held)
                .count();
            println!(
                "t={:>2}s held {held} of {}, refused {refused}, lost {lost}",
                tick / 60,
                holders.len()
            );
        }
    }
    ExitCode::SUCCESS
}
