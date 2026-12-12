//! **Thrust motor** — the `thrust-motor` gallery scene with its driver: three bodies follow a figure
//! eight round two pillars each, one `ThrustMotor` tuning apiece: grip and a slow turn, strafe and
//! lift, a sprung plane that drifts, hops and bounces.
//!
//! The motor itself is documented by `ludion docs thrust-motor`.
//!
//! The driver is the same code the `thrust_motor` tests run (`tests/common/mod.rs`); this file only
//! hands it to the facade's argv shell, so every host flag works.
//!
//! Open it in a window (from the repo root); add the `--debug-draw` flag with the `thrust` category to
//! draw each body's collider, velocity, heading, contacts and, for a plane, its spring limits:
//!
//! ```text
//! cargo run -p ludion-testkit --example thrust_motor -- --scene examples/gallery/staged/thrust-motor.yaml --window
//! ```

#[path = "../tests/common/mod.rs"]
mod common;

fn main() -> std::process::ExitCode {
    ludion::run(common::thrust_builder())
}
