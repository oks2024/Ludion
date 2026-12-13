//! What a body can do from a place, read from the solids and the place and from nothing that says
//! how its runs were joined.
//!
//! Along a place, `t` is metres from `a` toward `b` and `d` is metres forward, along `facing`,
//! from the standing line.

use ludion_core::math::{cos, sqrt};
use ludion_core::par;

use crate::runs::{TOP_STEP, to_cell};
use crate::station::{SEAM_NUDGE, walk};
use crate::{CoverConfig, CoverWorld, Gap, Place, SolidSource};

/// The farthest apart two planes across a sight window are.
const PLANE_STEP: f32 = 0.05;
/// The steps a lean's window is moved out in.
const WINDOW_STEP: f32 = 0.01;
/// The steps a vault is marched forward in.
const MARCH_STEP: f32 = 0.05;
/// How closely a change along a place, and a landing, are found.
const FINE: f32 = 0.01;
/// How high over an obstacle the vaulting ball passes.
const BALL_LIFT: f32 = 0.02;
/// The farthest a vault's floor and top stray from its points between them.
const VAULT_ERROR: f32 = 0.02;
/// The most of `join_offset`, a landing's room, that leaving points out may use up: the rest pays
/// for the centimetre a landing is found to and for the bow of a curve between two stations.
const D_ERROR_SHARE: f32 = 0.4;
/// How far over `vault_height` a side has to be to end a vault march early: more than what the
/// rounding of a longer plane can take away.
const TOO_HIGH: f32 = 1e-3;
/// How many stations of one place, or intervals between them, a thread takes at a time.
const ROW_CHUNK: usize = 8;
/// Slack in counting how many steps cover a length.
const COUNT_SLACK: f32 = 1e-4;

/// What a body can do from a [`Place`]. Each is a fact about geometry alone: there is no
/// navigation link or animation behind it, and it says nothing about who is on the far side.
///
/// - **Lean** past an end: without moving its feet a body brings its eyes and arms past the side,
///   and sees forward there through a window [`min_opening`](CoverConfig::min_opening) wide
///   within [`lean_reach`](CoverConfig::lean_reach) of the end, at the height the place's level
///   hides.
/// - **Step out** past an end: it walks along the standing line until the side no longer hides
///   it, one radius past where the side ends.
/// - **Over**: standing, it sees over the side: the opening above it holds
///   [`sight_height`](CoverConfig::sight_height).
/// - **Vault**: it goes over the obstacle and lands on the far floor, which takes
///   [`join_offset`](CoverConfig::join_offset) of room all round it, as a place promises where the
///   body starts, and twice the radius over the obstacle. The obstacle's height is read across the
///   body's width, so beside a higher stretch a vault stops short of it. Standing on top of an
///   obstacle is not reported. Between two points of a vault the landing is interpolated, which
///   the room pays for: with `join_offset` at zero it may touch there.
///
/// The defaults are starting values for a body 1.8 m high, for each game to tune. Features
/// thinner than 5 cm, such as a pole in a sight window, may be missed.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, places};
/// // `Wall` is a world of one 4 m wall, 1 m high, on a flat floor (`doc/wall.rs`).
/// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
/// # fn main() {
/// let found = places(&Wall([wall([0.0; 3])]), &CoverConfig::default());
/// let moves = &found[0].moves;
/// assert_eq!((moves.lean, moves.step_out), ([true; 2], [true; 2]));
/// assert_eq!((moves.over.len(), moves.vaults.len()), (1, 1));
/// # }
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Moves {
    /// Whether a body leans past `a`, past `b`.
    pub lean: [bool; 2],
    /// Whether it steps out past `a`, past `b`.
    pub step_out: [bool; 2],
    /// The stretches, `[from, to]` in metres from `a` toward `b`, where a standing body sees
    /// over the side; ascending and disjoint.
    pub over: Vec<[f32; 2]>,
    /// The stretches it vaults from, ascending and disjoint.
    pub vaults: Vec<Vault>,
}

