//! `move_thrust`: the thrust motor's limits, turns, plane lock, clock handling and errors. Each test
//! calls the verb between ticks of a world that has `install`'s systems, so the physics world exists
//! and the write pass clears the once-per-tick guard.

#[allow(dead_code)]
mod common;

use common::TestPose;
use ludion_core::ids::EntityId;
use ludion_core::math::{acos, euler_xyz_degrees_to_quat, quat_rotate, sin_cos, sqrt};
use ludion_core::time::{FrameIndex, GameClock, TickRate};
use ludion_ecs::{Parent, Schedule, SystemCtx, SystemPanic, World};
use ludion_physics::{
    CharacterMotor, NoParent, PhysicsSpace, PhysicsWorld, ThrustError, ThrustIntent, ThrustLinear,
    ThrustMotor, ThrustPlane, ThrustReport, ThrustTurn, install, move_thrust,
};
use ludion_spatial::{Body, Collider, Plane, Shape, Velocity};

fn dt() -> f32 {
    #[allow(clippy::cast_possible_truncation)]
    let dt = TickRate::DEFAULT.seconds_per_tick() as f32;
    dt
}

struct Rig {
    world: World,
    schedule: Schedule,
    frame: u64,
    body: EntityId,
    advanced: bool,
}

fn kinematic_collider() -> Collider {
    Collider {
        shape: Shape::Sphere { radius: 0.5 },
        body: Body::new_kinematic(),
        layer: None,
        sensor: false,
    }
}

fn rig(motor: ThrustMotor) -> Rig {
    rig_at(motor, TestPose::default())
}

fn rig_at(motor: ThrustMotor, pose: TestPose) -> Rig {
    let mut world = World::new();
    world.insert_resource(GameClock::default());
    let body = world.spawn();
    world.insert(body, pose).unwrap();
    world.insert(body, kinematic_collider()).unwrap();
    world.insert(body, motor).unwrap();
    let mut schedule = Schedule::new();
    install::<TestPose, NoParent>(&mut schedule, PhysicsSpace::Free);
    let mut rig = Rig {
        world,
        schedule,
        frame: 0,
        body,
        advanced: false,
    };
    rig.tick();
    rig
}

impl Rig {
    /// Folds the clock for the next tick; `scale` is requested and `hold` marks the frame held.
    fn fold(&mut self, scale: Option<f32>, hold: bool) {
        let clock = self.world.resource_mut::<GameClock>().unwrap();
        if let Some(scale) = scale {
            clock.scale(scale);
        }
        if hold {
            clock.hold();
        }
        self.advanced = clock.advance();
    }

    fn run(&mut self) {
        let clock = *self.world.resource::<GameClock>().unwrap();
        let ctx = SystemCtx::new(FrameIndex::new(self.frame), TickRate::DEFAULT)
            .with_clock(&clock, self.advanced);
        self.schedule.run(&mut self.world, &ctx);
        if let Some(panic) = self.world.resource::<SystemPanic>() {
            panic!("{} panicked: {}", panic.system, panic.message);
        }
        self.frame += 1;
    }

    fn tick(&mut self) {
        self.fold(None, false);
        self.run();
    }

    /// One tick with `intent`: the move, then the step.
    fn drive(&mut self, intent: ThrustIntent) -> ThrustReport {
        self.fold(None, false);
        let report = move_thrust::<TestPose>(&mut self.world, self.body, intent).expect("moves");
        self.run();
        report
    }

    fn pose(&self) -> TestPose {
        *self.world.get::<TestPose>(self.body).unwrap().unwrap()
    }

    fn velocity(&self) -> Velocity {
        self.world
            .get::<Velocity>(self.body)
            .unwrap()
            .copied()
            .unwrap_or_default()
    }

    fn set_velocity(&mut self, linear: [f32; 3]) {
        self.world
            .insert(
                self.body,
                Velocity {
                    linear,
                    angular: [0.0; 3],
                },
            )
            .unwrap();
    }

