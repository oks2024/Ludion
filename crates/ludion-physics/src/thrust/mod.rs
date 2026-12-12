//! The thrust motor: a kinematic body that moves by thrust, drag and turn rate, and the
//! `move_thrust` that drives it.

mod component;
mod contact;
mod integrate;
mod lean;
mod mover;
mod report;

pub use component::{
    ThrustCollision, ThrustIntent, ThrustLinear, ThrustMotor, ThrustMotorState, ThrustPlane,
    ThrustSpring, ThrustTurn,
};
pub use lean::{MotorLean, MotorLeanState, lean_step, motor_lean_fault};
pub use mover::{move_thrust, thrust_collider_fault, thrust_motor_fault};
pub use report::{ThrustContact, ThrustError, ThrustReport};