/// One stretch of a place a body vaults from.
///
/// # Example
/// ```
/// use ludion_cover::{Vault, VaultPoint};
///
/// let at = |along: f32| VaultPoint { along, top: 1.0, landing: [along, 0.0, 1.0] };
/// let vault = Vault { points: vec![at(0.0), at(2.0)] };
/// assert_eq!(vault.landing(0.5), Some([0.5, 0.0, 1.0]));
/// assert_eq!(vault.landing(2.5), None);
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Vault {
    /// By ascending `along`, at least one; the vault is linear between two of them.
    pub points: Vec<VaultPoint>,
}

/// A vault from one spot of a place.
///
/// # Example
/// ```
/// use ludion_cover::VaultPoint;
///
/// let point = VaultPoint { along: 0.5, top: 1.0, landing: [0.0, 0.0, 1.5] };
/// assert!(point.top > point.landing[1]);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VaultPoint {
    /// Metres from the place's `a` toward `b`.
    pub along: f32,
    /// The world height to clear: the highest of the obstacle across the body's width.
    pub top: f32,
    /// Where the body lands, on the far floor, in the world.
    pub landing: [f32; 3],
}

impl Vault {
    /// Where a body vaulting from `along` metres from the place's `a` lands, or `None` outside
    /// the vault's points.
    ///
    /// # Example
    /// ```
    /// use ludion_cover::{CoverConfig, places};
    /// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
    /// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
    /// # fn main() {
    /// let place = &places(&Wall([wall([0.0; 3])]), &CoverConfig::default())[0];
    /// let vault = &place.moves.vaults[0];
    /// let from = vault.points[0].along;
    /// assert_eq!(vault.landing(from), Some(vault.points[0].landing));
    /// assert_eq!(vault.landing(-1.0), None);
    /// # }
    /// ```
    pub fn landing(&self, along: f32) -> Option<[f32; 3]> {
        let after = self.points.iter().position(|p| p.along >= along)?;
        let next = self.points[after];
        if next.along == along {
            return Some(next.landing);
        }
        let last = self.points[after.checked_sub(1)?];
        let k = (along - last.along) / (next.along - last.along);
        Some(std::array::from_fn(|i| {
            last.landing[i] + (next.landing[i] - last.landing[i]) * k
        }))
    }
}

/// How far beyond the box of a place, along `x`, `y` and `z`, anything its moves look at can be.
/// The box is the one around the standing points of the place's [`extent`](Place::extent), with
/// the heights of its floor. [`place_moves`] depends on the config, the place, and the posed
/// geometry of the solids whose box meets that box widened by this. Nothing else.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, moves_reach};
///
/// let [x, y, z] = moves_reach(&CoverConfig::default());
/// assert!(x == z && x > 2.0 && y > 3.0);
/// ```
pub fn moves_reach(config: &CoverConfig) -> [f32; 3] {
    let radius = config.radius;
    let ahead = march_far(config);
    // Sideways past the extent, and forward from the standing line, of the planes and the bodies.
    let lean = config
        .lean_reach
        .max(radius + config.min_opening * 0.5 + SEAM_NUDGE);
    let sight = hypot(lean, sight_depth(config));
    let tops = hypot(top_spread(config) + SEAM_NUDGE, ahead);
    let body = radius + config.join_offset;
    let side = sight.max(tops).max(ahead + body).max(2.0 * radius) + 0.05;
    // A step out climbs or drops a step at a time, four of them at most.
    let steps = 4.0 * config.step_height;
    let eye = config
        .levels
        .last()
        .map_or(0.0, |level| config.least(level) + config.min_opening * 0.5);
    let up = config
        .scan_height()
        .max(steps + config.height.max(eye))
        .max(config.vault_height + config.step_height.max(BALL_LIFT + 2.0 * radius));
    let up = up + 0.05;
    let down = config.vault_drop.max(steps) + 0.05;
    [side, up.max(down), side]
}

fn hypot(x: f32, y: f32) -> f32 {
    sqrt(x * x + y * y)
}

/// How far forward of the standing line a sight plane goes: what hides a body stops its view.
fn sight_depth(config: &CoverConfig) -> f32 {
    config.radius + config.join_offset + config.depth
}

