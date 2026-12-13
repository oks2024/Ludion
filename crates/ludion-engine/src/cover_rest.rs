//! When a body that can move counts for cover: the rest rule ([`step`]) and `cover_update`'s pass
//! over the movers, which writes their [`CoverRest`].

use ludion_components::CoverRest;
use ludion_core::ids::EntityId;
use ludion_core::math::sqrt;
use ludion_ecs::{Parent, SystemCtx, World, is_presentation};
use ludion_physics::{CharacterMotor, LayerSet, PhysicsWorld, QueryFilter, Solid, ThrustMotor};

use crate::cover_source::CoverConfig;
use crate::hierarchy::MAX_HIERARCHY_DEPTH;

/// How far a settled body may drift and keep its places. Under the default `join_offset`, which
/// pays for it.
const DRIFT: f32 = 0.02;
/// The units of [`CoverRest::rest`] in one tick.
const PER_TICK: u32 = 1 << 16;

/// A translation and a unit quaternion `[x, y, z, w]`.
pub(crate) type Pose = ([f32; 3], [f32; 4]);

/// What one tick reads of a mover.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Seen {
    pub pose: Pose,
    /// The distance from the body's translation to the farthest corner of its box.
    pub reach: f32,
    /// The time the last physics step and this gameplay tick both let pass.
    pub dt: f32,
    pub tick_dt: f32,
    pub asleep: bool,
}

/// How far any point of a body of this `reach` went from `p` to `q`, in metres, sliding and turning
/// alike.
fn moved(p: Pose, q: Pose, reach: f32) -> f32 {
    let length = |d: &[f32]| sqrt(d.iter().map(|v| v * v).sum());
    let slid: [f32; 3] = std::array::from_fn(|i| p.0[i] - q.0[i]);
    // `q` and `-q` are one rotation: take the sign that is the shorter way.
    let dot: f32 = (0..4).map(|i| p.1[i] * q.1[i]).sum();
    let sign = if dot < 0.0 { -1.0 } else { 1.0 };
    let turned: [f32; 4] = std::array::from_fn(|i| p.1[i] - sign * q.1[i]);
    length(&slid) + 2.0 * length(&turned) * reach
}

/// The rest of a mover after one more tick.
///
/// The two limits are a hysteresis: a body that rocks inside [`DRIFT`] keeps its places, one that
/// rocks wider, or around `rest_speed`, never finishes its count.
pub(crate) fn step(rest: Option<CoverRest>, seen: Seen, config: &CoverConfig) -> CoverRest {
    let pose = seen.pose;
    let start = |settled: bool, rest: u32| CoverRest {
        translation: pose.0,
        rotation: pose.1,
        last_translation: pose.0,
        last_rotation: pose.1,
        rest,
        settled,
    };
    let Some(rest) = rest else {
        return start(false, 0);
    };
    let from_start = moved((rest.translation, rest.rotation), pose, seen.reach);
    if rest.settled {
        // Written so that a NaN starts again.
        return if from_start <= DRIFT {
            rest
        } else {
            start(false, 0)
        };
    }
    // One rounding step of the largest coordinate is not motion: far out it would read as a speed.
    let slack = f32::EPSILON * pose.0.iter().fold(0.0f32, |most, v| most.max(v.abs()));
    let last = (rest.last_translation, rest.last_rotation);
    if moved(last, pose, seen.reach) > config.rest_speed * seen.dt + slack
        || from_start > DRIFT / 2.0
    {
        return start(false, 0);
    }
    let passed = (seen.dt / seen.tick_dt * PER_TICK as f32).round() as u32;
    let counted = rest.rest.saturating_add(passed);
    let needed = config.rest_ticks.saturating_mul(PER_TICK);
    if counted >= needed || seen.asleep {
        return start(true, counted);
    }
    CoverRest {
        last_translation: pose.0,
        last_rotation: pose.1,
        rest: counted,
        ..rest
    }
}

