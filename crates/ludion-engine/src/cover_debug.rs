//! The host-side `cover` debug-draw view: the places of the world's [`Cover`], read-only.

use ludion_cover::Place;
use ludion_ecs::World;
use ludion_renderer::DebugSegment;

use crate::cover::Cover;
use crate::debug_draw::{COVER, COVER_MOVES, COVER_OPENINGS, COVER_PLACES, DebugPen, pen_lines};

/// One colour per level, lowest first: `low` amber, `high` green. None is a move or opening colour.
pub(crate) const LEVEL_COLORS: [[f32; 4]; 8] = [
    [1.0, 0.6, 0.0, 1.0],
    [0.1, 0.9, 0.2, 1.0],
    [0.55, 0.3, 1.0, 1.0],
    [1.0, 1.0, 0.15, 1.0],
    [1.0, 0.55, 0.7, 1.0],
    [0.0, 0.5, 0.4, 1.0],
    [0.55, 0.32, 0.12, 1.0],
    [0.5, 0.5, 0.5, 1.0],
];
pub(crate) const OPENING_COLOR: [f32; 4] = [0.0, 0.9, 1.0, 1.0];
pub(crate) const LEAN_COLOR: [f32; 4] = [1.0, 0.15, 0.9, 1.0];
pub(crate) const STEP_OUT_COLOR: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
pub(crate) const OVER_COLOR: [f32; 4] = [0.15, 0.35, 1.0, 1.0];
pub(crate) const VAULT_COLOR: [f32; 4] = [1.0, 0.1, 0.1, 1.0];

/// Metres the floor lines sit above the floor.
pub(crate) const COVER_LIFT: f32 = 0.05;

/// The most segments drawn; a place is drawn whole or not at all.
const COVER_MAX_SEGMENTS: usize = 200_000;

/// Which `cover` parts [`debug_lines`] draws.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CoverDebugParts {
    pub(crate) places: bool,
    pub(crate) openings: bool,
    pub(crate) moves: bool,
}

impl CoverDebugParts {
    pub(crate) fn any(self) -> bool {
        self.places || self.openings || self.moves
    }
}

pub(crate) fn debug_lines(world: &World, parts: CoverDebugParts) -> Vec<DebugSegment> {
    world
        .resource::<Cover>()
        .map_or_else(Vec::new, |cover| capped(cover, parts, COVER_MAX_SEGMENTS))
}

fn capped(cover: &Cover, parts: CoverDebugParts, most: usize) -> Vec<DebugSegment> {
    let mut lines = Vec::new();
    let config = cover.config();
    for place in cover.places() {
        let height = config
            .levels
            .get(place.level)
            .map_or(place.height, |l| l.height);
        let drawn = pen_lines(COVER, |pen| {
            if parts.places {
                standing(pen, place, config.radius);
            }
            if parts.openings {
                openings(pen, place, config.radius);
            }
            if parts.moves {
                moves(pen, place, config.radius, height);
            }
        });
        if lines.len() + drawn.len() > most {
            break;
        }
        lines.extend(drawn);
    }
    lines
}

/// The place's right, seen from above, facing the side: the direction from `a` to `b`.
fn right(place: &Place) -> [f32; 2] {
    [-place.facing[1], place.facing[0]]
}

fn shifted(p: [f32; 3], dir: [f32; 2], by: f32) -> [f32; 3] {
    [p[0] + dir[0] * by, p[1], p[2] + dir[1] * by]
}

fn raised(p: [f32; 3], by: f32) -> [f32; 3] {
    [p[0], p[1] + by, p[2]]
}

fn arrow(
    pen: &mut DebugPen<'_>,
    from: [f32; 3],
    dir: [f32; 2],
    long: f32,
    head: f32,
    color: [f32; 4],
) {
    let side = [-dir[1], dir[0]];
    let tip = shifted(from, dir, long);
    let neck = shifted(tip, dir, -head);
    pen.line(from, tip, color)
        .line(tip, shifted(neck, side, head), color)
        .line(tip, shifted(neck, side, -head), color);
}

