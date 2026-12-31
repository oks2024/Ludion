//! What moved over the last tick, for [`PostProcess::motion_blur`].
//!
//! Render-only state that follows **ticks, never renders**: [`before_tick`] brings the kept poses
//! up to date, [`after_tick`] keeps the ones the tick changed, and every extract of that tick reads
//! the same pairs. Only what the write journal names is posed again ([`tracked`]). A new `World`
//! (load, switch, restore) drops it. A bare host loop that ticks a world it will extract ticks
//! through [`advance_sampled`](crate::emitter_history::advance_sampled).

mod tracked;

use std::any::TypeId;
use std::ops::Range;

use ludion_core::ids::EntityId;
use ludion_core::math::glam::{Mat4, Vec3};
use ludion_core::time::{GameClock, SimTime};
use ludion_ecs::World;
use ludion_renderer::{
    CameraMotion, MeshMotion, MotionData, ProjectileItem, RenderCamera, RenderScene,
};

use crate::components::{Camera, CameraOffset, MotionBlur, ParentJoint, PostProcess, Transform};
use crate::entity_list::EntityList;
use crate::extract::{RenderPose, main_post, render_pose_with, resolve_camera, single_camera};
use crate::hierarchy::WorldAffines;
use crate::projectiles::Projectiles;

pub(crate) use tracked::{MotionWatch, Tracked};

/// The camera as a tick sees it: its entity and its view around the table's origin. The aspect is
/// fixed at 1, which cancels out of a [`CameraMotion`].
pub(crate) type TickCamera = (Option<EntityId>, RenderCamera);

pub(crate) struct TickMotion {
    /// [`GameClock::held`] before the tick.
    held: u64,
    /// Its origin is the render origin, a function of the world alone.
    pub(crate) kept: Tracked,
    pub(crate) camera_before: Option<TickCamera>,
    /// Ascending by shot key.
    shots_before: Vec<(u64, Vec3)>,
    pub(crate) resolved: Option<Resolved>,
}

pub(crate) struct Resolved {
    /// The sim tick count this describes.
    pub(crate) tick: u64,
    /// `None` on a cut: nothing blurs.
    pub(crate) camera: Option<CameraMotion>,
    /// The camera after the tick, to detect a later edit.
    pub(crate) drawn: Option<TickCamera>,
    /// Ascending by id.
    pub(crate) moved: Vec<Moved>,
    /// Shot key and previous minus current position, ascending by key.
    shots: Vec<(u64, Vec3)>,
}

pub(crate) struct Moved {
    pub(crate) id: EntityId,
    pub(crate) key: EntityId,
    pub(crate) prev: RenderPose,
    pub(crate) now: RenderPose,
}

/// The blur the main frame authors, `None` when off.
fn authored(world: &World) -> Option<MotionBlur> {
    let (_, post) = main_post(world, &EntityList::carriers::<PostProcess>(world))?;
    let blur = post.motion_blur;
    (blur.shutter > 0.0 && blur.max_streak > 0.0).then_some(blur)
}

/// What [`single_camera`], [`resolve_camera`] and the camera offset read.
fn cameras(world: &World) -> EntityList {
    let types = [TypeId::of::<Camera>(), TypeId::of::<CameraOffset>()];
    EntityList::carriers_any(world, &types)
}

fn camera(world: &World, ids: &EntityList, origin: Vec3) -> Option<TickCamera> {
    let entity = single_camera(world, ids).ok()?;
    let camera = resolve_camera(world, ids, (1, 1), None, origin).ok()?;
    Some((entity, camera))
}

/// Whether a stored pose or camera may no longer be the world's.
fn edited(world: &World, kept: &Tracked) -> bool {
    world.has_written::<MotionWatch>()
        || world.component_count::<ParentJoint>() != 0
        || kept.awaits_parents()
}

