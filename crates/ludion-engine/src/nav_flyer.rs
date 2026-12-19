//! The pure arithmetic of flying `NavAgent`s: each behaviour's velocity, the planar projection, the
//! static-collider look-ahead and the turn cap. It only reads, so `nav_steer` runs it in its
//! parallel phase.
//!
//! A `plane` is the plane a flyer is confined to; `None` is free 3D.

use ludion_components::{NavAgent, NavBehaviour, NavOrbitSense};
use ludion_core::ids::EntityId;
use ludion_core::math::{acos, cos, sin, sqrt};
use ludion_nav::{OrcaLine, OrcaPlane};
use ludion_physics::{PhysicsWorld, QueryFilter, ShapeQueries};
use ludion_spatial::{Plane, Shape};

/// Below this length a vector has no usable direction.
const EPSILON: f32 = 1e-6;

/// A wall whose projected normal is shorter than this is a floor or ceiling to a planar flyer.
const WALL_NORMAL_MIN: f32 = 0.5;

/// A blocked flyer tries turns of this many degrees, [`TURN_STEPS`] of them to either side.
const TURN_STEP_DEG: f32 = 15.0;
const TURN_STEPS: u32 = 7;

/// The index of the axis a plane has no motion along.
fn normal_axis(plane: Plane) -> usize {
    match plane {
        Plane::Xz => 1,
        Plane::Xy => 2,
    }
}

