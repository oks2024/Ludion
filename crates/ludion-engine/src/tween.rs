//! World motion: [`tween_sample`], the closed form of a [`Tween`], and the draw-time overrides
//! extract applies from it. Nothing here writes the world, so a tween never reaches the world hash.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::time::TickRate;
use ludion_ecs::{World, is_presentation};

use crate::components::{
    Mesh, MeshSource, Playhead, Sprite, Transform, Tween, TweenClock, TweenField, TweenTrack,
    UiEase, UiTweenRepeat,
};
use crate::diagnostics::Diagnostics;
use crate::entity_list::EntityList;
use crate::hierarchy::{WorldAffines, level_trs};

/// How far through its curve a track is `elapsed_ticks` (`>= 0`) after its `start`: `0..=1`, before
/// easing. Arithmetic only, no transcendentals.
pub(crate) fn track_progress(
    elapsed_ticks: f64,
    duration: f32,
    repeat: UiTweenRepeat,
    rate: TickRate,
) -> f32 {
    if duration <= 0.0 {
        return 1.0;
    }
    let t = elapsed_ticks * rate.seconds_per_tick() / f64::from(duration);
    let u = match repeat {
        UiTweenRepeat::Once => t.min(1.0),
        UiTweenRepeat::Loop => t - t.floor(),
        UiTweenRepeat::PingPong => {
            let m = t - (t * 0.5).floor() * 2.0;
            if m <= 1.0 { m } else { 2.0 - m }
        }
    };
    u as f32
}

/// The first `arity` lanes of `from` toward `to` at progress `u` under `ease`; exactly `to` from
/// `u >= 1`. The snap tests `u`, not the eased value, which `out_back` takes past 1 mid-curve.
pub(crate) fn lerp_lanes(from: &[f32], to: &[f32], u: f32, ease: UiEase, arity: usize) -> [f32; 4] {
    let eased = ease.apply(u);
    let mut lanes = [0.0; 4];
    for (i, lane) in lanes.iter_mut().enumerate().take(arity) {
        let from = from.get(i).copied().unwrap_or(0.0);
        let to = to.get(i).copied().unwrap_or(0.0);
        *lane = if u >= 1.0 {
            to
        } else {
            from + (to - from) * eased
        };
    }
    lanes
}

/// The value of `field` at clock position `at_ticks`, or `None` when no track names the field. The
/// first [`TweenField::arity`] lanes of the result are meaningful.
///
/// Before the field's first `start` the value is that track's `from`. Otherwise the track with the
/// latest `start <= at_ticks` plays, measured `(at_ticks - start)` ticks in: `once` holds `to` after
/// its end, `loop` and `ping_pong` keep cycling, `duration: 0` is `to` from `start` on. So an earlier
/// track holds its end value until the next one starts, and a later `start` cuts off a track that
/// overlaps it. The result depends on `at_ticks` alone, so playing forward, jumping and rewinding
/// agree bit for bit.
///
/// # Example
///
/// ```
/// use ludion_components::tween::{Tween, TweenField};
/// use ludion_core::time::TickRate;
/// use ludion_engine::tween::tween_sample;
///
/// let tween: Tween = serde_json::from_value(serde_json::json!({
///     "tracks": [{ "field": "flash", "from": [0.0], "to": [1.0], "duration": 1.0 }]
/// })).unwrap();
/// let rate = TickRate::DEFAULT; // 60 Hz
/// assert_eq!(tween_sample(&tween, TweenField::Flash, 30.0, rate).unwrap()[0], 0.5);
/// assert_eq!(tween_sample(&tween, TweenField::Color, 30.0, rate), None);
/// ```
pub fn tween_sample(
    tween: &Tween,
    field: TweenField,
    at_ticks: f64,
    rate: TickRate,
) -> Option<[f32; 4]> {
    let mut first: Option<&TweenTrack> = None;
    let mut active: Option<&TweenTrack> = None;
    for track in tween.tracks.iter().filter(|track| track.field == field) {
        if first.is_none_or(|first| track.start < first.start) {
            first = Some(track);
        }
        if track.start as f64 <= at_ticks && active.is_none_or(|a| track.start >= a.start) {
            active = Some(track);
        }
    }
    let (track, u) = match active {
        Some(track) => {
            let elapsed = at_ticks - track.start as f64;
            (
                track,
                track_progress(elapsed, track.duration, track.repeat, rate),
            )
        }
        None => (first?, 0.0),
    };
    Some(lerp_lanes(
        &track.from,
        &track.to,
        u,
        track.ease,
        field.arity(),
    ))
}

