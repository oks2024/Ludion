//! The thrust motor on the engine's [`Transform`]: `ludion_physics::move_thrust` bound to the pose
//! component, which is what a game calls, and its `thrust` debug-draw category.

use std::any::TypeId;

use ludion_core::ids::EntityId;
use ludion_core::math::quat_rotate;
use ludion_ecs::World;
use ludion_physics::{
    PhysicsPose, PhysicsWorld, ThrustError, ThrustIntent, ThrustMotor, ThrustPlane, ThrustReport,
};
use ludion_renderer::DebugSegment;

use crate::components::Transform;
use crate::debug_draw::{DebugPen, pen_lines};

/// The collider of a body that met nothing this tick (linear RGBA).
pub const THRUST_FREE: [f32; 4] = [0.15, 0.85, 0.25, 1.0];
/// The collider of a body that met an obstacle this tick.
pub const THRUST_CONTACT: [f32; 4] = [1.0, 0.55, 0.1, 1.0];
/// The collider of a `stuck` body; wins over contact.
pub const THRUST_STUCK: [f32; 4] = [1.0, 0.1, 0.1, 1.0];
/// The velocity, a quarter second of travel long.
pub const THRUST_VELOCITY: [f32; 4] = [0.2, 0.45, 1.0, 1.0];
/// The heading: the body's local `-Z`.
pub const THRUST_FORWARD: [f32; 4] = [0.95, 0.95, 0.95, 1.0];
/// Each contact's point and surface normal.
pub const THRUST_NORMAL: [f32; 4] = [0.9, 0.2, 0.9, 1.0];
/// The plane at `at`, and the body's offset from it.
pub const THRUST_PLANE: [f32; 4] = [0.1, 0.85, 0.9, 1.0];
/// The two planes a spring holds the body between.
pub const THRUST_LIMIT: [f32; 4] = [1.0, 0.9, 0.15, 1.0];

/// Seconds of travel the velocity ray shows.
const VELOCITY_SECONDS: f32 = 0.25;
/// The heading ray's length, in multiples of the collider's farthest reach from the body.
const FORWARD_REACH: f32 = 1.25;
const CONTACT_CROSS: f32 = 0.05;
const NORMAL_LENGTH: f32 = 0.25;

/// The motors with a report from the last completed tick, ascending by id.
fn reported(world: &World) -> Vec<(EntityId, &ThrustReport)> {
    let Some(physics) = world.resource::<PhysicsWorld>() else {
        return Vec::new();
    };
    let mut reported: Vec<(EntityId, &ThrustReport)> = world
        .entity_indices_with(TypeId::of::<ThrustMotor>())
        .filter_map(|index| world.live_id_at(index))
        .filter_map(|entity| Some((entity, physics.thrust_report(entity)?)))
        .collect();
    reported.sort_unstable_by_key(|(entity, _)| *entity);
    reported
}

/// Whether the `thrust` category has anything to draw.
pub(crate) fn debug_present(world: &World) -> bool {
    !reported(world).is_empty()
}

/// The `thrust` category: each motor the last tick moved, from its report and its live pose.
pub(crate) fn debug_lines(world: &World) -> Vec<DebugSegment> {
    let mut lines = Vec::new();
    let Some(physics) = world.resource::<PhysicsWorld>() else {
        return lines;
    };
    for (entity, report) in reported(world) {
        let Some(pose) = world.get::<Transform>(entity).ok().flatten() else {
            continue;
        };
        let position = pose.translation;
        let colour = if report.stuck {
            THRUST_STUCK
        } else if report.contacts.is_empty() {
            THRUST_FREE
        } else {
            THRUST_CONTACT
        };
        let mut reach = 0.0_f32;
        physics.body_wireframe(entity, &mut |a, b| {
            for end in [a, b] {
                reach = reach.max(length(sub(end, position)));
            }
            lines.push(DebugSegment {
                a,
                b,
                color: colour,
            });
        });
        let heading = quat_rotate(pose.rotation_quat(), [0.0, 0.0, -1.0]);
        let plane = world
            .get::<ThrustMotor>(entity)
            .ok()
            .flatten()
            .and_then(|motor| motor.plane);
        lines.extend(pen_lines(crate::debug_draw::THRUST, |pen| {
            let velocity = scale(report.velocity, VELOCITY_SECONDS);
            if length(velocity) > 0.0 {
                pen.ray(position, velocity, THRUST_VELOCITY);
            }
            pen.ray(
                position,
                scale(heading, FORWARD_REACH * reach),
                THRUST_FORWARD,
            );
            for contact in &report.contacts {
                pen.cross(contact.point, CONTACT_CROSS, THRUST_NORMAL).ray(
                    contact.point,
                    scale(contact.normal, NORMAL_LENGTH),
                    THRUST_NORMAL,
                );
            }
            if let Some(plane) = plane {
                draw_plane(pen, plane, position, reach);
            }
        }));
    }
    lines
}