fn shot_positions(world: &World, out: &mut Vec<(u64, Vec3)>) {
    out.clear();
    let Some(projectiles) = world.resource::<Projectiles>() else {
        return;
    };
    let pool = projectiles.pool();
    out.extend(pool.ids().filter_map(|id| {
        let key = (u64::from(id.index) << 32) | u64::from(id.generation);
        Some((key, Vec3::from(pool.position(id)?)))
    }));
    out.sort_unstable_by_key(|&(key, _)| key);
}

fn held(world: &World) -> u64 {
    world
        .resource::<GameClock>()
        .map_or(0, |clock| clock.held())
}

/// Stores the poses a tick is about to change. Call only when a tick will run.
pub(crate) fn before_tick(world: &mut World) {
    if authored(world).is_none() {
        let _ = world.remove_resource::<TickMotion>();
        if world.is_watched::<MotionWatch>() {
            world.unwatch::<MotionWatch>();
        }
        return;
    }
    let mut state = world.remove_resource::<TickMotion>().unwrap_or_else(|| {
        // Watching afresh seeds every carrier, so the first update builds the whole table.
        world.unwatch::<MotionWatch>();
        world.watch_any_of::<MotionWatch>(&tracked::watched());
        TickMotion {
            held: 0,
            kept: Tracked::new(),
            camera_before: None,
            shots_before: Vec::new(),
            resolved: None,
        }
    });
    state.held = held(world);
    // With nothing edited since the last tick resolved it, its camera is still the world's, and
    // resolving a parented one costs as much as its slot is high.
    let last = state.resolved.take().and_then(|resolved| resolved.drawn);
    let last = last.filter(|_| state.kept.origin() == Vec3::ZERO && !edited(world, &state.kept));
    let lists = cameras(world);
    let zero = last.or_else(|| camera(world, &lists, Vec3::ZERO));
    let origin = zero.as_ref().map_or(Vec3::ZERO, |(_, camera)| {
        crate::render_origin::next_origin(None, camera.position)
    });
    state.camera_before = if origin == Vec3::ZERO {
        zero
    } else {
        camera(world, &lists, origin)
    };
    state.kept.update(world, origin, |_| {});
    shot_positions(world, &mut state.shots_before);
    world.insert_resource(state);
}

/// Keeps what the tick moved. `tick` is the sim tick count after it.
pub(crate) fn after_tick(world: &mut World, tick: u64) {
    let Some(mut state) = world.remove_resource::<TickMotion>() else {
        return;
    };
    state.resolved = Some(if held(world) > state.held {
        // The tick's gameplay step was zero, whatever moved in real time.
        Resolved {
            tick,
            camera: None,
            drawn: None,
            moved: Vec::new(),
            shots: Vec::new(),
        }
    } else {
        resolve(world, &mut state, tick)
    });
    world.insert_resource(state);
}

fn resolve(world: &mut World, state: &mut TickMotion, tick: u64) -> Resolved {
    let origin = state.kept.origin();
    let mut moved = Vec::new();
    state.kept.update(world, origin, |m| moved.push(m));
    let snaps = crate::interpolation::snap_set(world, moved.iter().map(|m| m.id));
    moved.retain(|m| snaps.binary_search(&m.id).is_err());
    moved.sort_unstable_by_key(|m| m.id);

    let ids = cameras(world);
    let drawn = camera(world, &ids, origin);
    let step = match (&state.camera_before, &drawn) {
        (Some((was, prev)), Some((entity, now))) if was == entity => {
            let offset = entity.and_then(|_| crate::camera_offset::active_entity(world, &ids));
            let cut = entity.iter().copied().chain(offset.map(|(id, _)| id));
            if crate::interpolation::snap_set(world, cut).is_empty() {
                CameraMotion::between(prev, now)
            } else {
                None
            }
        }
        _ => None,
    };

    let mut after = Vec::new();
    shot_positions(world, &mut after);
    let shots = after
        .into_iter()
        .filter_map(|(key, now)| {
            let at = state
                .shots_before
                .binary_search_by_key(&key, |&(key, _)| key)
                .ok()?;
            let back = state.shots_before[at].1 - now;
            (back != Vec3::ZERO).then_some((key, back))
        })
        .collect();

    Resolved {
        tick,
        camera: step,
        drawn,
        moved,
        shots,
    }
}

