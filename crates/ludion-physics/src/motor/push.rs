//! [`push_character`]: knockback velocity a motor plays out over its next moves.

use ludion_core::ids::EntityId;
use ludion_core::math::{exp, exp_m1, ln_1p, sqrt};
use ludion_ecs::World;

use super::component::{CharacterMotor, CharacterMotorState};
use super::report::{MotorError, SurfaceHit};
use crate::world::PhysicsWorld;

/// A push slower than this, after clipping, is at rest: it becomes exactly zero.
pub(super) const PUSH_REST: f32 = 1e-3;

/// The fastest push a motor holds, in m/s: far above any knockback, far below f32 overflow.
pub const MAX_PUSH_SPEED: f32 = 1000.0;

/// The displacement and the velocity after of a push due this tick, `None` when there is no
/// push or the motor already `carried` it. The one place both `prepare` and
/// [`pending_push_displacement`] decide it.
pub(super) fn due_push(
    state: Option<&CharacterMotorState>,
    motor: &CharacterMotor,
    carried: bool,
    was_grounded: bool,
    dt: f32,
) -> Option<([f32; 3], [f32; 3])> {
    if dt == 0.0 {
        return None;
    }
    let state = state.filter(|state| state.push != [0.0; 3] && !carried)?;
    Some(integrate(
        state.push,
        motor.push_drag,
        motor.push_friction,
        was_grounded,
        dt,
    ))
}

/// The displacement the next move call would add for the push: `[0; 3]` when the push is not due,
/// the entity has no motor, or there is no physics world yet. Read-only; call it before moving.
pub fn pending_push_displacement(world: &World, entity: EntityId) -> [f32; 3] {
    let Some(motor) = world.get::<CharacterMotor>(entity).ok().flatten() else {
        return [0.0; 3];
    };
    let Some(physics) = world.resource::<PhysicsWorld>() else {
        return [0.0; 3];
    };
    let state = world.get::<CharacterMotorState>(entity).ok().flatten();
    let carried = physics.has_carried(world, entity);
    let was_grounded = state.is_some_and(|state| state.grounded);
    due_push(
        state,
        motor,
        carried,
        was_grounded,
        physics.gameplay_dt(world),
    )
    .map_or([0.0; 3], |(disp, _)| disp)
}

/// Adds `velocity` (m/s, world space) to `entity`'s push: knockback the motor plays out on its
/// first move call of each tick, whichever of [`move_character`](crate::move_character) or
/// [`move_characters`](crate::move_characters) that is.
///
/// The motor integrates the push over the gameplay `dt` with its `push_drag` and, while grounded,
/// `push_friction`; adds the displacement to the walk displacement before collide-and-slide;
/// removes the part of the velocity that runs into a wall, a ceiling or the ground; and keeps the
/// rest in [`CharacterMotorState::push`]. The result does not depend on the tick length, so slow
/// motion plays the same knockback over more ticks, and a held frame neither moves nor decays it.
///
/// Errors, in order: [`MotorError::NoMotor`], [`MotorError::Suspended`],
/// [`MotorError::NonFinitePush`] (the input is not finite), [`MotorError::PushTooFast`] (the push
/// it would sum to is above [`MAX_PUSH_SPEED`]; an error, not a clamp, so a units slip shows).
/// [`suspend_character`](crate::suspend_character), [`teleport_character`](crate::teleport_character)
/// and [`resume_character`](crate::resume_character) clear the push.
///
/// Call it from a system registered **before** [`install`](crate::install)'s.
///
/// ```no_run
/// # use ludion_ecs::{SystemCtx, World};
/// # use ludion_physics::push_character;
/// # use ludion_core::ids::EntityId;
/// fn knock_back(world: &mut World, _ctx: &SystemCtx, guard: EntityId) {
///     let _ = push_character(world, guard, [6.0, 2.0, 0.0]);
/// }
/// ```
pub fn push_character(
    world: &mut World,
    entity: EntityId,
    velocity: [f32; 3],
) -> Result<(), MotorError> {
    if world.get::<CharacterMotor>(entity).ok().flatten().is_none() {
        return Err(MotorError::NoMotor(entity));
    }
    let state = world.get::<CharacterMotorState>(entity).ok().flatten();
    if state.is_some_and(|state| state.suspended) {
        return Err(MotorError::Suspended(entity));
    }
    let current = state.map_or([0.0; 3], |state| state.push);
    let sum = [
        current[0] + velocity[0],
        current[1] + velocity[1],
        current[2] + velocity[2],
    ];
    if !velocity.iter().all(|c| c.is_finite()) {
        return Err(MotorError::NonFinitePush(velocity));
    }
    let speed = sqrt(sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]);
    if speed.is_nan() || speed > MAX_PUSH_SPEED {
        return Err(MotorError::PushTooFast { entity, speed });
    }
    if let Ok(Some(state)) = world.get_mut::<CharacterMotorState>(entity) {
        state.push = sum;
    } else {
        let _ = world.insert(
            entity,
            CharacterMotorState {
                push: sum,
                ..CharacterMotorState::default()
            },
        );
    }
    Ok(())
}