/// The standing line through the floor points, a post at each end and an arrow toward the side.
fn standing(pen: &mut DebugPen<'_>, place: &Place, radius: f32) {
    let color = LEVEL_COLORS[place.level % LEVEL_COLORS.len()];
    let long = length(place);
    let mut line = vec![raised(place.a, COVER_LIFT)];
    line.extend(place.floor.iter().map(|&[along, y]| {
        let at = place.at(along);
        [at[0], y + COVER_LIFT, at[2]]
    }));
    line.push(raised(place.b, COVER_LIFT));
    pen.path(&line, color);
    for end in [place.a, place.b] {
        pen.line(raised(end, COVER_LIFT), raised(end, place.height), color);
    }
    let middle = raised(place.at(long / 2.0), COVER_LIFT);
    arrow(pen, middle, place.facing, radius, 0.3 * radius, color);
}

/// A rectangle per opening, one `radius` ahead of the standing line.
fn openings(pen: &mut DebugPen<'_>, place: &Place, radius: f32) {
    let ahead = shifted(place.a, place.facing, radius);
    for opening in &place.openings {
        let corner = |along: f32, y: f32| {
            let p = shifted(ahead, right(place), along);
            [p[0], y, p[2]]
        };
        pen.path(
            &[
                corner(opening.from, opening.bottom),
                corner(opening.to, opening.bottom),
                corner(opening.to, opening.top),
                corner(opening.from, opening.top),
                corner(opening.from, opening.bottom),
            ],
            OPENING_COLOR,
        );
    }
}

/// What a body can do from the place: lean and step out at the ends, see over and vault.
fn moves(pen: &mut DebugPen<'_>, place: &Place, radius: f32, level_height: f32) {
    let right = right(place);
    let ends = [(place.a, [-right[0], -right[1]]), (place.b, right)];
    for (k, (end, outward)) in ends.into_iter().enumerate() {
        if place.moves.lean[k] {
            let from = raised(end, level_height);
            arrow(pen, from, outward, radius, 0.3 * radius, LEAN_COLOR);
        }
        if place.moves.step_out[k] {
            let from = raised(end, COVER_LIFT);
            arrow(
                pen,
                from,
                outward,
                1.5 * radius,
                0.3 * radius,
                STEP_OUT_COLOR,
            );
        }
    }
    for &[from, to] in &place.moves.over {
        let ends = [from, to].map(|along| raised(place.at(along), place.height));
        pen.line(ends[0], ends[1], OVER_COLOR);
        for end in ends {
            pen.line(end, shifted(end, place.facing, radius * 0.5), OVER_COLOR);
        }
    }
    for vault in &place.moves.vaults {
        let count = vault.points.len();
        let mut shown = vec![0, count / 2, count.saturating_sub(1)];
        shown.dedup();
        for point in shown.into_iter().filter_map(|i| vault.points.get(i)) {
            let spot = raised(place.at(point.along), COVER_LIFT);
            let landing = raised(point.landing, COVER_LIFT);
            pen.path(
                &[
                    spot,
                    [spot[0], point.top, spot[2]],
                    [landing[0], point.top, landing[2]],
                    landing,
                ],
                VAULT_COLOR,
            );
        }
    }
}

fn length(place: &Place) -> f32 {
    let [dx, dz] = [place.b[0] - place.a[0], place.b[2] - place.a[2]];
    ludion_core::math::sqrt(dx * dx + dz * dz)
}

fn has_moves(place: &Place) -> bool {
    let moves = &place.moves;
    moves.lean.contains(&true)
        || moves.step_out.contains(&true)
        || !moves.over.is_empty()
        || !moves.vaults.is_empty()
}