/// The first position at or after `from` where `before` no longer holds, `before` holding on a
/// prefix of `owners`. Galloping: near answers are cheap, far ones cost their logarithm.
fn gallop(owners: &[EntityId], from: usize, before: impl Fn(EntityId) -> bool) -> usize {
    let (mut low, mut step) = (from, 1);
    while low + step <= owners.len() && before(owners[low + step - 1]) {
        low += step;
        step *= 2;
    }
    let high = owners.len().min(low + step);
    low + owners[low..high].partition_point(|&owner| before(owner))
}

/// The run of each of `moved` in `owners`, both ascending; an id that owns nothing gets an empty
/// one. Few movers cost the logarithm of the owners, many about one merge.
pub(crate) fn owner_runs<'a>(
    owners: &'a [EntityId],
    moved: impl Iterator<Item = EntityId> + 'a,
) -> impl Iterator<Item = Range<usize>> + 'a {
    let mut cursor = 0;
    moved.map(move |id| {
        let start = gallop(owners, cursor, |owner| owner < id);
        cursor = gallop(owners, start, |owner| owner <= id);
        start..cursor
    })
}

/// [`RenderScene::motion`] for an extract at `now`, `None` when the scene authors no blur.
///
/// `mesh_owners` parallels `scene.meshes` from `static_count` on; `shots` are the projectile
/// items appended after them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn motion(
    world: &World,
    scene: &RenderScene,
    mesh_owners: &[EntityId],
    static_count: usize,
    shots: &[(u64, ProjectileItem)],
    now: SimTime,
    view_override: bool,
    ids: &EntityList,
) -> Option<MotionData> {
    let blur = authored(world)?;
    let mut data = MotionData {
        // The authored share is of 1/60 s; the renderer's is of one tick.
        shutter: blur.shutter * now.rate().hz() as f32 / 60.0,
        max_streak: blur.max_streak,
        samples: blur.samples,
        camera: None,
        meshes: Vec::new(),
    };
    let Some(state) = world.resource::<TickMotion>() else {
        return Some(data);
    };
    let Some(resolved) = state.resolved.as_ref().filter(|r| r.tick == now.ticks()) else {
        return Some(data);
    };
    let origin = state.kept.origin();
    let edited = edited(world, &state.kept);
    data.camera = if view_override {
        // A free camera has no tick pose.
        CameraMotion::between(&scene.camera, &scene.camera)
    } else if !edited || camera(world, ids, origin) == resolved.drawn {
        resolved.camera
    } else {
        None
    };
    if data.camera.is_none() {
        return Some(data);
    }

    let into_scene = origin - scene.origin;
    let shifted = |mut pose: Mat4| {
        pose.w_axis += into_scene.extend(0.0);
        pose
    };
    let transforms = world.read_column::<Transform>();
    let mut poses = WorldAffines::at(origin);
    // A grid or an assembly is a run of meshes with one owner, and extract walks placements in
    // slot order, so runs ascend.
    debug_assert!(mesh_owners.is_sorted());
    let runs = owner_runs(mesh_owners, resolved.moved.iter().map(|m| m.id));
    for (m, run) in resolved.moved.iter().zip(runs) {
        if run.is_empty() {
            continue;
        }
        // An edit since the tick leaves no motion to draw.
        if edited && render_pose_with(&transforms, world, &mut poses, m.key) != m.now {
            continue;
        }
        let (prev, now) = (shifted(m.prev.model()), shifted(m.now.model()));
        for offset in run {
            let index = static_count + offset;
            let Some(mesh) = scene.meshes.get(index).filter(|mesh| !mesh.viewmodel) else {
                continue;
            };
            data.meshes
                .extend(MeshMotion::between(index as u32, mesh.model, prev, now));
        }
    }
    for &(key, item) in shots {
        let (ProjectileItem::Mesh(index) | ProjectileItem::Posed(index)) = item else {
            continue;
        };
        let Ok(at) = resolved.shots.binary_search_by_key(&key, |&(key, _)| key) else {
            continue;
        };
        let Some(mesh) = scene.meshes.get(index as usize) else {
            continue;
        };
        let here = mesh.model.w_axis.truncate();
        data.meshes.extend(MeshMotion::between(
            index,
            mesh.model,
            Mat4::from_translation(here + resolved.shots[at].1),
            Mat4::from_translation(here),
        ));
    }
    data.meshes.sort_unstable_by_key(|m| m.mesh);
    Some(data)
}