/// `v` without its component off the plane; unchanged in free 3D.
pub(crate) fn onto_plane(mut v: [f32; 3], plane: Option<Plane>) -> [f32; 3] {
    if let Some(plane) = plane {
        v[normal_axis(plane)] = 0.0;
    }
    v
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(v: [f32; 3], s: f32) -> [f32; 3] {
    v.map(|c| c * s)
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(v: [f32; 3]) -> f32 {
    sqrt(dot(v, v))
}

/// The unit vector along `v`, or `fallback` when `v` has no direction.
fn direction(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let n = length(v);
    if n > EPSILON {
        scale(v, 1.0 / n)
    } else {
        fallback
    }
}

fn clamp_length(v: [f32; 3], max: f32) -> [f32; 3] {
    let n = length(v);
    if n > max { scale(v, max / n) } else { v }
}

/// Where a target at `aim` moving at `velocity` will be when something at `pos` with `speed` gets
/// there. The lead time is `distance / (speed + |velocity|)`, so the point is never farther from
/// `aim` than the agent is, however far away that is.
pub(crate) fn lead_point(pos: [f32; 3], aim: [f32; 3], velocity: [f32; 3], speed: f32) -> [f32; 3] {
    let closing = speed + length(velocity);
    let time = if closing > 0.0 {
        length(sub(aim, pos)) / closing
    } else {
        0.0
    };
    add(aim, scale(velocity, time))
}

/// The straight seek: full speed at `target`, zero inside `arrive_radius`.
fn seek(agent: &NavAgent, target: [f32; 3], pos: [f32; 3]) -> [f32; 3] {
    let to = [target[0] - pos[0], target[1] - pos[1], target[2] - pos[2]];
    let d = sqrt(to[0] * to[0] + to[1] * to[1] + to[2] * to[2]);
    if d <= agent.arrive_radius || d <= 0.0 {
        return [0.0; 3];
    }
    to.map(|c| c / d * agent.speed)
}

/// The velocity the agent's `behaviour` asks for. `aim_velocity` is zero for a standing aim.
pub(crate) fn behaviour_velocity(
    agent: &NavAgent,
    pos: [f32; 3],
    aim: [f32; 3],
    aim_velocity: [f32; 3],
    plane: Option<Plane>,
) -> [f32; 3] {
    // In a plane the aim is level with the agent, so every distance below is the planar one. Free 3D
    // keeps `aim` as given: `pos + (aim - pos)` need not round back to it.
    let aim = match plane {
        Some(_) => add(pos, onto_plane(sub(aim, pos), plane)),
        None => aim,
    };
    let vt = onto_plane(aim_velocity, plane);
    let speed = agent.speed;
    let to = sub(aim, pos);
    let d = length(to);
    let away = |from: [f32; 3]| scale(direction(sub(pos, from), [1.0, 0.0, 0.0]), speed);
    match agent.behaviour {
        NavBehaviour::Seek => seek(agent, aim, pos),
        NavBehaviour::Arrive => {
            let full = seek(agent, aim, pos);
            let band = agent.slow_radius - agent.arrive_radius;
            if band > 0.0 {
                scale(full, ((d - agent.arrive_radius) / band).clamp(0.0, 1.0))
            } else {
                full
            }
        }
        NavBehaviour::Pursue => {
            if d <= agent.arrive_radius {
                return clamp_length(vt, speed);
            }
            let lead = sub(lead_point(pos, aim, vt, speed), pos);
            scale(direction(lead, [0.0; 3]), speed)
        }
        // At the aim itself the way out is the plane's first axis, world +X.
        NavBehaviour::Flee if d <= EPSILON => [speed, 0.0, 0.0],
        NavBehaviour::Flee => away(aim),
        NavBehaviour::Evade => away(lead_point(pos, aim, vt, speed)),
        NavBehaviour::Orbit => orbit(agent, pos, aim, vt, plane),
    }
}

/// Along the tangent, bent toward the orbit radius and the aim's level on the orbit axis.
fn orbit(
    agent: &NavAgent,
    pos: [f32; 3],
    aim: [f32; 3],
    vt: [f32; 3],
    plane: Option<Plane>,
) -> [f32; 3] {
    let n = match plane {
        Some(Plane::Xy) => [0.0, 0.0, 1.0],
        _ => [0.0, 1.0, 0.0],
    };
    let from = sub(pos, aim);
    let height = dot(from, n);
    let radial = sub(from, scale(n, height));
    let distance = length(radial);
    let u = direction(radial, [1.0, 0.0, 0.0]);
    let tangent = match agent.orbit_sense {
        NavOrbitSense::Ccw => cross(n, u),
        NavOrbitSense::Cw => cross(u, n),
    };
    let unit = agent.orbit_radius.max(1e-3);
    let out = ((agent.orbit_radius - distance) / unit).clamp(-1.0, 1.0);
    let down = (height / unit).clamp(-1.0, 1.0);
    let dir = direction(sub(add(tangent, scale(u, out)), scale(n, down)), tangent);
    clamp_length(add(vt, scale(dir, agent.speed)), agent.speed)
}

/// `want`, with its direction no more than `max_angle` radians from `prev`'s. A zero `prev` or
/// `want` has no direction and passes `want` through.
pub(crate) fn limit_turn(
    prev: [f32; 3],
    want: [f32; 3],
    max_angle: f32,
    plane: Option<Plane>,
) -> [f32; 3] {
    let prev = onto_plane(prev, plane);
    let (from, to) = (length(prev), length(want));
    if from <= EPSILON || to <= EPSILON {
        return want;
    }
    let a = scale(prev, 1.0 / from);
    let b = scale(want, 1.0 / to);
    if acos(dot(a, b).clamp(-1.0, 1.0)) <= max_angle {
        return want;
    }
    let mut axis = cross(a, b);
    if length(axis) <= EPSILON {
        // Antiparallel: any perpendicular turns the right amount.
        axis = match plane {
            Some(Plane::Xz) => [0.0, 1.0, 0.0],
            Some(Plane::Xy) => [0.0, 0.0, 1.0],
            None => {
                let side = cross(a, [0.0, 1.0, 0.0]);
                if length(side) > EPSILON {
                    side
                } else {
                    cross(a, [1.0, 0.0, 0.0])
                }
            }
        };
    }
    let axis = direction(axis, [0.0, 1.0, 0.0]);
    let turned = add(
        scale(a, cos(max_angle)),
        scale(cross(axis, a), sin(max_angle)),
    );
    onto_plane(scale(turned, to), plane)
}

/// A plane's `(a, b)` components of `v`.
pub(crate) fn in_plane(v: [f32; 3], plane: Plane) -> [f32; 2] {
    plane.axes().map(|axis| v[axis])
}

/// The inverse of [`in_plane`], with nothing along the plane normal.
pub(crate) fn from_plane(v: [f32; 2], plane: Plane) -> [f32; 3] {
    let mut out = [0.0; 3];
    for (axis, c) in plane.axes().into_iter().zip(v) {
        out[axis] = c;
    }
    out
}

/// A constraint as the planar solver takes it.
pub(crate) fn line_in(constraint: &OrcaPlane, plane: Plane) -> OrcaLine {
    OrcaLine {
        point: in_plane(constraint.point, plane),
        normal: in_plane(constraint.normal, plane),
    }
}

/// What a flyer's static look-ahead reads.
pub(crate) struct LookAhead {
    pub(crate) entity: EntityId,
    pub(crate) pos: [f32; 3],
    pub(crate) radius: f32,
    pub(crate) speed: f32,
    pub(crate) horizon_s: f32,
    pub(crate) plane: Option<Plane>,
}

/// The casts of one flyer's look-ahead: its sphere against the static colliders in its reach.
/// `None` when the query is refused, which leaves the flyer without static constraints.
fn prepare<'w>(physics: &'w PhysicsWorld, look: &LookAhead) -> Option<ShapeQueries<'w>> {
    let filter = QueryFilter::new().only_fixed().exclude(look.entity);
    let reach = look.speed * look.horizon_s + look.radius;
    physics
        .shape_queries(
            &Shape::Sphere {
                radius: look.radius,
            },
            &filter,
            look.pos.map(|c| c - reach),
            look.pos.map(|c| c + reach),
        )
        .ok()
}