/// The deepest landing tried: a little past the deepest obstacle, so that the depth decides there.
fn march_far(config: &CoverConfig) -> f32 {
    let base = 4.0 * config.radius + 2.0 * config.join_offset + config.vault_depth;
    let deepest = config.vault_depth + 2.0 * config.radius + 2.0 * config.join_offset + 2.0 * FINE;
    base.min(deepest)
}

/// How far to each side of a vault its obstacle's top is read: a closed gap cannot hide all of
/// three planes this far apart.
fn top_spread(config: &CoverConfig) -> f32 {
    (config.radius * 0.5).max(config.join_gap)
}

/// How many steps of at most `step` cover `length`, one at least.
fn steps(length: f32, step: f32) -> u32 {
    (length / step - COUNT_SLACK).ceil().max(1.0) as u32
}

/// A place in its own frame, with the solids its moves can depend on.
struct Frame<'a, S> {
    source: S,
    config: &'a CoverConfig,
    /// The place, its points and floor relative to `origin`.
    place: Place,
    origin: [f32; 3],
    along: [f32; 2],
    length: f32,
    /// Whether a vault march ends as soon as the side is seen to be too high.
    skip: bool,
}

/// Where a vaulting body lands, `d` forward, and the height it clears.
#[derive(Clone, Copy)]
struct Landing {
    d: f32,
    floor: f32,
    top: f32,
}