/// The plane under the body, the body's offset from it and a spring's two limits.
fn draw_plane(pen: &mut DebugPen<'_>, plane: ThrustPlane, position: [f32; 3], radius: f32) {
    let normal = plane.axes.normal();
    let offset = plane_offset(plane, position);
    let centre = sub(position, scale(normal, offset));
    pen.circle(centre, normal, radius, THRUST_PLANE);
    if offset != 0.0 {
        pen.line(position, centre, THRUST_PLANE);
    }
    if let Some(spring) = plane.spring {
        for side in [spring.max_offset, -spring.max_offset] {
            let limit = [0, 1, 2].map(|i| centre[i] + normal[i] * side);
            pen.circle(limit, normal, radius, THRUST_LIMIT);
        }
    }
}

/// How far `position` is from the plane's `at`, along its normal.
pub(crate) fn plane_offset(plane: ThrustPlane, position: [f32; 3]) -> f32 {
    let normal = plane.axes.normal();
    position[0] * normal[0] + position[1] * normal[1] + position[2] * normal[2] - plane.at
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: [f32; 3], by: f32) -> [f32; 3] {
    a.map(|c| c * by)
}

fn length(a: [f32; 3]) -> f32 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

/// Moves `entity`'s thrust motor one tick under `intent`; see [`ludion_physics::move_thrust`] for
/// the integration, the axes, the check order and the call-ordering rule (call it once per tick from
/// a system registered before the physics systems).
///
/// The `thrust` debug-draw category shows the last tick's call: the collider (coloured by contact),
/// the velocity, the heading, each contact and the plane. The host draws it from the stored
/// report, and it is never hashed.
///
/// ```no_run
/// # use ludion_core::ids::EntityId;
/// # use ludion_engine::move_thrust;
/// # use ludion_physics::{ThrustIntent, ThrustLinear};
/// # use ludion_ecs::{SystemCtx, World};
/// fn cruise(world: &mut World, _ctx: &SystemCtx, body: EntityId) {
///     let intent = ThrustIntent {
///         linear: ThrustLinear::Axes { forward: 1.0, right: 0.0, up: 0.0 },
///         ..ThrustIntent::default()
///     };
///     let _ = move_thrust(world, body, intent);
/// }
/// ```
pub fn move_thrust(
    world: &mut World,
    entity: EntityId,
    intent: ThrustIntent,
) -> Result<ThrustReport, ThrustError> {
    ludion_physics::move_thrust::<Transform>(world, entity, intent)
}

#[cfg(test)]
mod tests {
    use ludion_ecs::SystemCtx;
    use ludion_physics::ThrustLinear;
    use ludion_spatial::Velocity;

    use super::*;
    use crate::Engine;
    use crate::debug_draw::{DebugCategories, DebugDraw, THRUST, segments};

    /// The motor box of the exact tests, as half extents.
    const HALF: [f32; 3] = [0.5, 0.25, 1.0];

    fn block(v: [f32; 3], indent: usize) -> String {
        let pad = " ".repeat(indent);
        v.iter().map(|c| format!("\n{pad}- {c:?}")).collect()
    }

    fn solid(name: &str, at: [f32; 3], half: [f32; 3], body: &str) -> String {
        format!(
            "  - name: {name}
    components:
      Transform:
        translation:{}
      Collider:
        shape:
          box:
            half_extents:{}
        body: {body}
",
            block(at, 10),
            block(half, 14)
        )
    }

    /// A kinematic box with a motor of `motor` fields, coasting at `velocity`.
    fn motor_box(name: &str, at: [f32; 3], motor: &str, velocity: [f32; 3]) -> String {
        format!(
            "{}      ThrustMotor:
        drag: 0.5
        grip: 0.0
{motor}      Velocity:
        linear:{}
",
            solid(name, at, HALF, "kinematic"),
            block(velocity, 10)
        )
    }

    fn scene(entities: &str) -> String {
        format!("format: 1\nseed: 5\nphysics:\n  space: free\nentities:\n{entities}")
    }

    fn motors(world: &mut World) -> Vec<EntityId> {
        world
            .query_ids::<(&ThrustMotor,)>()
            .map(|(id, _)| id)
            .collect()
    }