/// The instants a frame's tweens are sampled at, in ticks.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TweenClocks {
    /// The sim tick.
    pub(crate) real: f64,
    /// The gameplay instant, fractions included.
    pub(crate) game: f64,
    pub(crate) rate: TickRate,
}

impl TweenClocks {
    /// The position `tween` is sampled at; `None` when its playhead does not resolve.
    fn position(&self, world: &World, tween: &Tween) -> Option<f64> {
        match tween.clock {
            TweenClock::Real => Some(self.real),
            TweenClock::Game => Some(self.game),
            TweenClock::Playhead(id) => playhead_at(world, id),
        }
    }
}

fn playhead_at(world: &World, id: EntityId) -> Option<f64> {
    let playhead = world.get::<Playhead>(id).ok().flatten()?;
    Some(playhead.at).filter(|at| at.is_finite())
}

/// Poses every entity whose [`Tween`] animates its transform, so what hangs below it follows. Runs
/// before the batch's first lookup, and before the poses that override it. With `sim_only`, a tween
/// clocked by a presentation playhead is skipped, so a sim query never reads presentation state.
pub(crate) fn pose(
    world: &World,
    ids: &EntityList,
    clocks: TweenClocks,
    sim_only: bool,
    poses: &mut WorldAffines,
) {
    if world.component_count::<Tween>() == 0 {
        return;
    }
    for (_, id) in ids.with::<Tween>(world) {
        let Some(tween) = world.get::<Tween>(id).ok().flatten() else {
            continue;
        };
        if sim_only && matches!(tween.clock, TweenClock::Playhead(p) if is_presentation(p)) {
            continue;
        }
        let Some(at) = clocks.position(world, tween) else {
            continue;
        };
        let sample =
            |field| tween_sample(tween, field, at, clocks.rate).map(|[x, y, z, _]| [x, y, z]);
        let translation = sample(TweenField::Translation);
        let rotation = sample(TweenField::Rotation);
        let scale = sample(TweenField::Scale);
        if translation.is_none() && rotation.is_none() && scale.is_none() {
            continue;
        }
        let mut transform = world
            .get::<Transform>(id)
            .ok()
            .flatten()
            .copied()
            .unwrap_or_default();
        transform.translation = translation.unwrap_or(transform.translation);
        transform.rotation = rotation.unwrap_or(transform.rotation);
        transform.scale = scale.unwrap_or(transform.scale);
        poses.set_posed(id, level_trs(&transform));
    }
}

/// The `Sprite.color` and `Sprite.flash` that `id`'s [`Tween`] draws in place of the stored ones.
pub(crate) fn sprite(
    world: &World,
    id: EntityId,
    clocks: TweenClocks,
) -> (Option<[f32; 4]>, Option<f32>) {
    let Some(tween) = world.get::<Tween>(id).ok().flatten() else {
        return (None, None);
    };
    let Some(at) = clocks.position(world, tween) else {
        return (None, None);
    };
    (
        tween_sample(tween, TweenField::Color, at, clocks.rate),
        tween_sample(tween, TweenField::Flash, at, clocks.rate).map(|v| v[0]),
    )
}

/// What `id`'s [`Tween`] draws in place of its `Mesh`'s stored color, flash and emissive.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MeshTween {
    pub(crate) color: Option<[f32; 4]>,
    pub(crate) flash: Option<f32>,
    pub(crate) emissive: Option<f32>,
}

/// The [`MeshTween`] of `id`. A `Sprite` on the entity keeps `color` and `flash`.
pub(crate) fn mesh(world: &World, id: EntityId, clocks: TweenClocks) -> MeshTween {
    if world.component_count::<Tween>() == 0 {
        return MeshTween::default();
    }
    let Some(tween) = world.get::<Tween>(id).ok().flatten() else {
        return MeshTween::default();
    };
    let Some(at) = clocks.position(world, tween) else {
        return MeshTween::default();
    };
    let sample = |field| tween_sample(tween, field, at, clocks.rate);
    let sprite = world.get::<Sprite>(id).ok().flatten().is_some();
    MeshTween {
        color: sample(TweenField::Color).filter(|_| !sprite),
        flash: sample(TweenField::Flash).filter(|_| !sprite).map(|v| v[0]),
        emissive: sample(TweenField::Emissive).map(|v| v[0]),
    }
}