impl<S: SolidSource> Frame<'_, S> {
    fn point(&self, t: f32, d: f32) -> [f32; 2] {
        let [x, _, z] = self.place.a;
        let [fx, fz] = self.place.facing;
        [
            x + self.along[0] * t + fx * d,
            z + self.along[1] * t + fz * d,
        ]
    }

    /// The protected height above `floor` in the plane at `t`, from the standing line to `d`.
    fn blocked(&self, t: f32, d: f32, low: f32, high: f32, out: &mut Vec<[f32; 2]>) {
        self.source
            .blocked_heights(self.point(t, 0.0), self.point(t, d), low, high, out);
    }

    /// Whether the plane at `t` blocks nothing from `floor + band[0]` to `floor + band[1]`.
    fn clear_at(&self, t: f32, floor: f32, band: [f32; 2]) -> bool {
        let mut blocked = Vec::new();
        self.blocked(
            t,
            sight_depth(self.config),
            floor + band[0],
            floor + band[1],
            &mut blocked,
        );
        blocked.is_empty()
    }

    /// Whether every plane from `from` to `to` is clear, shifted `nudge` off any seam.
    fn window_clear(&self, from: f32, to: f32, nudge: f32, floor: f32, band: [f32; 2]) -> bool {
        let count = steps((to - from).abs(), PLANE_STEP);
        (0..=count).all(|i| {
            let t = from + (to - from) * (i as f32 / count as f32);
            self.clear_at(t + nudge, floor, band)
        })
    }

    /// The end's `t`, the way out of the place there, and how far the side goes on past it.
    fn end(&self, end: usize) -> (f32, f32, f32) {
        let past = [-self.place.extent[0], self.place.extent[1] - self.length][end];
        ([0.0, self.length][end], [-1.0, 1.0][end], past.max(0.0))
    }

    fn lean(&self, end: usize, band: [f32; 2]) -> bool {
        let wide = self.config.min_opening;
        let (at, out, past) = self.end(end);
        let last = self.config.lean_reach - wide;
        if past > last {
            return false;
        }
        let floor = self.place.at(at)[1];
        let window = (0..)
            .map(|k| past + WINDOW_STEP * k as f32)
            .take_while(|&w| w < last)
            .chain([last])
            .find(|&w| {
                let [from, to] = [w, w + wide].map(|w| at + out * w);
                self.window_clear(from, to, out * SEAM_NUDGE, floor, band)
            });
        // The head gets there along the standing line.
        window.is_some_and(|w| {
            let mut blocked = Vec::new();
            self.source.blocked_heights(
                self.point(at, 0.0),
                self.point(at + out * (w + wide), 0.0),
                floor + band[0],
                floor + band[1],
                &mut blocked,
            );
            blocked.is_empty()
        })
    }

    /// The floor under `(t, d)` within `drop` below `from`, if a walking body stands on it with
    /// `room` to spare all round.
    fn ground(&self, t: f32, d: f32, from: f32, drop: f32, room: f32) -> Option<f32> {
        let config = self.config;
        let [x, z] = self.point(t, d);
        let ground = self.source.floor_below([x, from, z], drop)?;
        let level = ground.normal[1] >= cos(config.max_slope_deg.to_radians());
        let feet = [x, ground.y + config.step_height, z];
        let radius = config.radius + room;
        // A short body with room round it is no lower than the ball of that radius.
        let tall = (config.height - config.step_height).max(2.0 * radius);
        (level && self.source.body_fits(feet, radius, tall)).then_some(ground.y)
    }

    fn step_out(&self, end: usize, band: [f32; 2]) -> bool {
        let config = self.config;
        let (at, out, past) = self.end(end);
        // A place stops at most a radius short of its side's end.
        let target = past.min(config.radius) + config.radius;
        let count = steps(target, config.radius * 0.5);
        let mut floor = self.place.at(at)[1];
        for k in 1..=count {
            let t = at + out * (target * (k as f32 / count as f32));
            let step = config.step_height;
            // From a step above the last floor to a step below it: what a walking body takes.
            match self.ground(t, 0.0, floor + step, 2.0 * step, 0.0) {
                Some(next) => floor = next,
                None => return false,
            }
        }
        let half = config.min_opening * 0.5;
        let [from, to] = [target - half, target + half].map(|w| at + out * w);
        self.window_clear(from, to, out * SEAM_NUDGE, floor, band)
    }

    /// The protected height of the plane at `t` from the standing line to `d`, and the opening
    /// that ends it.
    fn protection(&self, t: f32, d: f32, floor: f32) -> (f32, Option<Gap>) {
        let config = self.config;
        let mut blocked = Vec::new();
        self.blocked(
            t + SEAM_NUDGE,
            d,
            floor,
            floor + config.scan_height(),
            &mut blocked,
        );
        walk(config, floor, &blocked)
    }

    /// Whether a standing body at `t` sees over the side.
    fn over(&self, t: f32) -> bool {
        let config = self.config;
        let floor = self.place.at(t)[1];
        let (height, opening) = self.protection(t, sight_depth(config), floor);
        height <= config.over_height
            && opening.is_some_and(|gap| {
                let top = gap.top.unwrap_or(config.scan_height());
                top - gap.bottom >= config.min_opening
                    && (gap.bottom..=top).contains(&config.sight_height)
            })
    }

    /// The landing at exactly `d`, or `None` when no vault from `t` ends there.
    fn landing_at(&self, t: f32, d: f32, floor: f32) -> Option<Landing> {
        let config = self.config;
        let rise = config.vault_height + config.step_height;
        let ground = self.ground(
            t,
            d,
            floor + rise,
            rise + config.vault_drop,
            config.join_offset,
        )?;
        let w = top_spread(config);
        let top = [t - w, t, t + w]
            .map(|t| self.protection(t, d, floor).0)
            .into_iter()
            .fold(0.0, f32::max);
        (floor + top - ground > config.step_height).then_some(Landing {
            d,
            floor: ground,
            top: floor + top,
        })
    }

    /// The vault from `t`.
    fn vault(&self, t: f32) -> Option<Landing> {
        let config = self.config;
        let floor = self.place.at(t)[1];
        let step = config.step_height;
        let rise = config.vault_height + step;
        let far = march_far(config);
        let mut obstacle = false;
        let mut before = 0.0;
        let mut found = None;
        // Just past a vertical face. A plane that reaches farther blocks no less, so protects no
        // lower, unless a gap that passes under a solid is wide enough to be an opening.
        let look = config.radius + 4.0 * config.join_offset;
        let skip = self.skip && config.floor_gap < config.min_opening;
        for k in 1.. {
            let d = (MARCH_STEP * k as f32).min(far);
            if obstacle {
                found = self.landing_at(t, d, floor);
            } else {
                let ground = self.ground(t, d, floor + rise, rise + config.vault_drop, 0.0);
                obstacle = ground.is_none_or(|y| (y - floor).abs() > step);
                // A drop can be the obstacle and the landing at once.
                if obstacle {
                    found = self.landing_at(t, d, floor);
                }
            }
            if found.is_some() || d >= far {
                break;
            }
            // Every landing still to be found is farther than `d`, so clears at least this side.
            if skip
                && before < look
                && d >= look
                && self.protection(t, d, floor).0 > config.vault_height + TOO_HIGH
            {
                return None;
            }
            before = d;
        }
        let mut landing = found?;
        while landing.d - before > FINE {
            let middle = (before + landing.d) * 0.5;
            match self.landing_at(t, middle, floor) {
                Some(nearer) => landing = nearer,
                None => before = middle,
            }
        }
        let depth = landing.d - 2.0 * config.radius - 2.0 * config.join_offset;
        if depth > config.vault_depth || landing.top - floor > config.vault_height {
            return None;
        }
        self.ball_passes(t, landing).then_some(landing)
    }

    /// Whether a ball as wide as the body goes over to the landing.
    fn ball_passes(&self, t: f32, landing: Landing) -> bool {
        let radius = self.config.radius;
        let count = steps(landing.d, radius * 0.5);
        (0..=count).all(|i| {
            let [x, z] = self.point(t, landing.d * (i as f32 / count as f32));
            let feet = [x, landing.top + BALL_LIFT, z];
            self.source.body_fits(feet, radius, 2.0 * radius)
        })
    }

    /// The stretches of the place where `test` passes, each with what it found, a change located
    /// to 1 cm. Two neighbouring stations for which `cut` holds are in different rows; those for
    /// which `differ` holds have stations between them.
    fn rows<T: Copy + Send + Sync>(
        &self,
        test: impl Fn(f32) -> Option<T> + Sync,
        differ: impl Fn(&T, &T) -> bool + Sync,
        cut: impl Fn(&T, &T) -> bool,
    ) -> Vec<Vec<(f32, T)>> {
        fn between<T: Copy>(
            a: (f32, Option<T>),
            b: (f32, Option<T>),
            test: &impl Fn(f32) -> Option<T>,
            differ: &impl Fn(&T, &T) -> bool,
            out: &mut Vec<(f32, Option<T>)>,
        ) {
            let changes = match (&a.1, &b.1) {
                (Some(x), Some(y)) => differ(x, y),
                (None, None) => false,
                _ => true,
            };
            if !changes || b.0 - a.0 <= FINE {
                return;
            }
            let t = (a.0 + b.0) * 0.5;
            let middle = (t, test(t));
            between(a, middle, test, differ, out);
            out.push(middle);
            between(middle, b, test, differ, out);
        }
        let count = if self.length > 0.0 {
            steps(self.length, self.config.station_spacing)
        } else {
            0
        };
        // The even stations, then what lies between each two: the same tests at the same `t`
        // whatever the thread count. A short place is one chunk and stays on this thread.
        let indices: Vec<u32> = (0..=count).collect();
        let even: Vec<(f32, Option<T>)> = par::par_map_chunks(&indices, ROW_CHUNK, |_, chunk| {
            chunk
                .iter()
                .map(|&i| {
                    let t = self.length * (i as f32 / count.max(1) as f32);
                    (t, test(t))
                })
                .collect::<Vec<_>>()
        })
        .concat();
        let changes = par::par_map_chunks(&indices[..count as usize], ROW_CHUNK, |_, chunk| {
            chunk
                .iter()
                .map(|&i| {
                    let mut out = Vec::new();
                    let [a, b] = [even[i as usize], even[i as usize + 1]];
                    between(a, b, &test, &differ, &mut out);
                    out
                })
                .collect::<Vec<_>>()
        });
        let mut all: Vec<(f32, Option<T>)> = Vec::new();
        let mut changes = changes.into_iter().flatten();
        for station in even {
            all.push(station);
            all.extend(changes.next().into_iter().flatten());
        }
        let mut rows: Vec<Vec<(f32, T)>> = Vec::new();
        let mut open = false;
        for (t, found) in all {
            let Some(found) = found else {
                open = false;
                continue;
            };
            match rows.last_mut() {
                Some(row) if open && !row.last().is_some_and(|(_, last)| cut(last, &found)) => {
                    row.push((t, found));
                }
                _ => rows.push(vec![(t, found)]),
            }
            open = true;
        }
        rows
    }

    fn overs(&self) -> Vec<[f32; 2]> {
        let least = self.config.min_opening;
        if self.config.over_height <= 0.0 {
            return Vec::new();
        }
        self.rows(|t| self.over(t).then_some(()), |_, _| false, |_, _| false)
            .into_iter()
            .filter_map(|row| Some([row.first()?.0, row.last()?.0]))
            .filter(|[from, to]| to - from >= least || self.length < least)
            .collect()
    }

    fn vaults(&self) -> Vec<Vault> {
        let config = self.config;
        if config.vault_height <= 0.0 || config.vault_depth <= 0.0 || config.vault_drop <= 0.0 {
            return Vec::new();
        }
        let apart = |a: &Landing, b: &Landing| {
            (a.d - b.d).abs() > 2.0 * config.join_offset
                || (a.floor - b.floor).abs() > config.step_height
        };
        let differ = |a: &Landing, b: &Landing| {
            apart(a, b) || (a.floor - b.floor).abs() > TOP_STEP || (a.top - b.top).abs() > TOP_STEP
        };
        self.rows(|t| self.vault(t), differ, apart)
            .into_iter()
            .map(|row| {
                let mut kept = vec![0];
                let d_error = VAULT_ERROR.min(D_ERROR_SHARE * config.join_offset);
                simplify(&row, 0, row.len() - 1, d_error, &mut kept);
                if row.len() > 1 {
                    kept.push(row.len() - 1);
                }
                let points = kept
                    .into_iter()
                    .map(|i| {
                        let (t, landing) = row[i];
                        let [x, z] = self.point(t, landing.d);
                        VaultPoint {
                            along: t,
                            top: landing.top + self.origin[1],
                            landing: [
                                x + self.origin[0],
                                landing.floor + self.origin[1],
                                z + self.origin[2],
                            ],
                        }
                    })
                    .collect();
                Vault { points }
            })
            .collect()
    }
}