/// `(1 − e^{−u}) / u`, well conditioned down to `u = 0` (where it is 1).
fn psi(u: f32) -> f32 {
    if u < 1e-3 {
        1.0 - u / 2.0 + u * u / 6.0 - u * u * u / 24.0
    } else {
        -exp_m1(-u) / u
    }
}

/// `(1 − e^{−u} − u) / u²`, well conditioned down to `u = 0` (where it is −1/2).
fn phi(u: f32) -> f32 {
    if u < 0.1 {
        -0.5 + u / 6.0 - u * u / 24.0 + u * u * u / 120.0
    } else {
        (-exp_m1(-u) - u) / (u * u)
    }
}

/// `ln(1 + w) / w`, well conditioned down to `w = 0` (where it is 1).
fn chi(w: f32) -> f32 {
    if w < 1e-4 {
        1.0 - w / 2.0 + w * w / 3.0
    } else {
        ln_1p(w) / w
    }
}

/// One axis-or-plane of drag only: the displacement over `dt` and the velocity after.
fn drag_only(v: [f32; 3], drag: f32, dt: f32) -> ([f32; 3], [f32; 3]) {
    let reach = dt * psi(drag * dt);
    let decay = exp(-drag * dt);
    (
        [v[0] * reach, v[1] * reach, v[2] * reach],
        [v[0] * decay, v[1] * decay, v[2] * decay],
    )
}

/// Integrates push velocity `v` over `dt` in closed form, so the sum over a second is the same at
/// any tick length: the displacement and the velocity after. Drag applies on every axis; a grounded
/// push also loses `friction` m/s² of its horizontal speed until it stops.
pub(super) fn integrate(
    v: [f32; 3],
    drag: f32,
    friction: f32,
    grounded: bool,
    dt: f32,
) -> ([f32; 3], [f32; 3]) {
    let (mut disp, mut after) = drag_only(v, drag, dt);
    let speed = sqrt(v[0] * v[0] + v[2] * v[2]);
    if grounded && friction > 0.0 && speed > 0.0 && dt > 0.0 {
        let stop = speed / friction * chi(speed * drag / friction);
        let tau = dt.min(stop);
        let dist = speed * tau * psi(drag * tau) + friction * tau * tau * phi(drag * tau);
        let h_after = if tau < dt {
            0.0
        } else {
            speed * exp(-drag * dt) - friction * dt * psi(drag * dt)
        };
        let (ux, uz) = (v[0] / speed, v[2] / speed);
        let (dist, h_after) = (dist.max(0.0), h_after.max(0.0));
        disp[0] = ux * dist;
        disp[2] = uz * dist;
        after[0] = ux * h_after;
        after[2] = uz * h_after;
    }
    (disp, after)
}