/// The movers of one tick.
#[derive(Default)]
pub(crate) struct Movers {
    /// Every mover, ascending.
    pub all: Vec<EntityId>,
    /// Those that rest, ascending, each at its settled pose.
    pub settled: Vec<(EntityId, Pose)>,
}

/// Whether `entity` or a live ancestor of it has an engine motor: a part of a character or a
/// vehicle.
fn of_a_motor(world: &World, entity: EntityId) -> bool {
    let mut at = entity;
    for _ in 0..=MAX_HIERARCHY_DEPTH {
        if world.has::<CharacterMotor>(at) || world.has::<ThrustMotor>(at) {
            return true;
        }
        match world.get_unrecorded::<Parent>(at).ok().flatten() {
            // A presentation id is rejected before any lookup on it: the sim queues `L0028`.
            Some(parent) if !is_presentation(parent.0) && world.is_alive(parent.0) => at = parent.0,
            _ => break,
        }
    }
    false
}

/// The bodies that are not static, not sensors, on a configured layer the scene declares and on a
/// live entity that neither has nor hangs below an engine motor, ascending.
fn movers(world: &World, physics: &PhysicsWorld, layers: &LayerSet) -> Vec<Solid> {
    let known: Vec<&str> = layers
        .iter()
        .filter(|name| {
            physics
                .sweep_filter(&QueryFilter::new().include_layer(*name))
                .is_ok()
        })
        .collect();
    // A filter that includes no layer keeps everything.
    if known.is_empty() {
        return Vec::new();
    }
    let filter = known
        .into_iter()
        .fold(QueryFilter::new(), QueryFilter::include_layer);
    let filter = physics
        .sweep_filter(&filter)
        .expect("layers the scene declares");
    let mut solids = physics.solids(&filter);
    // Physics keeps the body of a despawned entity until its next write.
    solids.retain(|solid| {
        !solid.fixed && world.is_alive(solid.entity) && !of_a_motor(world, solid.entity)
    });
    solids
}