/// Keeps the point of `row[from + 1..to]` farthest off the line from `from` to `to`, while its
/// `d` is more than `d_error` off or a height more than [`VAULT_ERROR`], and does the same on
/// both sides of it.
fn simplify(row: &[(f32, Landing)], from: usize, to: usize, d_error: f32, kept: &mut Vec<usize>) {
    let (a, b) = (row[from], row[to]);
    let mut worst: Option<(usize, f32)> = None;
    for (i, &(t, here)) in row.iter().enumerate().take(to).skip(from + 1) {
        let k = (t - a.0) / (b.0 - a.0);
        let off = |from: f32, to: f32, here: f32| (here - from - (to - from) * k).abs();
        let heights = off(a.1.floor, b.1.floor, here.floor).max(off(a.1.top, b.1.top, here.top));
        // How far over its limit, as a share of it.
        let most =
            (off(a.1.d, b.1.d, here.d) / d_error.max(f32::MIN_POSITIVE)).max(heights / VAULT_ERROR);
        if most > 1.0 && worst.is_none_or(|(_, worst)| most > worst) {
            worst = Some((i, most));
        }
    }
    if let Some((i, _)) = worst {
        simplify(row, from, i, d_error, kept);
        kept.push(i);
        simplify(row, i, to, d_error, kept);
    }
}

