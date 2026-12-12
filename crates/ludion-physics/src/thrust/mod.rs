//! The thrust motor: a kinematic body that moves by thrust, drag and turn rate, and the
//! `move_thrust` that drives it.

mod component;
mod contact;
mod integrate;
mod mover;
mod report;

pub use component::{
    ThrustCollision, ThrustIntent, ThrustLinear, ThrustMotor, ThrustMotorState, ThrustPlane,
    ThrustTurn,
};
pub use mover::{move_thrust, thrust_collider_fault, thrust_motor_fault};
pub use report::{ThrustContact, ThrustError, ThrustReport};