    fn drive_all(world: &mut World, intent: ThrustIntent) {
        for id in motors(world) {
            let _ = move_thrust(world, id, intent);
        }
    }

    fn forward(amount: f32) -> ThrustIntent {
        ThrustIntent {
            linear: ThrustLinear::Axes {
                forward: amount,
                right: 0.0,
                up: 0.0,
            },
            ..ThrustIntent::default()
        }
    }

    fn coast(world: &mut World, _ctx: &SystemCtx) {
        drive_all(world, ThrustIntent::default());
    }

    fn push_on(world: &mut World, _ctx: &SystemCtx) {
        drive_all(world, forward(1.0));
    }

    fn coast_then_stop(world: &mut World, ctx: &SystemCtx) {
        if ctx.frame.as_u64() < 3 {
            coast(world, ctx);
        }
    }

    fn coast_then_fail(world: &mut World, ctx: &SystemCtx) {
        let amount = if ctx.frame.as_u64() < 3 {
            0.0
        } else {
            f32::NAN
        };
        drive_all(world, forward(amount));
    }

    fn booted(
        test: &str,
        scene: &str,
        system: fn(&mut World, &SystemCtx),
        categories: DebugCategories,
    ) -> Engine {
        let dir =
            std::env::temp_dir().join(format!("ludion-thrust-draw-{}-{test}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut engine = Engine::builder()
            .project_root(&dir)
            .system("drive", system)
            .build()
            .expect("boots");
        engine.set_debug_draw(categories);
        engine.load_inline_scene(scene).unwrap();
        engine
    }

    fn after(test: &str, scene: &str, system: fn(&mut World, &SystemCtx), ticks: usize) -> Engine {
        let mut engine = booted(test, scene, system, DebugCategories::None);
        for _ in 0..ticks {
            engine.advance_live();
        }
        engine
    }

    fn drawn(engine: &Engine) -> Vec<DebugSegment> {
        segments(
            engine.world(),
            &DebugCategories::parse("thrust"),
            ludion_core::math::glam::Vec3::ZERO,
        )
    }

    fn of(drawn: &[DebugSegment], colour: [f32; 4]) -> Vec<DebugSegment> {
        drawn
            .iter()
            .filter(|s| s.color == colour)
            .cloned()
            .collect()
    }

    fn position(engine: &Engine, id: EntityId) -> [f32; 3] {
        engine
            .world()
            .get::<Transform>(id)
            .unwrap()
            .unwrap()
            .translation
    }

    fn segment(a: [f32; 3], b: [f32; 3], color: [f32; 4]) -> DebugSegment {
        DebugSegment { a, b, color }
    }

    fn assert_same(got: &[DebugSegment], want: &[DebugSegment]) {
        assert_eq!(got.len(), want.len(), "segments: {got:?}");
        for (i, (got, want)) in got.iter().zip(want).enumerate() {
            let near =
                |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
            assert!(
                got.color == want.color && near(got.a, want.a) && near(got.b, want.b),
                "segment {i}: {got:?}, expected {want:?}"
            );
        }
    }

    fn circle(centre: [f32; 3], colour: [f32; 4]) -> Vec<DebugSegment> {
        let radius = length(HALF);
        pen_lines(THRUST, |pen| {
            pen.circle(centre, [0.0, 1.0, 0.0], radius, colour);
        })
    }

    #[test]
    fn a_coasting_thrust_body_draws_its_box_velocity_and_heading() {
        let scene = scene(&motor_box("body", [1.0, 2.0, 3.0], "", [0.0, 0.0, -4.0]));
        let mut engine = after("exact", &scene, coast, 3);
        let body = motors(engine.world_mut())[0];
        let at = position(&engine, body);
        let velocity = engine
            .world()
            .get::<Velocity>(body)
            .unwrap()
            .unwrap()
            .linear;
        assert!(at[2] < 3.0 && velocity[2] > -4.0 && velocity[2] < -3.0);
        let corner = |x: f32, y: f32, z: f32| {
            [
                at[0] + x * HALF[0],
                at[1] + y * HALF[1],
                at[2] + z * HALF[2],
            ]
        };
        let corners = [
            corner(-1.0, -1.0, -1.0),
            corner(1.0, -1.0, -1.0),
            corner(1.0, 1.0, -1.0),
            corner(-1.0, 1.0, -1.0),
            corner(-1.0, -1.0, 1.0),
            corner(1.0, -1.0, 1.0),
            corner(1.0, 1.0, 1.0),
            corner(-1.0, 1.0, 1.0),
        ];
        let edges = [
            (0, 1),
            (1, 2),
            (2, 3),
            (3, 0),
            (4, 5),
            (5, 6),
            (6, 7),
            (7, 4),
            (0, 4),
            (1, 5),
            (2, 6),
            (3, 7),
        ];
        let mut want: Vec<DebugSegment> = edges
            .iter()
            .map(|&(a, b)| segment(corners[a], corners[b], THRUST_FREE))
            .collect();
        let ahead = [
            at[0] + velocity[0] * 0.25,
            at[1] + velocity[1] * 0.25,
            at[2] + velocity[2] * 0.25,
        ];
        want.push(segment(at, ahead, THRUST_VELOCITY));
        // The farthest corner is half the box's diagonal away.
        let reach = (0.5f32 * 0.5 + 0.25 * 0.25 + 1.0).sqrt();
        let nose = [at[0], at[1], at[2] - 1.25 * reach];
        want.push(segment(at, nose, THRUST_FORWARD));
        assert_same(&drawn(&engine), &want);
    }

    #[test]
    fn a_thrust_body_on_a_wall_is_drawn_in_contact_with_each_point_and_normal() {
        let wall = solid("wall", [0.0, 0.0, -4.0], [5.0, 5.0, 0.5], "static");
        let scene = scene(&format!(
            "{wall}{}",
            motor_box("body", [0.0; 3], "", [0.0; 3])
        ));
        let mut engine = after("wall", &scene, push_on, 120);
        let body = motors(engine.world_mut())[0];
        let physics = engine.world().resource::<PhysicsWorld>().unwrap();
        let report = physics.thrust_report(body).expect("moved");
        assert!(!report.contacts.is_empty() && !report.stuck, "{report:?}");
        let mut want = Vec::new();
        for contact in &report.contacts {
            let p = contact.point;
            for axis in 0..3 {
                let mut a = p;
                let mut b = p;
                a[axis] -= 0.05;
                b[axis] += 0.05;
                want.push(segment(a, b, THRUST_NORMAL));
            }
            let tip = [0, 1, 2].map(|i| p[i] + contact.normal[i] * 0.25);
            want.push(segment(p, tip, THRUST_NORMAL));
        }
        let drawn = drawn(&engine);
        assert_eq!(of(&drawn, THRUST_CONTACT).len(), 12);
        assert!(of(&drawn, THRUST_FREE).is_empty());
        assert_same(&of(&drawn, THRUST_NORMAL), &want);
    }

    #[test]
    fn a_stuck_thrust_body_is_drawn_stuck_even_with_contacts() {
        let cage = solid("cage", [0.0; 3], [5.0, 5.0, 5.0], "static");
        let scene = scene(&format!(
            "{cage}{}",
            motor_box("body", [0.0; 3], "", [0.0; 3])
        ));
        let mut engine = after("stuck", &scene, push_on, 3);
        let body = motors(engine.world_mut())[0];
        let physics = engine.world().resource::<PhysicsWorld>().unwrap();
        let report = physics.thrust_report(body).expect("moved");
        assert!(report.stuck && !report.contacts.is_empty(), "{report:?}");
        let drawn = drawn(&engine);
        assert_eq!(of(&drawn, THRUST_STUCK).len(), 12);
        assert!(of(&drawn, THRUST_CONTACT).is_empty());
    }

    #[test]
    fn a_hard_locked_thrust_body_draws_one_circle_at_the_plane() {
        let motor = "        plane:\n          axes: xz\n          at: 0.5\n";
        let scene = scene(&motor_box("body", [0.0, 0.5, 0.0], motor, [0.0; 3]));
        let engine = after("locked", &scene, coast, 3);
        let drawn = drawn(&engine);
        assert_same(
            &of(&drawn, THRUST_PLANE),
            &circle([0.0, 0.5, 0.0], THRUST_PLANE),
        );
        assert!(of(&drawn, THRUST_LIMIT).is_empty());
    }

    #[test]
    fn a_sprung_thrust_body_draws_its_offset_and_both_limits() {
        let motor = "        plane:
          axes: xz
          at: 0.25
          spring:
            response: 4.0
            max_offset: 1.0
";
        let scene = scene(&motor_box("body", [2.0, 0.75, 0.0], motor, [0.0; 3]));
        let mut engine = after("sprung", &scene, coast, 3);
        let body = motors(engine.world_mut())[0];
        let at = position(&engine, body);
        assert!(at[1] > 0.3 && at[1] < 0.75, "{at:?}");
        let under = [at[0], 0.25, at[2]];
        let drawn = drawn(&engine);
        let mut plane = circle(under, THRUST_PLANE);
        plane.push(segment(at, under, THRUST_PLANE));
        assert_same(&of(&drawn, THRUST_PLANE), &plane);
        let mut limits = circle([at[0], 1.25, at[2]], THRUST_LIMIT);
        limits.extend(circle([at[0], -0.75, at[2]], THRUST_LIMIT));
        assert_same(&of(&drawn, THRUST_LIMIT), &limits);
    }

    #[test]
    fn two_thrust_motors_draw_in_id_order() {
        let entities = format!(
            "{}{}",
            motor_box("near", [0.0; 3], "", [0.0; 3]),
            motor_box("far", [50.0, 0.0, 0.0], "", [0.0; 3])
        );
        let engine = after("order", &scene(&entities), coast, 3);
        let drawn = drawn(&engine);
        assert_eq!(drawn.len(), 26, "12 edges and a heading each");
        assert!(drawn[..13].iter().all(|s| s.a[0] < 25.0), "{drawn:?}");
        assert!(drawn[13..].iter().all(|s| s.a[0] > 25.0), "{drawn:?}");
    }

    #[test]
    fn a_tick_without_a_successful_thrust_call_draws_nothing() {
        let scene = scene(&motor_box("body", [0.0; 3], "", [0.0; 3]));
        for (test, system) in [
            ("skipped", coast_then_stop as fn(&mut World, &SystemCtx)),
            ("failed", coast_then_fail),
        ] {
            let mut engine = after(test, &scene, system, 3);
            assert!(!drawn(&engine).is_empty(), "{test}");
            assert!(engine.debug_draw_drawn().contains(&"thrust"), "{test}");
            engine.advance_live();
            assert!(drawn(&engine).is_empty(), "{test}");
            assert!(!engine.debug_draw_drawn().contains(&"thrust"), "{test}");
        }
    }

    #[test]
    fn the_thrust_category_draws_nothing_unless_asked_and_writes_no_pen_entry() {
        let scene = scene(&motor_box("body", [0.0; 3], "", [0.0; 3]));
        let mut engine = booted("off", &scene, coast, DebugCategories::parse("thrust"));
        for _ in 0..3 {
            engine.advance_live();
        }
        assert!(!drawn(&engine).is_empty());
        let pen = engine.world().resource::<DebugDraw>().unwrap();
        assert!(pen.drawn().all(|category| category != THRUST));
        assert!(
            segments(
                engine.world(),
                &DebugCategories::None,
                ludion_core::math::glam::Vec3::ZERO
            )
            .is_empty()
        );
        assert!(
            segments(
                engine.world(),
                &DebugCategories::parse("motor"),
                ludion_core::math::glam::Vec3::ZERO
            )
            .is_empty()
        );
    }

    /// Per-tick world hashes and the final snapshot of a driven body meeting a wall.
    fn run(test: &str, categories: DebugCategories) -> (Vec<u64>, Vec<u8>, usize) {
        let wall = solid("wall", [0.0, 0.0, -4.0], [5.0, 5.0, 0.5], "static");
        let scene = scene(&format!(
            "{wall}{}",
            motor_box("body", [0.0; 3], "", [0.0; 3])
        ));
        let mut engine = booted(test, &scene, push_on, categories);
        let mut hashes = Vec::new();
        let mut drawn = 0;
        for _ in 0..90 {
            engine.advance_live();
            drawn += engine
                .extract_render_scene(64, 64)
                .unwrap()
                .debug_lines
                .len();
            hashes.push(engine.world_hash().unwrap().as_u64());
        }
        let snapshot = match engine
            .execute(ludion_protocol::Command::EngineSnapshot)
            .unwrap()
            .body
        {
            ludion_protocol::ResponseBody::Snapshot { snapshot } => {
                serde_json::to_vec(&snapshot).unwrap()
            }
            other => panic!("expected a snapshot, got {other:?}"),
        };
        (hashes, snapshot, drawn)
    }

    #[test]
    fn extracting_the_thrust_category_never_perturbs_the_hash_or_snapshot() {
        let (hashes, snapshot, drawn) = run("hash-on", DebugCategories::parse("thrust"));
        let (plain_hashes, plain_snapshot, plain_drawn) = run("hash-off", DebugCategories::None);
        assert!(drawn > 0, "the thrust category drew nothing");
        assert_eq!(plain_drawn, 0);
        assert_eq!(hashes, plain_hashes, "per-tick hashes");
        assert_eq!(snapshot, plain_snapshot, "snapshot bytes");
    }
}