/// What a body can do from `place`. It depends on the config, the place and the solids within
/// [`moves_reach`] of it, so that a tiled wall and a wall in one piece give equal answers. A
/// place whose level the config does not have gives none.
///
/// # Example
/// ```
/// use ludion_cover::{CoverConfig, all_runs, join_runs, place_moves};
/// // `Wall` is a world of one 4 m wall on a flat floor (`doc/wall.rs`).
/// # include!(concat!(env!("CARGO_MANIFEST_DIR"), "/doc/wall.rs"));
/// # fn main() {
/// let world = Wall([wall([0.0; 3])]);
/// let config = CoverConfig::default();
/// let joined = join_runs(&all_runs(&world, &config), &config);
/// assert!(joined[0].moves.over.is_empty());
/// assert_eq!(place_moves(&world, &joined[0], &config).over.len(), 1);
/// # }
/// ```
pub fn place_moves<W: CoverWorld>(world: &W, place: &Place, config: &CoverConfig) -> Moves {
    moves_of(world, place, config, true)
}

/// [`place_moves`] with every vault march run to its end: what the tests hold it against.
#[doc(hidden)]
pub fn place_moves_unskipped<W: CoverWorld>(
    world: &W,
    place: &Place,
    config: &CoverConfig,
) -> Moves {
    moves_of(world, place, config, false)
}