/// The `cover` parts with something to draw, for `drawn`; `cover` itself when any has.
pub(crate) fn debug_present(world: &World) -> Vec<&'static str> {
    let Some(cover) = world.resource::<Cover>() else {
        return Vec::new();
    };
    let places = cover.places();
    let mut present = Vec::new();
    if !places.is_empty() {
        present.push(COVER_PLACES);
    }
    if places.iter().any(|p| !p.openings.is_empty()) {
        present.push(COVER_OPENINGS);
    }
    if places.iter().any(has_moves) {
        present.push(COVER_MOVES);
    }
    if !present.is_empty() {
        present.push(COVER);
    }
    present
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_draw::DebugCategories;
    use crate::{CoverConfig, Engine, cover_update};

    /// A floor, a wall with a window turned by 30 degrees, and two steps along a second wall.
    fn engine() -> Engine {
        let boxed = |name: &str, at: [f32; 3], yaw: f32, half: [f32; 3]| {
            let list = |v: [f32; 3]| {
                v.iter()
                    .map(|v| format!("              - {v:?}\n"))
                    .collect::<String>()
            };
            format!(
                "  - name: {name}\n    components:\n      Transform:\n        translation:\n{}        \
                 rotation:\n          - 0.0\n          - {yaw:?}\n          - 0.0\n      Collider:\n        \
                 shape:\n          box:\n            half_extents:\n{}        body: static\n",
                list(at),
                list(half),
            )
        };
        let (sin, cos) = ludion_core::math::sin_cos(30f32.to_radians());
        // `x` metres along the turned wall.
        let along = |x: f32, y: f32| [x * cos, y, -x * sin];
        let mut yaml = "format: 1\nseed: 1\nphysics:\n  space: free\nentities:\n".to_owned();
        yaml += &boxed("floor", [0.0, -0.5, 0.0], 0.0, [20.0, 0.5, 20.0]);
        yaml += &boxed("left", along(-2.0, 1.3), 30.0, [1.0, 1.3, 0.125]);
        yaml += &boxed("sill", along(-0.25, 0.5), 30.0, [0.75, 0.5, 0.125]);
        yaml += &boxed("lintel", along(-0.25, 2.3), 30.0, [0.75, 0.3, 0.125]);
        yaml += &boxed("right", along(1.75, 1.3), 30.0, [1.25, 1.3, 0.125]);
        yaml += &boxed("back", [10.0, 1.5, 0.0], 0.0, [2.0, 1.5, 0.15]);
        yaml += &boxed("step1", [9.0, 0.1, 1.5], 0.0, [1.0, 0.1, 1.35]);
        yaml += &boxed("step2", [11.0, 0.2, 1.5], 0.0, [1.0, 0.2, 1.35]);
        let mut engine = Engine::builder()
            .cover(CoverConfig::default())
            .system("cover_update", cover_update)
            .build()
            .unwrap();
        engine.load_inline_scene(&yaml).unwrap();
        engine.advance_live();
        engine.advance_live();
        engine
    }

    fn lines_under(engine: &mut Engine, filter: &str) -> Vec<DebugSegment> {
        engine.set_debug_draw(DebugCategories::parse(filter));
        engine.extract_render_scene(64, 64).unwrap().debug_lines
    }

    fn cover(engine: &Engine) -> &Cover {
        engine.world().resource::<Cover>().unwrap()
    }

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
    }

    fn has_segment(lines: &[DebugSegment], a: [f32; 3], b: [f32; 3]) -> bool {
        lines.iter().any(|s| near(s.a, a) && near(s.b, b))
    }

    #[test]
    fn cover_is_the_sum_of_its_three_parts() {
        let mut engine = engine();
        assert!(lines_under(&mut engine, "motor").is_empty());
        let drawn = engine.debug_draw_drawn();
        for name in [COVER, COVER_PLACES, COVER_OPENINGS, COVER_MOVES] {
            assert!(drawn.contains(&name), "{name} missing from {drawn:?}");
        }
        let all = lines_under(&mut engine, "cover").len();
        let places = lines_under(&mut engine, "cover:places");
        let openings = lines_under(&mut engine, "cover:openings");
        let moves = lines_under(&mut engine, "cover:moves");
        assert_eq!(all, places.len() + openings.len() + moves.len());
        let move_colors = [LEAN_COLOR, STEP_OUT_COLOR, OVER_COLOR, VAULT_COLOR];
        assert!(!places.is_empty());
        assert!(places.iter().all(|s| LEVEL_COLORS.contains(&s.color)));
        assert!(!openings.is_empty());
        assert!(openings.iter().all(|s| s.color == OPENING_COLOR));
        assert!(!moves.is_empty());
        assert!(moves.iter().all(|s| move_colors.contains(&s.color)));
        for color in move_colors {
            assert!(moves.iter().any(|s| s.color == color), "{color:?}");
        }
    }

    #[test]
    fn a_places_line_runs_through_its_own_points() {
        let mut engine = engine();
        let lines = lines_under(&mut engine, "cover:places");
        let places = cover(&engine).places();
        assert!(
            places.iter().any(|p| !p.floor.is_empty()),
            "no floor points"
        );
        for place in places {
            let lift = |p: [f32; 3]| raised(p, COVER_LIFT);
            let mut points = vec![lift(place.a)];
            points.extend(place.floor.iter().map(|&[along, y]| {
                let at = place.at(along);
                lift([at[0], y, at[2]])
            }));
            points.push(lift(place.b));
            for pair in points.windows(2) {
                assert!(
                    has_segment(&lines, pair[0], pair[1]),
                    "{pair:?}: {place:#?}"
                );
            }
            for end in [place.a, place.b] {
                assert!(
                    has_segment(&lines, lift(end), raised(end, place.height)),
                    "no post: {place:#?}"
                );
            }
            let middle = lift(place.at(length(place) / 2.0));
            let tip = shifted(middle, place.facing, cover(&engine).config().radius);
            assert!(has_segment(&lines, middle, tip), "no arrow: {place:#?}");
        }
    }

    #[test]
    fn an_opening_is_drawn_ahead_of_a_turned_place() {
        let mut engine = engine();
        let lines = lines_under(&mut engine, "cover:openings");
        let radius = cover(&engine).config().radius;
        let place = cover(&engine)
            .places()
            .iter()
            .find(|p| !p.openings.is_empty() && p.facing.iter().all(|v| v.abs() > 0.4))
            .expect("a turned place with an opening");
        let opening = place.openings[0];
        let [fx, fz] = place.facing;
        let corner = |along: f32, y: f32| {
            [
                place.a[0] + fx * radius - fz * along,
                y,
                place.a[2] + fz * radius + fx * along,
            ]
        };
        let [bl, br, tr, tl] = [
            corner(opening.from, opening.bottom),
            corner(opening.to, opening.bottom),
            corner(opening.to, opening.top),
            corner(opening.from, opening.top),
        ];
        for [a, b] in [[bl, br], [br, tr], [tr, tl], [tl, bl]] {
            assert!(has_segment(&lines, a, b), "{a:?} {b:?}: {lines:?}");
        }
    }

    #[test]
    fn the_cap_drops_whole_places() {
        let engine = engine();
        let parts = CoverDebugParts {
            places: true,
            openings: true,
            moves: true,
        };
        let cover = cover(&engine);
        let all = capped(cover, parts, usize::MAX);
        let mut counts = Vec::new();
        for most in 0..=all.len() {
            counts.push(capped(cover, parts, most).len());
        }
        counts.dedup();
        assert_eq!(counts.len(), cover.places().len() + 1, "{counts:?}");
        assert_eq!(counts.last(), Some(&all.len()));
    }

    #[test]
    fn cover_debug_never_moves_the_world_hash_or_the_extract() {
        let run = |enabled: bool| {
            let mut engine = engine();
            let mut trace = Vec::new();
            for _ in 0..5 {
                if enabled {
                    assert!(!lines_under(&mut engine, "cover").is_empty());
                }
                engine.advance_live();
                trace.push(engine.world_hash().unwrap().as_u64());
            }
            engine.set_debug_draw(DebugCategories::None);
            (trace, engine.extract_render_scene(64, 64).unwrap())
        };
        // Undrawn first, so lines left behind by a drawn run would show.
        assert_eq!(run(false), run(true));
    }
}