/// What is left of push velocity `v` after a solve: the part into each wall's horizontal normal is
/// removed, a ceiling stops upward speed, ground stops downward speed; a result below [`PUSH_REST`]
/// is exactly zero.
pub(super) fn clip(
    mut v: [f32; 3],
    walls: &[SurfaceHit],
    ceiling: Option<&SurfaceHit>,
    grounded: bool,
) -> [f32; 3] {
    for wall in walls {
        let (nx, nz) = (wall.normal[0], wall.normal[2]);
        let length = sqrt(nx * nx + nz * nz);
        if length <= 0.0 {
            continue;
        }
        let (nx, nz) = (nx / length, nz / length);
        let inward = v[0] * nx + v[2] * nz;
        if inward < 0.0 {
            v[0] -= nx * inward;
            v[2] -= nz * inward;
        }
    }
    if ceiling.is_some() {
        v[1] = v[1].min(0.0);
    }
    if grounded {
        v[1] = v[1].max(0.0);
    }
    if sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]) < PUSH_REST {
        return [0.0; 3];
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;

    fn travel(
        v: [f32; 3],
        drag: f32,
        friction: f32,
        grounded: bool,
        steps: u32,
        dt: f32,
    ) -> [f32; 3] {
        let (mut v, mut total) = (v, [0.0f32; 3]);
        for _ in 0..steps {
            let (d, after) = integrate(v, drag, friction, grounded, dt);
            for i in 0..3 {
                total[i] += d[i];
            }
            v = after;
        }
        total
    }

    fn close(a: [f32; 3], b: [f32; 3]) {
        for i in 0..3 {
            let scale = a[i].abs().max(b[i].abs()).max(1e-3);
            assert!(
                (a[i] - b[i]).abs() / scale <= 1e-4,
                "axis {i}: {a:?} vs {b:?}"
            );
        }
    }

    #[test]
    fn the_distance_does_not_depend_on_the_tick_length() {
        for grounded in [false, true] {
            let v = [6.0, 3.0, -2.0];
            let coarse = travel(v, 3.0, 8.0, grounded, 60, DT);
            let fine = travel(v, 3.0, 8.0, grounded, 240, DT / 4.0);
            close(coarse, fine);
        }
    }

    #[test]
    fn friction_stops_a_grounded_push_in_finite_time() {
        let mut v = [5.0, 0.0, 0.0];
        let mut ticks = 0;
        while v != [0.0; 3] && ticks < 1000 {
            v = integrate(v, 3.0, 8.0, true, DT).1;
            ticks += 1;
        }
        assert_eq!(v, [0.0; 3]);
        assert!(ticks < 1000, "never stopped");
    }

    #[test]
    fn zero_in_gives_zero_out() {
        let (disp, after) = integrate([0.0; 3], 3.0, 8.0, true, DT);
        assert_eq!((disp, after), ([0.0; 3], [0.0; 3]));
    }

    #[test]
    fn zero_drag_and_zero_friction_edge_cases() {
        let (disp, after) = integrate([4.0, 0.0, 0.0], 0.0, 0.0, true, 0.5);
        assert_eq!((disp, after), ([2.0, 0.0, 0.0], [4.0, 0.0, 0.0]));
        // k = 0, f > 0: constant deceleration, stops at v / f.
        let (disp, after) = integrate([4.0, 0.0, 0.0], 0.0, 8.0, true, 1.0);
        assert!((disp[0] - 1.0).abs() < 1e-5, "{disp:?}");
        assert_eq!(after[0], 0.0);
        // f = 0: drag only, grounded or not.
        let grounded = integrate([4.0, 0.0, 0.0], 3.0, 0.0, true, DT);
        assert_eq!(grounded, integrate([4.0, 0.0, 0.0], 3.0, 0.0, false, DT));
    }

    /// Per-tick horizontal steps and the total distance of a grounded push.
    fn steps(drag: f32, friction: f32) -> (Vec<f32>, f32) {
        let mut v = [6.0, 0.0, 0.0];
        let mut out = vec![];
        for _ in 0..60 {
            let (d, after) = integrate(v, drag, friction, true, DT);
            out.push(d[0]);
            v = after;
        }
        let total = out.iter().sum();
        (out, total)
    }

    #[test]
    fn tiny_drag_with_friction_matches_zero_drag() {
        let (tiny, tiny_total) = steps(1e-3, 8.0);
        let (none, none_total) = steps(0.0, 8.0);
        assert!(
            (tiny_total - none_total).abs() / none_total <= 1e-3,
            "{tiny_total} vs {none_total}"
        );
        for steps in [&tiny, &none] {
            assert!(steps.windows(2).all(|w| w[1] <= w[0]), "{steps:?}");
        }
    }

    #[test]
    fn tiny_drag_airborne_moves_and_holds() {
        let mut v = [5.0, 0.0, 0.0];
        for _ in 0..60 {
            let (d, after) = integrate(v, 1e-7, 8.0, false, DT);
            assert!((d[0] - 5.0 * DT).abs() / (5.0 * DT) <= 1e-5, "{d:?}");
            v = after;
            assert!((v[0] - 5.0).abs() <= 1e-5, "{v:?}");
        }
    }

    #[test]
    fn the_helpers_meet_their_limits() {
        assert_eq!((psi(0.0), phi(0.0), chi(0.0)), (1.0, -0.5, 1.0));
        let across = |f: fn(f32) -> f32, edge: f32| {
            let (below, above) = (f(edge * (1.0 - 1e-4)), f(edge * (1.0 + 1e-4)));
            assert!(
                (below - above).abs() / below.abs() <= 1e-5,
                "{below} vs {above} at {edge}"
            );
        };
        across(psi, 1e-3);
        across(phi, 0.1);
        across(chi, 1e-4);
    }

    #[test]
    fn clip_removes_the_inward_parts_and_rests() {
        let wall = SurfaceHit {
            entity: EntityId::new(0, 0),
            point: [0.0; 3],
            normal: [-1.0, 0.0, 0.0],
            surface: None,
        };
        let v = clip([3.0, 1.0, 2.0], std::slice::from_ref(&wall), None, false);
        assert_eq!(v, [0.0, 1.0, 2.0]);
        assert_eq!(clip([0.0, -2.0, 0.0], &[], None, true), [0.0; 3]);
        assert_eq!(clip([0.0, 2.0, 0.0], &[], Some(&wall), false), [0.0; 3]);
        assert_eq!(clip([5e-4, 0.0, 0.0], &[], None, false), [0.0; 3]);
    }
}