#[cfg(test)]
mod tests {
    use ludion_core::time::{SimTime, TickRate};
    use ludion_testkit::ScratchDir;

    use super::{TickMotion, motion};
    use crate::Engine;
    use crate::entity_list::EntityList;

    const SCENE: &str = "format: 1
seed: 3
entities:
  - name: box
    components:
      Transform: {}
      Mesh:
        shape: cube
  - name: look
    components:
      PostProcess:
        motion_blur:
          shutter: 0.5
";

    fn after_a_tick(scene: &str) -> Engine {
        let mut engine = Engine::builder().build().expect("the game builds");
        engine.load_inline_scene(scene).expect("the scene loads");
        engine.advance_live();
        engine
    }

    #[test]
    fn a_scene_without_blur_keeps_no_state() {
        let on = after_a_tick(SCENE);
        assert!(on.world().resource::<TickMotion>().is_some());
        let off = after_a_tick(&SCENE.replace("shutter: 0.5", "shutter: 0.0"));
        assert!(off.world().resource::<TickMotion>().is_none());
    }

    #[test]
    fn a_shutter_is_a_share_of_a_sixtieth_of_a_second() {
        let engine = after_a_tick(SCENE);
        let world = engine.world();
        let at = SimTime::from_ticks(1, TickRate::hz_of(120));
        let scene = ludion_renderer::RenderScene::empty((1, 1));
        let ids = EntityList::of(world);
        let data = motion(world, &scene, &[], 0, &[], at, false, &ids).expect("authored");
        assert_eq!(data.shutter, 1.0);
    }

    /// The bare hosts' own tick loop tracks motion too.
    #[test]
    fn a_bare_host_has_motion_after_a_tick_and_none_at_tick_zero() {
        const PATH: &str = "format: 1
kind: path
name: lift
interpolation: linear
closed: false
points:
  - - 0.0
    - 0.0
    - 0.0
  - - 10.0
    - 0.0
    - 0.0
";
        let dir = ScratchDir::new("tick-motion-bare");
        std::fs::write(dir.join("lift.path.yaml"), PATH).unwrap();
        let scene = SCENE.replace(
            "Transform: {}\n",
            "Transform: {}\n      PathFollower:\n        path: lift.path.yaml\n        speed: 6.0\n",
        );
        let file = dir.join("bare.yaml");
        std::fs::write(&file, scene).unwrap();
        let extract = |frames| {
            let (scene, _, _) = crate::render::extract_scene_file(
                &crate::builtin_registry(),
                &file,
                ludion_renderer::FrameSize::native(64, 64),
                &[],
                frames,
                &crate::QualityParams::FULL,
                &crate::DebugCategories::None,
                None,
            )
            .expect("extracts");
            scene.motion.expect("authored")
        };
        let moved = extract(3);
        assert!(moved.camera.is_some());
        assert_eq!(moved.meshes.len(), 1);
        let still = extract(0);
        assert!(still.camera.is_none() && still.meshes.is_empty());
    }
}