/// Latches `L2311` for an `emissive` track on a mesh that authors its own material, where the shader
/// reads the vertex material and not the instance's. Call it for such an instance of `id`'s `Mesh`.
pub(crate) fn report_inert_emissive(
    world: &World,
    id: EntityId,
    degraded: &mut Vec<(String, Diagnostic)>,
) {
    if world.component_count::<Tween>() == 0 {
        return;
    }
    let emissive = world.get::<Tween>(id).ok().flatten().is_some_and(|tween| {
        tween
            .tracks
            .iter()
            .any(|track| track.field == TweenField::Emissive)
    });
    if !emissive {
        return;
    }
    let mut key = crate::diagnostics::offender_key(world, id);
    key.push_str("/tween-emissive");
    let latched = world
        .resource::<Diagnostics>()
        .is_some_and(|seen| seen.is_latched(code::TWEEN_FIELD_UNSUPPORTED, &key));
    if latched {
        return;
    }
    let sculpt = world
        .get::<Mesh>(id)
        .ok()
        .flatten()
        .is_some_and(|mesh| matches!(mesh.shape, MeshSource::Sculpt(_)));
    let (cause, fix) = if sculpt {
        (
            "a sculpt always authors its material",
            "drive the glow with `flash` toward an HDR `flash_color`",
        )
    } else {
        (
            "a palette or document sets `roughness`, `metallic`, `emissive` or `porosity`",
            "drop those fields (or put the glow in the palette), or drive it with `flash` toward \
             an HDR `flash_color`",
        )
    };
    degraded.push((
        key,
        Diagnostic::new(
            code::TWEEN_FIELD_UNSUPPORTED,
            format!(
                "{id}'s `Tween` `emissive` track has no effect: its mesh authors its own material \
                 ({cause}); the track is skipped"
            ),
        )
        .with_help(format!("{fix}; `ludion explain L2311`")),
    ));
}

/// `a`, `a` and `b`, or `a`, `b` and `c`, each backquoted.
fn listed(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => quoted.concat(),
    }
}