    fn forward(&self) -> [f32; 3] {
        quat_rotate(self.pose().rotation, [0.0, 0.0, -1.0])
    }

    fn up(&self) -> [f32; 3] {
        quat_rotate(self.pose().rotation, [0.0, 1.0, 0.0])
    }
}

fn thrust(forward: f32) -> ThrustIntent {
    ThrustIntent {
        linear: ThrustLinear::Axes {
            forward,
            right: 0.0,
            up: 0.0,
        },
        ..ThrustIntent::default()
    }
}

fn yaw(rate: f32) -> ThrustIntent {
    ThrustIntent {
        turn: ThrustTurn::Rates {
            pitch: 0.0,
            yaw: rate,
            roll: 0.0,
        },
        ..ThrustIntent::default()
    }
}

fn face(direction: [f32; 3]) -> ThrustIntent {
    ThrustIntent {
        turn: ThrustTurn::Face {
            direction,
            up: None,
        },
        ..ThrustIntent::default()
    }
}

fn length(v: [f32; 3]) -> f32 {
    sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn normalized(v: [f32; 3]) -> [f32; 3] {
    let len = length(v);
    v.map(|c| c / len)
}

fn angle_between(a: [f32; 3], b: [f32; 3]) -> f32 {
    acos((dot(a, b) / (length(a) * length(b))).clamp(-1.0, 1.0))
}

fn bits(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

#[test]
fn full_thrust_stops_at_the_speed_cap() {
    let mut body = rig(ThrustMotor {
        max_speed: 10.0,
        acceleration: 100.0,
        drag: 0.0,
        ..ThrustMotor::default()
    });
    let mut last = 0.0;
    for _ in 0..60 {
        last = body.drive(thrust(1.0)).speed;
        assert!(last <= 10.0 + 1e-4, "{last}");
    }
    assert!((last - 10.0).abs() < 1e-4, "{last}");
    assert!(body.pose().translation[2] < 0.0, "forward is -Z");
}

#[test]
fn thrust_a_lowered_cap_bleeds_off_by_at_most_the_acceleration_each_tick() {
    let mut body = rig(ThrustMotor {
        max_speed: 5.0,
        acceleration: 10.0,
        drag: 0.0,
        ..ThrustMotor::default()
    });
    body.set_velocity([0.0, 0.0, -20.0]);
    let mut previous = 20.0;
    for _ in 0..200 {
        let speed = body.drive(ThrustIntent::default()).speed;
        assert!(speed <= previous + 1e-5, "{speed} after {previous}");
        assert!(
            previous - speed <= 10.0 * dt() + 1e-4,
            "{previous} -> {speed}"
        );
        previous = speed;
    }
    assert!((previous - 5.0).abs() < 1e-4, "{previous}");
}

#[test]
fn thrust_grip_zero_keeps_a_sideways_slide_and_high_grip_kills_it() {
    for (grip, kept) in [(0.0, true), (5.0, false)] {
        let mut body = rig(ThrustMotor {
            drag: 0.0,
            grip,
            ..ThrustMotor::default()
        });
        body.set_velocity([10.0, 0.0, 0.0]);
        let mut speed = 0.0;
        for _ in 0..120 {
            speed = body.drive(ThrustIntent::default()).speed;
        }
        if kept {
            assert!((speed - 10.0).abs() < 1e-3, "{speed}");
        } else {
            assert!(speed < 0.01, "{speed}");
        }
    }
}

#[test]
fn thrust_yaw_after_n_ticks_is_the_rate_times_the_time() {
    let mut body = rig(ThrustMotor {
        turn_rate_deg: 90.0,
        ..ThrustMotor::default()
    });
    for _ in 0..30 {
        body.drive(yaw(1.0));
    }
    let heading = (30.0 * dt() * 90.0_f32).to_radians();
    let (sin, cos) = sin_cos(heading);
    let forward = body.forward();
    assert!(
        (forward[0] + sin).abs() < 1e-4 && (forward[2] + cos).abs() < 1e-4,
        "{forward:?}"
    );
}

#[test]
fn thrust_turn_rate_vectors_longer_than_one_are_shortened() {
    let mut body = rig(ThrustMotor {
        turn_rate_deg: 60.0,
        ..ThrustMotor::default()
    });
    let report = body.drive(ThrustIntent {
        turn: ThrustTurn::Rates {
            pitch: 3.0,
            yaw: 4.0,
            roll: 0.0,
        },
        ..ThrustIntent::default()
    });
    assert!((length(report.angular_velocity) - 60.0_f32.to_radians()).abs() < 1e-4);
}

fn settle_on(motor: ThrustMotor, direction: [f32; 3]) {
    let mut body = rig(motor);
    let mut previous = angle_between(body.forward(), direction);
    for _ in 0..1200 {
        body.drive(face(direction));
        let now = angle_between(body.forward(), direction);
        assert!(now <= previous + 1e-4, "{direction:?}: {previous} -> {now}");
        previous = now;
    }
    assert!(previous < 1e-3, "{direction:?} ends {previous} rad off");
}

#[test]
fn thrust_facing_never_overshoots_with_or_without_turn_acceleration() {
    let directions = [
        [-0.17, 0.0, -1.0],
        [-1.0, 0.0, -1.0],
        [-1.0, 0.0, 0.0],
        [-1.0, 0.0, 1.0],
        [-0.05, 0.0, 1.0],
        [0.0, 0.0, 1.0],
        [1.0, 1.0, 1.0],
        [0.0, 1.0, 0.0],
    ];
    for direction in directions {
        let direction = normalized(direction);
        settle_on(ThrustMotor::default(), direction);
        for acceleration in [90.0, 360.0, 1440.0] {
            settle_on(
                ThrustMotor {
                    turn_rate_deg: 180.0,
                    turn_acceleration_deg: Some(acceleration),
                    ..ThrustMotor::default()
                },
                direction,
            );
        }
    }
}

#[test]
fn thrust_facing_directly_behind_turns_left() {
    let mut body = rig(ThrustMotor::default());
    let report = body.drive(face([0.0, 0.0, 1.0]));
    assert!(
        report.angular_velocity[1] > 0.0,
        "{:?}",
        report.angular_velocity
    );
}

#[test]
fn thrust_a_zero_direction_holds_the_heading() {
    let mut body = rig(ThrustMotor::default());
    let before = body.pose().rotation;
    let report = body.drive(face([0.0; 3]));
    assert_eq!(report.angular_velocity, [0.0; 3]);
    assert_eq!(
        body.pose().rotation.map(f32::to_bits),
        before.map(f32::to_bits)
    );
}

#[test]
fn thrust_facing_with_up_rolls_the_body_toward_the_projected_up() {
    let mut body = rig(ThrustMotor {
        turn_rate_deg: 360.0,
        ..ThrustMotor::default()
    });
    let intent = ThrustIntent {
        turn: ThrustTurn::Face {
            direction: [0.0, 0.0, -1.0],
            up: Some([1.0, 1.0, 0.0]),
        },
        ..ThrustIntent::default()
    };
    for _ in 0..200 {
        body.drive(intent);
    }
    let want = normalized([1.0, 1.0, 0.0]);
    assert!(angle_between(body.up(), want) < 1e-3, "{:?}", body.up());
    assert!(angle_between(body.forward(), [0.0, 0.0, -1.0]) < 1e-3);
}

#[test]
fn thrust_a_plane_pulls_an_off_plane_tilted_start_onto_it() {
    for (axes, at, normal) in [(Plane::Xz, 2.0, 1), (Plane::Xy, 1.0, 2)] {
        let mut body = rig_at(
            ThrustMotor {
                plane: Some(ThrustPlane {
                    axes,
                    at,
                    spring: None,
                }),
                ..ThrustMotor::default()
            },
            TestPose {
                translation: [1.0, 5.0, 3.0],
                rotation: euler_xyz_degrees_to_quat([30.0, 40.0, 20.0]),
            },
        );
        body.set_velocity([2.0, 3.0, 4.0]);
        let report = body.drive(ThrustIntent {
            linear: ThrustLinear::Axes {
                forward: 1.0,
                right: 0.0,
                up: 1.0,
            },
            turn: ThrustTurn::Rates {
                pitch: 1.0,
                yaw: 0.5,
                roll: 1.0,
            },
        });
        assert_eq!(body.pose().translation[normal], at, "{axes:?}");
        assert_eq!(report.velocity[normal], 0.0);
        assert_eq!(
            report
                .angular_velocity
                .iter()
                .filter(|c| **c != 0.0)
                .count(),
            1
        );
        let n = axes.normal();
        assert!(dot(body.forward(), n).abs() < 1e-4, "{:?}", body.forward());
        assert!(
            dot(body.up(), n) > 1.0 - 1e-4,
            "up on the normal: {:?}",
            body.up()
        );
    }
}

#[test]
fn thrust_a_plane_turns_to_face_a_flat_direction_and_ignores_the_normal_part() {
    let mut body = rig(ThrustMotor {
        plane: Some(ThrustPlane {
            axes: Plane::Xz,
            at: 0.0,
            spring: None,
        }),
        ..ThrustMotor::default()
    });
    for _ in 0..400 {
        body.drive(face([1.0, 5.0, 0.0]));
    }
    assert!(angle_between(body.forward(), [1.0, 0.0, 0.0]) < 1e-3);
}

#[test]
fn thrust_a_desired_velocity_is_reached_and_held() {
    let mut body = rig(ThrustMotor {
        acceleration: 50.0,
        ..ThrustMotor::default()
    });
    let intent = ThrustIntent {
        linear: ThrustLinear::Velocity([0.0, 0.0, -10.0]),
        ..ThrustIntent::default()
    };
    for _ in 0..90 {
        body.drive(intent);
    }
    for _ in 0..30 {
        let report = body.drive(intent);
        assert!(
            (report.velocity[2] + 10.0).abs() < 1e-3,
            "{:?}",
            report.velocity
        );
    }
}

#[test]
fn thrust_a_desired_sideways_velocity_is_unreachable_without_strafe() {
    let mut body = rig(ThrustMotor::default());
    let intent = ThrustIntent {
        linear: ThrustLinear::Velocity([5.0, 0.0, 0.0]),
        ..ThrustIntent::default()
    };
    for _ in 0..60 {
        assert_eq!(body.drive(intent).velocity[0], 0.0);
    }
    let mut strafing = rig(ThrustMotor {
        strafe_acceleration: 40.0,
        ..ThrustMotor::default()
    });
    let mut report = ThrustReport::default();
    for _ in 0..60 {
        report = strafing.drive(intent);
    }
    assert!(
        (report.velocity[0] - 5.0).abs() < 1e-3,
        "{:?}",
        report.velocity
    );
}

#[test]
fn thrust_a_velocity_the_game_wrote_carries_on() {
    let mut body = rig(ThrustMotor {
        drag: 0.0,
        ..ThrustMotor::default()
    });
    body.set_velocity([0.0, 0.0, -8.0]);
    let start = body.pose().translation;
    for _ in 0..10 {
        let report = body.drive(ThrustIntent::default());
        assert!((report.speed - 8.0).abs() < 1e-4);
    }
    let moved = start[2] - body.pose().translation[2];
    assert!((moved - 80.0 * dt()).abs() < 1e-3, "{moved}");
}

#[test]
fn thrust_a_held_clock_changes_no_bits_of_pose_or_velocity() {
    let mut body = rig(ThrustMotor::default());
    body.set_velocity([0.0, 0.0, -8.0]);
    body.drive(thrust(1.0));
    let (pose, velocity) = (body.pose(), body.velocity());
    body.fold(None, true);
    let report = move_thrust::<TestPose>(&mut body.world, body.body, thrust(1.0)).unwrap();
    body.run();
    assert_eq!(report.moved, [0.0; 3]);
    assert_eq!(report.velocity, velocity.linear);
    assert_eq!(bits(body.pose().translation), bits(pose.translation));
    assert_eq!(
        body.pose().rotation.map(f32::to_bits),
        pose.rotation.map(f32::to_bits)
    );
    assert_eq!(bits(body.velocity().linear), bits(velocity.linear));
}

fn physics(body: &Rig) -> &PhysicsWorld {
    body.world.resource::<PhysicsWorld>().unwrap()
}

#[test]
fn thrust_report_is_kept_for_the_tick_of_the_call_only() {
    let mut body = rig(ThrustMotor::default());
    assert!(physics(&body).thrust_report(body.body).is_none());
    let returned = body.drive(thrust(1.0));
    assert_eq!(physics(&body).thrust_report(body.body), Some(&returned));
    body.tick();
    assert!(physics(&body).thrust_report(body.body).is_none());
}

#[test]
fn thrust_report_of_a_held_clock_is_stored_with_nothing_moved() {
    let mut body = rig(ThrustMotor::default());
    body.set_velocity([0.0, 0.0, -8.0]);
    body.fold(None, true);
    let returned = move_thrust::<TestPose>(&mut body.world, body.body, thrust(1.0)).unwrap();
    body.run();
    let stored = physics(&body).thrust_report(body.body).expect("stored");
    assert_eq!(stored, &returned);
    assert_eq!(stored.velocity, [0.0, 0.0, -8.0]);
    assert_eq!(stored.moved, [0.0; 3]);
    assert!(stored.contacts.is_empty());
}

#[test]
fn thrust_reports_never_reach_the_snapshot_bytes() {
    let mut body = rig(ThrustMotor::default());
    body.drive(thrust(1.0));
    let live = physics(&body).to_bytes().unwrap();
    let restored = PhysicsWorld::from_bytes(&live, TickRate::DEFAULT).unwrap();
    assert!(physics(&body).thrust_report(body.body).is_some());
    assert!(restored.thrust_report(body.body).is_none());
    assert_eq!(restored.to_bytes().unwrap(), live);
}

#[test]
fn thrust_a_half_clock_scale_halves_the_tick() {
    let motor = ThrustMotor {
        acceleration: 10.0,
        drag: 0.0,
        ..ThrustMotor::default()
    };
    let mut body = rig(motor);
    body.fold(Some(0.5), false);
    let report = move_thrust::<TestPose>(&mut body.world, body.body, thrust(1.0)).unwrap();
    body.run();
    assert!(
        (report.speed - 10.0 * dt() * 0.5).abs() < 1e-6,
        "{}",
        report.speed
    );
}

/// The call's error, after checking it wrote no pose and no `Velocity`.
fn refused(body: &mut Rig, intent: ThrustIntent) -> ThrustError {
    let pose_text = |body: &Rig| format!("{:?}", body.world.get::<TestPose>(body.body).unwrap());
    let pose = pose_text(body);
    let velocity = body.world.get::<Velocity>(body.body).unwrap().copied();
    let error = move_thrust::<TestPose>(&mut body.world, body.body, intent).unwrap_err();
    assert_eq!(pose_text(body), pose, "{error}");
    assert_eq!(
        body.world.get::<Velocity>(body.body).unwrap().copied(),
        velocity,
        "{error}"
    );
    assert!(!error.to_string().is_empty());
    error
}

#[test]
fn thrust_a_missing_motor_or_pose_is_refused() {
    let mut body = rig(ThrustMotor::default());
    body.world.remove::<ThrustMotor>(body.body).unwrap();
    assert_eq!(
        refused(&mut body, thrust(1.0)),
        ThrustError::NoMotor(body.body)
    );
    body.world
        .insert(body.body, ThrustMotor::default())
        .unwrap();
    body.world.remove::<TestPose>(body.body).unwrap();
    assert_eq!(
        refused(&mut body, thrust(1.0)),
        ThrustError::NoPose(body.body)
    );
}

#[test]
fn thrust_a_parented_motor_is_refused() {
    let mut body = rig(ThrustMotor::default());
    let anchor = body.world.spawn();
    body.world.insert(body.body, Parent(anchor)).unwrap();
    assert_eq!(
        refused(&mut body, thrust(1.0)),
        ThrustError::Parented(body.body)
    );
}

#[test]
fn thrust_an_unusable_collider_is_refused() {
    let cases: [(Option<Collider>, &str); 5] = [
        (None, "has no Collider"),
        (
            Some(Collider {
                body: Body::new_static(),
                ..kinematic_collider()
            }),
            "has a Collider that is not kinematic",
        ),
        (
            Some(Collider {
                sensor: true,
                ..kinematic_collider()
            }),
            "has a Collider that is a sensor",
        ),
        (
            Some(Collider {
                shape: Shape::Circle { radius: 0.5 },
                ..kinematic_collider()
            }),
            "has a Collider shape a thrust motor cannot use",
        ),
        (Some(kinematic_collider()), "also has a CharacterMotor"),
    ];
    for (collider, reason) in cases {
        let mut body = rig(ThrustMotor::default());
        body.world.remove::<Collider>(body.body).unwrap();
        if let Some(collider) = collider {
            body.world.insert(body.body, collider).unwrap();
        }
        if reason == "also has a CharacterMotor" {
            body.world
                .insert(body.body, CharacterMotor::default())
                .unwrap();
        }
        assert_eq!(
            refused(&mut body, thrust(1.0)),
            ThrustError::NoCollider {
                entity: body.body,
                reason
            }
        );
    }
}

#[test]
fn thrust_an_out_of_range_motor_names_its_field() {
    let mut body = rig(ThrustMotor {
        drag: -1.0,
        ..ThrustMotor::default()
    });
    match refused(&mut body, thrust(1.0)) {
        ThrustError::InvalidMotor { reason, .. } => {
            assert!(reason.starts_with("/drag"), "{reason}")
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn thrust_non_finite_inputs_are_refused() {
    let mut body = rig(ThrustMotor::default());
    let bad = ThrustIntent {
        turn: ThrustTurn::Face {
            direction: [0.0, 0.0, -1.0],
            up: Some([f32::NAN, 0.0, 0.0]),
        },
        ..ThrustIntent::default()
    };
    let what = |error: ThrustError| match error {
        ThrustError::NonFinite { what, .. } => what,
        other => panic!("{other:?}"),
    };
    assert_eq!(what(refused(&mut body, bad)), "intent");
    body.set_velocity([f32::INFINITY, 0.0, 0.0]);
    assert_eq!(what(refused(&mut body, thrust(1.0))), "Velocity");
    body.set_velocity([0.0; 3]);
    body.world
        .get_mut::<TestPose>(body.body)
        .unwrap()
        .unwrap()
        .translation[0] = f32::NAN;
    assert_eq!(what(refused(&mut body, thrust(1.0))), "pose");
}

#[test]
fn thrust_the_first_tick_has_no_physics_world() {
    let mut world = World::new();
    let body = world.spawn();
    world.insert(body, TestPose::default()).unwrap();
    world.insert(body, kinematic_collider()).unwrap();
    world.insert(body, ThrustMotor::default()).unwrap();
    assert_eq!(
        move_thrust::<TestPose>(&mut world, body, thrust(1.0)).unwrap_err(),
        ThrustError::NoPhysicsWorld
    );
    assert!(world.get::<Velocity>(body).unwrap().is_none());
}

#[test]
fn thrust_a_second_call_in_one_tick_is_refused() {
    let mut body = rig(ThrustMotor::default());
    body.fold(None, false);
    move_thrust::<TestPose>(&mut body.world, body.body, thrust(1.0)).unwrap();
    assert_eq!(
        refused(&mut body, thrust(1.0)),
        ThrustError::AlreadyMoved(body.body)
    );
    body.run();
    body.drive(thrust(1.0));
}

fn rotation_bits(body: &Rig) -> [u32; 4] {
    body.pose().rotation.map(f32::to_bits)
}

#[test]
fn thrust_coasting_never_changes_the_rotation_bits() {
    let uneven = euler_xyz_degrees_to_quat([13.0, 47.0, -29.0]);
    for plane in [
        None,
        Some(ThrustPlane {
            axes: Plane::Xz,
            at: 0.0,
            spring: None,
        }),
        Some(ThrustPlane {
            axes: Plane::Xy,
            at: 0.0,
            spring: None,
        }),
    ] {
        let mut body = rig_at(
            ThrustMotor {
                plane,
                ..ThrustMotor::default()
            },
            TestPose {
                translation: [0.0; 3],
                rotation: uneven,
            },
        );
        body.set_velocity([1.0, 0.0, -2.0]);
        // One tick snaps a planar pose onto its plane; a free body is already where it stays.
        body.drive(ThrustIntent::default());
        let settled = rotation_bits(&body);
        for _ in 0..10_000 {
            body.drive(ThrustIntent::default());
            assert_eq!(rotation_bits(&body), settled, "{plane:?}");
        }
    }
}

fn spin_rate() -> f32 {
    120.0_f32.to_radians()
}

#[test]
fn thrust_rates_with_turn_acceleration_ramp_up_and_back_down() {
    let accel = 360.0_f32;
    let step = accel.to_radians() * dt();
    let mut body = rig(ThrustMotor {
        turn_rate_deg: 120.0,
        turn_acceleration_deg: Some(accel),
        ..ThrustMotor::default()
    });
    let mut previous = 0.0;
    for _ in 0..90 {
        let omega = body.drive(yaw(1.0)).angular_velocity[1];
        assert!(omega - previous <= step + 1e-5, "{previous} -> {omega}");
        previous = omega;
    }
    assert!((previous - spin_rate()).abs() < 1e-4, "{previous}");
    for _ in 0..90 {
        let omega = body.drive(yaw(0.0)).angular_velocity[1];
        assert!(previous - omega <= step + 1e-5, "{previous} -> {omega}");
        previous = omega;
    }
    assert_eq!(previous, 0.0);
}

#[test]
fn thrust_facing_while_spinning_the_wrong_way_settles_with_bounded_changes() {
    let accel = 360.0_f32;
    let bound = 1.2 * accel.to_radians() * dt();
    let mut body = rig(ThrustMotor {
        turn_rate_deg: 180.0,
        turn_acceleration_deg: Some(accel),
        ..ThrustMotor::default()
    });
    let goal = normalized([-1.0, 0.0, -1.0]);
    let mut previous = [0.0, -10.0, 0.0];
    body.world
        .insert(
            body.body,
            Velocity {
                linear: [0.0; 3],
                angular: previous,
            },
        )
        .unwrap();
    for _ in 0..2000 {
        let omega = body.drive(face(goal)).angular_velocity;
        let change = length([
            omega[0] - previous[0],
            omega[1] - previous[1],
            omega[2] - previous[2],
        ]);
        assert!(change <= bound + 1e-4, "{previous:?} -> {omega:?}");
        previous = omega;
    }
    assert!(angle_between(body.forward(), goal) < 1e-3);
}