/// The first static collider a sphere of the flyer's radius meets within `speed * horizon_s`
/// along `direction`, as `(distance, unit normal)`. A planar flyer's normal is taken in its plane.
fn first_face(
    queries: &ShapeQueries,
    look: &LookAhead,
    direction: [f32; 3],
) -> Option<(f32, [f32; 3])> {
    let hits = queries
        .shape_cast(
            look.pos,
            [0.0, 0.0, 0.0, 1.0],
            direction,
            look.speed * look.horizon_s,
        )
        .ok()?;
    hits.iter().find_map(|hit| {
        let normal = onto_plane(hit.normal, look.plane);
        let n = length(normal);
        let least = if look.plane.is_some() {
            WALL_NORMAL_MIN
        } else {
            EPSILON
        };
        (n >= least).then(|| (hit.distance, scale(normal, 1.0 / n)))
    })
}

/// The velocities that reach a face no sooner than the horizon. `distance` is travelled along the
/// unit `direction`, so the gap to the face is its share along the normal.
fn constraint(distance: f32, direction: [f32; 3], normal: [f32; 3], horizon_s: f32) -> OrcaPlane {
    let gap = distance * (-dot(normal, direction)).max(0.0);
    OrcaPlane {
        point: scale(normal, -gap / horizon_s),
        normal,
    }
}

/// `preferred` turned by the smallest step that looks clear, at its own length; `None` when every
/// turn meets a face. Each angle tries the side `velocity` leans to first, else `cross(axis, v)`,
/// the 2D solver's side.
fn clear_turn(
    queries: &ShapeQueries,
    look: &LookAhead,
    preferred: [f32; 3],
    velocity: [f32; 3],
) -> Option<[f32; 3]> {
    let speed = length(preferred);
    let ahead = direction(preferred, [0.0; 3]);
    let axis = match look.plane {
        Some(Plane::Xy) => [0.0, 0.0, 1.0],
        _ => [0.0, 1.0, 0.0],
    };
    // Only a free flyer can head along the axis.
    let side = direction(
        cross(axis, ahead),
        direction(cross([1.0, 0.0, 0.0], ahead), [0.0; 3]),
    );
    let side = if dot(side, velocity) < -EPSILON {
        scale(side, -1.0)
    } else {
        side
    };
    (1..=TURN_STEPS).find_map(|step| {
        let angle = (TURN_STEP_DEG * step as f32).to_radians();
        [1.0, -1.0].into_iter().find_map(|sign| {
            let turned = add(scale(ahead, cos(angle)), scale(side, sign * sin(angle)));
            first_face(queries, look, turned)
                .is_none()
                .then(|| scale(turned, speed))
        })
    })
}