/// Latches the tweens extract does not apply: an unresolved playhead (`L2310`), and tracks with no
/// component to apply to (`L2311`) — `color`/`flash` without a `Sprite` or a `Mesh`, `emissive`
/// without a `Mesh`. The key names the entity, so each reports once.
pub(crate) fn report(world: &World, ids: &EntityList, degraded: &mut Vec<(String, Diagnostic)>) {
    if world.component_count::<Tween>() == 0 {
        return;
    }
    for (_, id) in ids.with::<Tween>(world) {
        let Some(tween) = world.get::<Tween>(id).ok().flatten() else {
            continue;
        };
        if let TweenClock::Playhead(playhead) = tween.clock
            && playhead_at(world, playhead).is_none()
        {
            let key = crate::diagnostics::offender_key(world, id);
            degraded.push((
                format!("{key}/tween-playhead"),
                Diagnostic::new(
                    code::TWEEN_PLAYHEAD_UNRESOLVED,
                    format!(
                        "{id}'s `Tween` clock names {playhead}, which has no finite `Playhead`; \
                         the stored values are drawn"
                    ),
                )
                .with_help(
                    "point the clock at a live entity with a `Playhead`; `ludion explain L2310`",
                ),
            ));
        }
        let has = |field| tween.tracks.iter().any(|track| track.field == field);
        let has_sprite = world.get::<Sprite>(id).ok().flatten().is_some();
        let has_mesh = world.get::<Mesh>(id).ok().flatten().is_some();
        let tintable = has_sprite || has_mesh;
        let unapplied: Vec<&str> = [
            (TweenField::Color, "color", tintable),
            (TweenField::Flash, "flash", tintable),
            (TweenField::Emissive, "emissive", has_mesh),
        ]
        .into_iter()
        .filter(|&(field, _, applies)| !applies && has(field))
        .map(|(_, name, _)| name)
        .collect();
        if !unapplied.is_empty() {
            let fields = listed(&unapplied);
            let key = crate::diagnostics::offender_key(world, id);
            degraded.push((
                format!("{key}/tween-field"),
                Diagnostic::new(
                    code::TWEEN_FIELD_UNSUPPORTED,
                    format!(
                        "{id} carries a `Tween` track on {fields} with nothing to apply it to; \
                         the track is skipped"
                    ),
                )
                .with_help(
                    "`color` and `flash` need a `Sprite` or a `Mesh`, `emissive` a `Mesh`; \
                     `ludion explain L2311`",
                ),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn tween(tracks: serde_json::Value) -> Tween {
        serde_json::from_value(json!({ "tracks": tracks })).expect("a tween")
    }

    /// `flash` at `at` ticks, 60 Hz.
    fn flash(tween: &Tween, at: f64) -> Option<f32> {
        tween_sample(tween, TweenField::Flash, at, TickRate::DEFAULT).map(|v| v[0])
    }

    #[test]
    fn one_track_holds_from_before_its_start_and_to_after_its_end() {
        let tween = tween(json!([
            { "field": "flash", "from": [2.0], "to": [6.0], "start": 60, "duration": 1.0 }
        ]));
        assert_eq!(flash(&tween, -100.0), Some(2.0));
        assert_eq!(flash(&tween, 59.5), Some(2.0));
        assert_eq!(flash(&tween, 60.0), Some(2.0));
        assert_eq!(flash(&tween, 90.0), Some(4.0));
        assert_eq!(flash(&tween, 120.0), Some(6.0));
        assert_eq!(flash(&tween, 10_000.0), Some(6.0));
    }

    #[test]
    fn a_fractional_position_samples_between_ticks() {
        let tween = tween(json!([
            { "field": "flash", "from": [0.0], "to": [1.0], "duration": 1.0 }
        ]));
        assert_eq!(flash(&tween, 7.5), Some(0.125));
    }

    #[test]
    fn a_track_holds_until_the_next_starts_whatever_the_list_order() {
        let tween = tween(json!([
            { "field": "flash", "from": [10.0], "to": [20.0], "start": 120, "duration": 1.0 },
            { "field": "flash", "from": [0.0], "to": [1.0], "duration": 1.0 },
        ]));
        assert_eq!(flash(&tween, -1.0), Some(0.0));
        assert_eq!(flash(&tween, 90.0), Some(1.0));
        assert_eq!(flash(&tween, 120.0), Some(10.0));
        assert_eq!(flash(&tween, 150.0), Some(15.0));
    }

    #[test]
    fn a_later_start_cuts_off_an_overlapping_track() {
        let tween = tween(json!([
            { "field": "flash", "from": [0.0], "to": [1.0], "duration": 2.0 },
            { "field": "flash", "from": [5.0], "to": [5.0], "start": 60 },
        ]));
        assert_eq!(flash(&tween, 30.0), Some(0.25));
        assert_eq!(flash(&tween, 60.0), Some(5.0));
        assert_eq!(flash(&tween, 120.0), Some(5.0));
    }

    #[test]
    fn a_loop_cycles_until_the_next_start() {
        let tween = tween(json!([
            { "field": "flash", "from": [0.0], "to": [1.0], "duration": 1.0, "repeat": "loop" },
            { "field": "flash", "from": [9.0], "to": [9.0], "start": 600 },
        ]));
        assert_eq!(flash(&tween, 315.0), Some(0.25));
        assert_eq!(flash(&tween, 600.0), Some(9.0));
    }

    #[test]
    fn a_zero_duration_is_to_from_its_start() {
        let tween = tween(json!([
            { "field": "flash", "from": [0.0], "to": [1.0], "start": 10, "duration": 0.0 }
        ]));
        assert_eq!(flash(&tween, 9.9), Some(0.0));
        assert_eq!(flash(&tween, 10.0), Some(1.0));
    }

    #[test]
    fn out_back_overshoots_to_mid_curve_and_ends_on_it() {
        let tween = tween(json!([
            { "field": "flash", "from": [0.0], "to": [1.0], "duration": 1.0, "ease": "out_back" }
        ]));
        assert!(flash(&tween, 48.0).is_some_and(|v| v > 1.0));
        assert_eq!(flash(&tween, 60.0), Some(1.0));
    }

    /// `L1640` refuses this at load; a `Tween` built in Rust reaches the sampler with it.
    #[test]
    fn a_duplicate_start_plays_the_later_entry_but_holds_the_earlier_from_before_it() {
        let tween = tween(json!([
            { "field": "flash", "from": [1.0], "to": [2.0], "start": 60 },
            { "field": "flash", "from": [5.0], "to": [6.0], "start": 60 },
        ]));
        assert_eq!(flash(&tween, 0.0), Some(1.0));
        assert_eq!(flash(&tween, 60.0), Some(5.0));
        assert_eq!(flash(&tween, 120.0), Some(6.0));
    }

    #[test]
    fn an_emissive_track_samples_one_lane() {
        let tween = tween(json!([
            { "field": "emissive", "from": [0.0], "to": [4.0], "duration": 1.0 }
        ]));
        assert_eq!(
            tween_sample(&tween, TweenField::Emissive, 30.0, TickRate::DEFAULT),
            Some([2.0, 0.0, 0.0, 0.0])
        );
    }

    #[test]
    fn a_field_without_a_track_samples_nothing() {
        let tween = tween(json!([{ "field": "flash", "from": [0.0], "to": [1.0] }]));
        assert_eq!(
            tween_sample(&tween, TweenField::Translation, 0.0, TickRate::DEFAULT),
            None
        );
    }
}