/// Brings every [`CoverRest`] up to this tick: written where it changed, removed from an entity that
/// is no longer a mover.
pub(crate) fn update(world: &mut World, ctx: &SystemCtx, config: &CoverConfig) -> Movers {
    let mut found = Movers::default();
    let mut writes = Vec::new();
    {
        let Some(physics) = world.resource::<PhysicsWorld>() else {
            return found;
        };
        let dt = physics.last_step_dt().min(ctx.game_dt);
        for solid in movers(world, physics, &config.layers) {
            let entity = solid.entity;
            let Some(pose) = physics.solid_pose(entity) else {
                continue;
            };
            let farthest: [f32; 3] = std::array::from_fn(|i| {
                (solid.min[i] - pose.0[i])
                    .abs()
                    .max((solid.max[i] - pose.0[i]).abs())
            });
            let seen = Seen {
                pose,
                reach: sqrt(farthest.iter().map(|v| v * v).sum()),
                dt,
                tick_dt: ctx.dt,
                asleep: physics.is_sleeping(entity) == Some(true),
            };
            let old = world.get::<CoverRest>(entity).ok().flatten().copied();
            let new = step(old, seen, config);
            if old != Some(new) {
                writes.push((entity, new));
            }
            found.all.push(entity);
            if new.settled {
                found
                    .settled
                    .push((entity, (new.translation, new.rotation)));
            }
        }
    }
    let gone: Vec<EntityId> = world
        .query_ids::<(&CoverRest,)>()
        .map(|(entity, _)| entity)
        .filter(|entity| found.all.binary_search(entity).is_err())
        .collect();
    for entity in gone {
        world
            .remove::<CoverRest>(entity)
            .expect("an entity the query just yielded");
    }
    for (entity, rest) in writes {
        world
            .insert(entity, rest)
            .expect("a live entity with a solid body");
    }
    found
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ludion_core::rng::DeterministicRng;
    use ludion_core::time::{FrameIndex, TickRate};
    use ludion_cover::Place;
    use ludion_spatial::{Body, Collider, RigidBody, Shape};

    use super::*;
    use crate::cover::{Cover, cover_update};
    use crate::cover_source::CoverSolids;
    use crate::{Engine, Name, Transform};

    const DT: f32 = 1.0 / 60.0;
    const AT: Pose = ([3.0, 1.0, -2.0], [0.0, 0.0, 0.0, 1.0]);
    const REACH: f32 = 2.0;

    fn seen(pose: Pose) -> Seen {
        Seen {
            pose,
            reach: REACH,
            dt: DT,
            tick_dt: DT,
            asleep: false,
        }
    }

    fn slid(by: f32) -> Pose {
        ([AT.0[0] + by, AT.0[1], AT.0[2]], AT.1)
    }

    /// The rest after the body was first seen at `AT` and then read at `pose(tick)` for each of
    /// `ticks`.
    fn after(ticks: u32, config: &CoverConfig, pose: impl Fn(u32) -> Pose) -> CoverRest {
        let mut rest = step(None, seen(AT), config);
        for tick in 1..=ticks {
            rest = step(Some(rest), seen(pose(tick)), config);
        }
        rest
    }

    /// Whether the body is settled after any of 300 ticks.
    fn ever_settles(config: &CoverConfig, pose: impl Fn(u32) -> Pose) -> bool {
        (1..=300).any(|ticks| after(ticks, config, &pose).settled)
    }

    #[test]
    fn a_still_body_settles_after_rest_ticks() {
        let config = CoverConfig::default();
        let first = step(None, seen(AT), &config);
        assert_eq!((first.rest, first.settled), (0, false));
        assert!(!after(14, &config, |_| AT).settled);
        let settled = after(15, &config, |_| AT);
        assert!(settled.settled);
        assert_eq!((settled.translation, settled.rest), (AT.0, 15 * PER_TICK));
    }

    #[test]
    fn the_speed_limit_holds_a_rocking_body_back() {
        let config = CoverConfig::default();
        let limit = config.rest_speed * DT;
        let rock = |by: f32| move |tick: u32| slid(by * (tick % 2) as f32);
        assert!(ever_settles(&config, rock(0.9 * limit)));
        assert!(!ever_settles(&config, rock(1.1 * limit)));
        // A creep that stays inside half the drift limit over the whole count.
        assert!(ever_settles(&config, |t| slid(0.5 * limit * t as f32)));
        assert!(!ever_settles(&config, |t| slid(1.1 * limit * t as f32)));
    }

    #[test]
    fn a_turn_without_a_slide_is_motion() {
        let config = CoverConfig::default();
        // A body of this reach turned by `angle` about y moves its farthest point `angle * REACH`.
        let turned = |angle: f32| {
            let (s, c) = ludion_core::math::sin_cos(angle / 2.0);
            (AT.0, [0.0, s, 0.0, c])
        };
        let limit = config.rest_speed * DT / REACH;
        let rock = |by: f32| move |tick: u32| turned(by * (tick % 2) as f32);
        assert!(ever_settles(&config, rock(0.9 * limit)));
        assert!(!ever_settles(&config, rock(1.1 * limit)));
        // `q` and `-q` are one pose.
        assert_eq!(moved(AT, (AT.0, AT.1.map(|v| -v)), REACH), 0.0);
    }

    #[test]
    fn the_drift_limit_bounds_a_count_and_a_settled_body() {
        // No speed counts, so only the drift does.
        let config = CoverConfig {
            rest_speed: 100.0,
            ..CoverConfig::default()
        };
        let rock = |by: f32| move |tick: u32| slid(by * (tick % 2) as f32);
        assert!(ever_settles(&config, rock(0.9 * DRIFT / 2.0)));
        assert!(!ever_settles(&config, rock(1.1 * DRIFT / 2.0)));

        let settled = after(15, &config, |_| AT);
        let held = step(Some(settled), seen(slid(0.9 * DRIFT)), &config);
        assert_eq!(held, settled, "not written");
        let left = step(Some(settled), seen(slid(1.1 * DRIFT)), &config);
        assert_eq!((left.settled, left.rest), (false, 0));
        assert_eq!(left.translation, slid(1.1 * DRIFT).0);
    }

    #[test]
    fn no_time_counts_no_rest_and_still_sees_motion() {
        let config = CoverConfig::default();
        let counting = after(5, &config, |_| AT);
        let held = |pose| Seen {
            dt: 0.0,
            ..seen(pose)
        };
        let still = step(Some(counting), held(AT), &config);
        assert_eq!(still.rest, counting.rest);
        let pushed = step(Some(counting), held(slid(0.001)), &config);
        assert_eq!((pushed.rest, pushed.translation), (0, slid(0.001).0));
    }

    #[test]
    fn a_slowed_clock_takes_as_much_gameplay_time() {
        let config = CoverConfig::default();
        let mut rest = step(None, seen(AT), &config);
        let half = Seen {
            dt: DT / 2.0,
            ..seen(AT)
        };
        for _ in 0..29 {
            rest = step(Some(rest), half, &config);
        }
        assert!(!rest.settled);
        assert!(step(Some(rest), half, &config).settled);
    }

    #[test]
    fn a_sleeping_body_settles_at_once() {
        let config = CoverConfig::default();
        let first = step(None, seen(AT), &config);
        let asleep = |pose| Seen {
            asleep: true,
            ..seen(pose)
        };
        assert!(step(Some(first), asleep(AT), &config).settled);
        assert!(!step(Some(first), asleep(slid(0.5)), &config).settled);
    }

    #[test]
    fn rounding_far_from_the_origin_is_not_motion() {
        let config = CoverConfig::default();
        let far = 50_000.0f32;
        let next = f32::from_bits(far.to_bits() + 1);
        assert!(next - far > config.rest_speed * DT);
        let mut rest = None;
        for tick in 0..=15 {
            let x = if tick % 2 == 0 { far } else { next };
            rest = Some(step(rest, seen(([x, 1.0, far], AT.1)), &config));
        }
        assert!(rest.unwrap().settled);
    }

    // --- M12: the local rebuild against a full one, with movers ----------------------------------

    const SCENE: &str =
        "format: 1\nseed: 1\nphysics:\n  space: free\n  layers:\n    - name: other\nentities: []\n";

    fn spawn(engine: &mut Engine, at: [f32; 3], half: [f32; 3], body: Body) -> EntityId {
        let world = engine.world_mut();
        let id = world.spawn();
        world.insert(id, Name(format!("{id:?}"))).unwrap();
        let transform = Transform {
            translation: at,
            ..Transform::default()
        };
        world.insert(id, transform).unwrap();
        let collider = Collider {
            shape: Shape::Box { half_extents: half },
            body,
            layer: None,
            sensor: false,
        };
        world.insert(id, collider).unwrap();
        id
    }

    fn below(rng: &mut DeterministicRng, count: usize) -> usize {
        (rng.next_f32() * count as f32) as usize % count
    }

    fn spawn_mover(engine: &mut Engine, rng: &mut DeterministicRng) -> EntityId {
        let at = [
            rng.next_f32() * 20.0 - 10.0,
            0.76,
            rng.next_f32() * 20.0 - 10.0,
        ];
        let body = if rng.next_f32() < 0.5 {
            Body::new_kinematic()
        } else {
            Body::Rigid(RigidBody::default())
        };
        spawn(engine, at, [0.8, 0.75, 0.3], body)
    }

    /// Every place of the statics and the settled movers, from nothing.
    fn full(world: &World) -> Vec<Place> {
        let physics = world.resource::<PhysicsWorld>().unwrap();
        let config = world.resource::<Cover>().unwrap().config();
        let list = |filter: QueryFilter| physics.solids(&physics.sweep_filter(&filter).unwrap());
        let settled: BTreeMap<EntityId, Pose> = world
            .entities()
            .filter_map(|e| {
                let rest = world.get::<CoverRest>(e).unwrap()?;
                rest.settled
                    .then_some((e, (rest.translation, rest.rotation)))
            })
            .collect();
        let settled: Vec<(EntityId, Pose)> = settled.into_iter().collect();
        let mut solids = list(QueryFilter::new().only_fixed());
        solids.extend(settled.iter().map(|&(entity, pose)| {
            let pose = Some(pose);
            physics
                .solid_at(ludion_physics::SolidPick { entity, pose })
                .unwrap()
        }));
        solids.sort_by_key(|s| s.entity);
        let on: Vec<EntityId> = list(QueryFilter::new().include_layer("default"))
            .iter()
            .map(|s| s.entity)
            .collect();
        for &(entity, _) in &settled {
            assert!(on.binary_search(&entity).is_ok(), "a rest off the layer");
        }
        let source = CoverSolids::new(physics, &solids, &settled, |s| {
            on.binary_search(&s.entity).is_ok()
        });
        ludion_cover::places(&source, &config.rules())
    }

    #[test]
    fn cover_with_movers_equals_a_full_rebuild() {
        let config = CoverConfig {
            rest_ticks: 5,
            ..CoverConfig::default()
        };
        let mut engine = Engine::builder().cover(config).build().unwrap();
        engine.load_inline_scene(SCENE).unwrap();
        spawn(
            &mut engine,
            [0.0, -0.5, 0.0],
            [20.0, 0.5, 20.0],
            Body::new_static(),
        );
        spawn(
            &mut engine,
            [0.0, 0.75, 0.0],
            [3.0, 0.75, 0.25],
            Body::new_static(),
        );
        let mut rng = DeterministicRng::new(11);
        let mut movers: Vec<EntityId> = (0..10)
            .map(|_| spawn_mover(&mut engine, &mut rng))
            .collect();
        // Removed and re-layered, each while settled and while counting.
        let (mut removed, mut relayered) = ([0u32; 2], [0u32; 2]);
        let (mut settled_places, mut moved_ticks) = (0, 0);
        // Physics has its bodies, so an impulse can be queued from the first turn on.
        engine.advance_live();
        for tick in 0..200u64 {
            if tick % 3 == 0 {
                let at = below(&mut rng, movers.len());
                let id = movers[at];
                let state = engine
                    .world()
                    .get::<CoverRest>(id)
                    .unwrap()
                    .map(|rest| usize::from(rest.settled));
                match below(&mut rng, 5) {
                    0 => {
                        let world = engine.world_mut();
                        let t = world.get_mut::<Transform>(id).unwrap().unwrap();
                        t.translation[0] += 0.3;
                        moved_ticks += 1;
                    }
                    1 => {
                        let physics = engine.world_mut().resource_mut::<PhysicsWorld>().unwrap();
                        physics.apply_impulse(id, [0.5, 1.0, 0.5]).unwrap();
                    }
                    2 => movers.push(spawn_mover(&mut engine, &mut rng)),
                    3 if movers.len() > 5 => {
                        engine.world_mut().despawn(id).unwrap();
                        movers.remove(at);
                        if let Some(settled) = state {
                            removed[settled] += 1;
                        }
                    }
                    _ => {
                        let world = engine.world_mut();
                        let collider = world.get_mut::<Collider>(id).unwrap().unwrap();
                        let off = collider.layer.is_none();
                        collider.layer = off.then(|| "other".to_owned());
                        if let Some(settled) = state.filter(|_| off) {
                            relayered[settled] += 1;
                        }
                    }
                }
            }
            engine.advance_live();
            let ctx = SystemCtx::new(FrameIndex::new(tick), TickRate::DEFAULT);
            cover_update(engine.world_mut(), &ctx);
            let cover = engine.world().resource::<Cover>().unwrap();
            assert_eq!(cover.places(), full(engine.world()), "tick {tick}");
            settled_places += usize::from(
                cover
                    .places()
                    .iter()
                    .any(|p| p.sources.iter().any(|s| movers.contains(s))),
            );
        }
        assert!(removed.iter().all(|&n| n >= 3), "removed {removed:?}");
        assert!(
            relayered.iter().all(|&n| n >= 3),
            "re-layered {relayered:?}"
        );
        assert!(settled_places > 100, "{settled_places}");
        assert!(moved_ticks > 5, "{moved_ticks}");
    }
}