/// Looks ahead along `preferred`, and along `velocity` when it heads more than a degree elsewhere,
/// and pushes each face met onto `fixed`. Returns `preferred`, turned clear of a face it heads into.
pub(crate) fn look_ahead(
    physics: &PhysicsWorld,
    look: &LookAhead,
    preferred: [f32; 3],
    velocity: [f32; 3],
    fixed: &mut Vec<OrcaPlane>,
) -> [f32; 3] {
    let ahead = direction(preferred, [0.0; 3]);
    let moving = direction(onto_plane(velocity, look.plane), [0.0; 3]);
    let mut wanted = preferred;
    if ahead == [0.0; 3] && moving == [0.0; 3] {
        return wanted;
    }
    let Some(queries) = prepare(physics, look) else {
        return wanted;
    };
    if ahead != [0.0; 3]
        && let Some((distance, normal)) = first_face(&queries, look, ahead)
    {
        fixed.push(constraint(distance, ahead, normal, look.horizon_s));
        wanted = clear_turn(&queries, look, preferred, velocity).unwrap_or(preferred);
    }
    if moving != [0.0; 3]
        && (ahead == [0.0; 3] || dot(ahead, moving) < cos(1.0f32.to_radians()))
        && let Some((distance, normal)) = first_face(&queries, look, moving)
    {
        fixed.push(constraint(distance, moving, normal, look.horizon_s));
    }
    wanted
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: [f32; 3] = [0.0; 3];

    fn agent(behaviour: NavBehaviour) -> NavAgent {
        NavAgent {
            flying: true,
            behaviour,
            speed: 4.0,
            arrive_radius: 1.0,
            slow_radius: 5.0,
            orbit_radius: 4.0,
            ..NavAgent::default()
        }
    }

    fn velocity(behaviour: NavBehaviour, aim: [f32; 3], vt: [f32; 3]) -> [f32; 3] {
        behaviour_velocity(&agent(behaviour), ORIGIN, aim, vt, None)
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        length(sub(a, b)) < 1e-4
    }

    fn angle(a: [f32; 3], b: [f32; 3]) -> f32 {
        acos((dot(a, b) / (length(a) * length(b))).clamp(-1.0, 1.0))
    }

    #[test]
    fn an_oblique_face_is_as_near_as_its_normal_gap() {
        // 60 degrees off the inward normal: 2 along the cast is 1 from the face.
        let into = [0.5, 0.0, sqrt(0.75)];
        let face = constraint(2.0, into, [-1.0, 0.0, 0.0], 1.0);
        assert!(close(face.point, [1.0, 0.0, 0.0]), "{:?}", face.point);
    }

    #[test]
    fn arrive_scales_across_its_band() {
        let at = |x| velocity(NavBehaviour::Arrive, [x, 0.0, 0.0], ORIGIN);
        assert_eq!(at(1.0), ORIGIN);
        assert!(close(at(3.0), [2.0, 0.0, 0.0]));
        assert!(close(at(9.0), [4.0, 0.0, 0.0]));
        let mut no_band = agent(NavBehaviour::Arrive);
        no_band.slow_radius = 0.5;
        let v = behaviour_velocity(&no_band, ORIGIN, [1.5, 0.0, 0.0], ORIGIN, None);
        assert!(close(v, [4.0, 0.0, 0.0]));
    }

    #[test]
    fn pursue_leads_and_holds_station() {
        let aim = [8.0, 0.0, 0.0];
        let vt = [0.0, 0.0, 4.0];
        // 8 m at 4 + 4 m/s: one second ahead.
        assert!(close(lead_point(ORIGIN, aim, vt, 4.0), [8.0, 0.0, 4.0]));
        let v = velocity(NavBehaviour::Pursue, aim, vt);
        assert!(close(v, scale(direction([8.0, 0.0, 4.0], ORIGIN), 4.0)));
        let held = velocity(NavBehaviour::Pursue, [0.5, 0.0, 0.0], vt);
        assert_eq!(held, vt);
        let fast = velocity(NavBehaviour::Pursue, [0.5, 0.0, 0.0], [0.0, 0.0, 9.0]);
        assert!(close(fast, vt));
    }

    #[test]
    fn flee_leaves_the_aim_and_evade_leaves_the_lead() {
        let aim = [8.0, 0.0, 0.0];
        let vt = [0.0, 0.0, 4.0];
        assert!(close(
            velocity(NavBehaviour::Flee, aim, vt),
            [-4.0, 0.0, 0.0]
        ));
        let v = velocity(NavBehaviour::Evade, aim, vt);
        assert!(close(v, scale(direction([-8.0, 0.0, -4.0], ORIGIN), 4.0)));
    }

    #[test]
    fn orbit_turns_by_its_sense_about_the_plane_normal() {
        let mut orbiting = agent(NavBehaviour::Orbit);
        let pos = [4.0, 0.0, 0.0];
        let at = |a: &NavAgent, plane| behaviour_velocity(a, pos, ORIGIN, ORIGIN, plane);
        assert!(close(at(&orbiting, None), [0.0, 0.0, -4.0]));
        assert!(close(at(&orbiting, Some(Plane::Xz)), [0.0, 0.0, -4.0]));
        assert!(close(at(&orbiting, Some(Plane::Xy)), [0.0, 4.0, 0.0]));
        orbiting.orbit_sense = NavOrbitSense::Cw;
        assert!(close(at(&orbiting, None), [0.0, 0.0, 4.0]));
        assert!(close(at(&orbiting, Some(Plane::Xy)), [0.0, -4.0, 0.0]));
        // Inside the radius it bends out; above the aim it bends down.
        let inside = behaviour_velocity(&orbiting, [2.0, 1.0, 0.0], ORIGIN, ORIGIN, None);
        assert!(inside[0] > 0.0 && inside[1] < 0.0, "{inside:?}");
    }

    #[test]
    fn standing_on_the_aim_is_finite() {
        for behaviour in [
            NavBehaviour::Seek,
            NavBehaviour::Arrive,
            NavBehaviour::Pursue,
            NavBehaviour::Flee,
            NavBehaviour::Evade,
            NavBehaviour::Orbit,
        ] {
            for plane in [None, Some(Plane::Xz), Some(Plane::Xy)] {
                let v = behaviour_velocity(&agent(behaviour), ORIGIN, ORIGIN, ORIGIN, plane);
                assert!(
                    v.iter().all(|c| c.is_finite()),
                    "{behaviour:?} {plane:?} {v:?}"
                );
            }
        }
        assert_eq!(
            velocity(NavBehaviour::Flee, ORIGIN, ORIGIN),
            [4.0, 0.0, 0.0]
        );
    }

    #[test]
    fn free_seek_is_the_straight_formula_bit_for_bit() {
        let seeker = agent(NavBehaviour::Seek);
        for (pos, aim) in [
            ([1234.567, -0.1, 4.0e4], [-3.3, 7.77, 4.0e4 + 0.3]),
            ([0.1, 0.2, 0.3], [4.0e4, -1.0e-3, 33.3]),
            ([-4.9e4, 812.25, 0.7], [-4.9e4 + 2.1, 812.0, -0.9]),
        ] {
            let to: [f32; 3] = std::array::from_fn(|i| aim[i] - pos[i]);
            let d = sqrt(to[0] * to[0] + to[1] * to[1] + to[2] * to[2]);
            let want = to.map(|c| (c / d * seeker.speed).to_bits());
            let got = behaviour_velocity(&seeker, pos, aim, ORIGIN, None);
            assert_eq!(got.map(f32::to_bits), want, "{pos:?} -> {aim:?}");
        }
    }

    #[test]
    fn a_plane_ignores_the_height_of_the_aim() {
        let v = behaviour_velocity(
            &agent(NavBehaviour::Seek),
            ORIGIN,
            [3.0, 9.0, 0.0],
            ORIGIN,
            Some(Plane::Xz),
        );
        assert_eq!(v, [4.0, 0.0, 0.0]);
    }

    #[test]
    fn a_turn_is_bounded_and_keeps_the_requested_length() {
        let prev = [1.0, 0.0, 0.0];
        for (want, plane) in [
            ([0.0, 0.0, 3.0], Some(Plane::Xz)),
            ([-3.0, 0.0, 0.0], Some(Plane::Xz)),
            ([-3.0, 0.0, 0.0], Some(Plane::Xy)),
            ([-3.0, 0.0, 0.0], None),
            ([0.0, 3.0, 0.0], None),
        ] {
            let v = limit_turn(prev, want, 0.25, plane);
            assert!((angle(prev, v) - 0.25).abs() < 1e-3, "{want:?} {v:?}");
            assert!((length(v) - 3.0).abs() < 1e-4);
            if let Some(plane) = plane {
                assert_eq!(v[normal_axis(plane)], 0.0);
            }
        }
        let up = limit_turn([0.0, 1.0, 0.0], [0.0, -2.0, 0.0], 0.25, None);
        assert!((angle([0.0, 1.0, 0.0], up) - 0.25).abs() < 1e-3);
        assert_eq!(
            limit_turn(prev, [2.0, 0.1, 0.0], 0.25, None),
            [2.0, 0.1, 0.0]
        );
        assert_eq!(
            limit_turn(ORIGIN, [0.0, 0.0, 1.0], 0.25, None),
            [0.0, 0.0, 1.0]
        );
        assert_eq!(limit_turn(prev, ORIGIN, 0.25, None), ORIGIN);
    }
}
