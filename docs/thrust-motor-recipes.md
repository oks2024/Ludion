---
description: Thrust motor recipes — level flight, moving surfaces, the side view, contact effects
---

# Thrust motor: recipes

**Scope:** short patterns over `move_thrust`. The motor, its tunables and its contacts are `ludion docs thrust-motor`; the plane, spring and `MotorLean` are `ludion docs thrust-motor-pivot`.

## Free 3D, staying level

For a body with no `plane` that hovers or flies upright. The motor feels no gravity, so hovering needs no thrust. `Face` with a zero `direction` holds the heading and ignores `up`: a tilted body stays tilted. To level it, pass the body's own nose, flattened, as `direction`:

```rust
use ludion::prelude::*;

/// A turn that levels `body`: the top comes to +Y, the nose keeps about its compass heading.
fn level(world: &World, body: EntityId) -> ThrustTurn {
    let Ok(Some(pose)) = world.get::<Transform>(body) else {
        return ThrustTurn::default();
    };
    let rotation = math::euler_xyz_degrees_to_quat(pose.rotation);
    let nose = math::quat_rotate(rotation, [0.0, 0.0, -1.0]);
    ThrustTurn::Face {
        direction: [nose[0], 0.0, nose[2]],
        up: Some([0.0, 1.0, 0.0]),
    }
}
```

`Face` replaces `Rates` for that tick. To steer, turn `direction` about +Y before passing it. The heading drifts a few degrees while a large tilt comes out. With the nose straight up or down there is no compass heading to keep: the body may stay as it is or level to an arbitrary heading. Pass a direction of your own there.

## Riding a moving surface

For a body that floats or skims on a surface a game computes. A system writes `plane.at` from the surface height each tick, before the `move_thrust` call:

```rust
use ludion::prelude::*;

/// The surface's height at `x` after `t` seconds: a 0.5 m wave with a 4 s period.
fn surface(x: f32, t: f32) -> f32 {
    0.5 * math::sin(0.3 * x - std::f32::consts::FRAC_PI_2 * t)
}

/// Holds every plane body 0.5 m above the surface under it.
fn ride(world: &mut World, ctx: &SystemCtx) {
    let t = ctx.game_instant.seconds() as f32;
    let mut bodies: Vec<EntityId> = world
        .query_ids::<(&ThrustMotor,)>()
        .map(|(id, _)| id)
        .collect();
    bodies.sort();
    for body in bodies {
        let x = match world.get::<Transform>(body) {
            Ok(Some(pose)) => pose.translation[0],
            _ => continue,
        };
        if let Ok(Some(motor)) = world.get_mut::<ThrustMotor>(body)
            && let Some(plane) = &mut motor.plane
        {
            plane.at = surface(x, t) + 0.5;
        }
    }
}

fn main() -> std::process::ExitCode {
    // Register the system that calls `move_thrust` after this one.
    ludion::run(
        Engine::builder()
            .system("ride", ride)
            .query::<(&mut ThrustMotor,)>()
            .query::<(&Transform,)>(),
    )
}
```

The hard lock (no `spring`) sits exactly on the surface; a stiff spring rides it. For a body at rest on the wave above, a spring lags by 0.35 m at `response` 4, 0.19 m at 8 and 0.08 m at 20; a body moving across it meets the wave faster and lags more.

The body does not pitch with the wave. `MotorLean` overwrites its pivot's rotation, so write wave pitch on a pivot of the game's own.

## Side or top view on `axes: xy`

For a game seen along Z. Heading 0 points the nose at `+Y`, and the body's top faces `+Z`. Orient the mesh so its front is local `-Z` and its top local `+Y`, as for any thrust body; the plane stands it up.

## Damage and scrape sounds from contacts

A sliding body touches in pulses: up to about 0.1 s can pass between contacts at light pressure. Hold a scrape for 0.15 s of game time after the last contact, and deal damage from `impact_speed` above a threshold, never per contact tick.

```rust
use ludion::prelude::*;

/// The closing speed, in m/s, below which a contact does no damage.
const HARMLESS: f32 = 3.0;
/// How long, in seconds of game time, a scrape lasts after the last contact.
const SCRAPE_HOLD: f32 = 0.15;

/// One body's contact effects.
#[derive(Default)]
struct Wear {
    damage: f32,
    scrape: f32,
}

impl Wear {
    /// Feed it each tick's report with `ctx.game_dt`.
    fn tick(&mut self, report: &ThrustReport, game_dt: f32) {
        self.scrape = (self.scrape - game_dt).max(0.0);
        if !report.contacts.is_empty() {
            self.scrape = SCRAPE_HOLD;
        }
        let hardest = report
            .contacts
            .iter()
            .fold(0.0_f32, |top, contact| top.max(contact.impact_speed));
        self.damage += (hardest - HARMLESS).max(0.0);
    }

    fn scraping(&self) -> bool {
        self.scrape > 0.0
    }
}
```

Damage is sim state: keep it in a registered component, so it is in `WorldHash` and the snapshot. The scrape hold only drives presentation.

## Next

- `ludion docs thrust-motor` — the loop, intents, contacts, diagnostics.
- `ludion docs thrust-motor-pivot` — the sprung plane and `MotorLean`.