/// A place about its own origin, a multiple of the cell near its middle.
struct AboutOrigin {
    origin: [f32; 3],
    /// The place, its points and floor relative to `origin`.
    place: Place,
    along: [f32; 2],
    length: f32,
}

fn about_origin(place: &Place) -> AboutOrigin {
    let origin: [f32; 3] = std::array::from_fn(|i| to_cell((place.a[i] + place.b[i]) * 0.5));
    let mut local = place.clone();
    local.a = std::array::from_fn(|i| place.a[i] - origin[i]);
    local.b = std::array::from_fn(|i| place.b[i] - origin[i]);
    for point in &mut local.floor {
        point[1] -= origin[1];
    }
    let [dx, dz] = [local.b[0] - local.a[0], local.b[2] - local.a[2]];
    let length = hypot(dx, dz);
    let along = if length > 0.0 {
        [dx / length, dz / length]
    } else {
        [-local.facing[1], local.facing[0]]
    };
    AboutOrigin {
        origin,
        place: local,
        along,
        length,
    }
}

/// The box of a place that [`moves_reach`] widens: a solid beyond it changes none of its moves.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MovesBox {
    origin: [f32; 3],
    /// Relative to `origin`.
    min: [f32; 3],
    max: [f32; 3],
}

impl MovesBox {
    pub(crate) fn of(place: &Place) -> Self {
        let about = about_origin(place);
        Self::around(about.origin, &about.place, about.along)
    }

    /// `local` is the place relative to `origin`.
    fn around(origin: [f32; 3], local: &Place, along: [f32; 2]) -> Self {
        let ends = local.extent.map(|t| {
            [
                local.a[0] + along[0] * t,
                local.a[1],
                local.a[2] + along[1] * t,
            ]
        });
        let heights = [local.b[1]]
            .into_iter()
            .chain(local.floor.iter().map(|p| p[1]));
        let (mut min, mut max) = (ends[0], ends[0]);
        for point in [ends[1]]
            .into_iter()
            .chain(heights.map(|y| [ends[0][0], y, ends[0][2]]))
        {
            min = std::array::from_fn(|i| min[i].min(point[i]));
            max = std::array::from_fn(|i| max[i].max(point[i]));
        }
        Self { origin, min, max }
    }

    /// Whether a solid with the box `min..max`, in the world, is one the moves depend on.
    pub(crate) fn touches(&self, min: [f32; 3], max: [f32; 3], config: &CoverConfig) -> bool {
        let reach = moves_reach(config);
        (0..3).all(|k| {
            min[k] - self.origin[k] <= self.max[k] + reach[k]
                && max[k] - self.origin[k] >= self.min[k] - reach[k]
        })
    }
}

fn moves_of<W: CoverWorld>(world: &W, place: &Place, config: &CoverConfig, skip: bool) -> Moves {
    let Some(level) = config.levels.get(place.level) else {
        return Moves::default();
    };
    let AboutOrigin {
        origin,
        place: local,
        along,
        length,
    } = about_origin(place);
    let reach_box = MovesBox::around(origin, &local, along);
    let picks: Vec<usize> = world
        .solids()
        .iter()
        .enumerate()
        .filter(|(_, solid)| reach_box.touches(solid.min, solid.max, config))
        .map(|(i, _)| i)
        .collect();

    let frame = Frame {
        source: world.local(origin, &picks),
        config,
        place: local,
        origin,
        along,
        length,
        skip,
    };
    let eye = config.least(level);
    let band = [
        eye - config.min_opening * 0.5,
        eye + config.min_opening * 0.5,
    ];
    Moves {
        lean: [0, 1].map(|end| frame.lean(end, band)),
        step_out: [0, 1].map(|end| frame.step_out(end, band)),
        over: frame.overs(),
        vaults: frame.vaults(),
    }
}
