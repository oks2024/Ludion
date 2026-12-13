//! The questions a game asks of the [`Cover`]: the spots in a region with what each hides from
//! whom ([`cover_candidates`]), and the other places within reach of one
//! ([`cover_neighbours`]). Both only read the world, and report facts: weighing them is the
//! game's.

use std::any::TypeId;
use std::collections::BTreeMap;

use ludion_components::{CoverHoldState, CoverHolder, SightPoint};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_core::math::sqrt;
use ludion_cover::Place;
use ludion_ecs::World;
use ludion_physics::{PhysicsWorld, QueryFilter};

use crate::cover::{Cover, CoverSpot, length, nearest_along};
use crate::cover_hold::conflicts;
use crate::nav;
use crate::sight_line::{self, Cast, SightRay, blockers};

/// The most threats, postures and points per posture one request holds.
const MOST: usize = 8;
/// The most candidates one request returns.
const MOST_RESULTS: u32 = 256;
/// The closest two spots of a place may be asked for, which bounds how many a place gives.
const MIN_SPACING: f32 = 0.05;
/// How much farther than asked neighbours are looked for, for what a route's ends snap by.
const REACH_PAD: f32 = 2.0;

/// An eye a spot is tested against.
///
/// # Example
/// ```
/// use ludion_engine::CoverThreat;
///
/// let threat = CoverThreat { eye: [0.0, 1.6, -10.0], entity: None };
/// assert_eq!(threat, threat.clone());
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoverThreat {
    /// Where it sees from, in the world.
    pub eye: [f32; 3],
    /// Who sees: its own collider never blocks its sight.
    pub entity: Option<EntityId>,
}

/// What [`cover_candidates`] is asked.
///
/// # Example
/// ```
/// use ludion_engine::{CoverRequest, CoverThreat};
/// use ludion_components::SightPoint;
///
/// let head = SightPoint { offset: [0.0, 1.6, 0.0], blocked_by: vec!["default".to_string()].into() };
/// let threat = CoverThreat { eye: [0.0, 1.6, -10.0], entity: None };
/// let request = CoverRequest::new(
///     [0.0; 3],
///     [-10.0, -1.0, -10.0],
///     [10.0, 3.0, 10.0],
///     vec![threat],
///     vec![vec![head]],
/// );
/// assert_eq!((request.spacing, request.max_results), (1.0, 16));
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct CoverRequest {
    /// Where distances are measured from, and where the route search starts.
    pub from: [f32; 3],
    /// The low corner of the region, as [`Cover::places_in`]; spots are kept only if inside,
    /// bounds included.
    pub min: [f32; 3],
    /// The high corner of the region.
    pub max: [f32; 3],
    /// Who the spots are tested against, 1 to 8.
    pub threats: Vec<CoverThreat>,
    /// The body shapes each spot is tested with, 1 to 8 of them, each of 1 to 8 points in the
    /// spot's frame: the origin at the feet, `-z` toward the side, `+x` from the place's `a` to `b`.
    pub postures: Vec<Vec<SightPoint>>,
    /// The asker: its own collider never hides a spot.
    pub body: Option<EntityId>,
    /// Metres between the spots along a place, at least 0.05 (default 1).
    pub spacing: f32,
    /// The nav class whose grid gives route costs; `None` searches no route.
    pub class: Option<String>,
    /// The route cost a spot may have at most, `>= 0` (default infinite).
    pub max_cost: f32,
    /// The most candidates returned, 1 to 256 (default 16).
    pub max_results: u32,
}

impl CoverRequest {
    /// A request with the rest at its default.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::CoverRequest;
    ///
    /// let request = CoverRequest::new([0.0; 3], [-1.0; 3], [1.0; 3], Vec::new(), Vec::new());
    /// assert_eq!(request.class, None);
    /// ```
    pub fn new(
        from: [f32; 3],
        min: [f32; 3],
        max: [f32; 3],
        threats: Vec<CoverThreat>,
        postures: Vec<Vec<SightPoint>>,
    ) -> Self {
        Self {
            from,
            min,
            max,
            threats,
            postures,
            body: None,
            spacing: 1.0,
            class: None,
            max_cost: f32::INFINITY,
            max_results: 16,
        }
    }
}

/// What one threat sees of one posture at a spot. Bit `i` of a mask is set when point `i` of the
/// posture is hidden.
///
/// # Example
/// ```
/// use ludion_engine::CoverExposure;
///
/// let exposure = CoverExposure { hidden: 0b11, lean: [Some(0b01), None] };
/// assert_eq!(exposure.hidden, 3);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoverExposure {
    /// The points hidden while the body stands at the spot.
    pub hidden: u8,
    /// The points hidden while it leans out past `a`, past `b`; `None` where it cannot: not the
    /// spot at that end, or a place that does not lean there.
    pub lean: [Option<u8>; 2],
}

/// One spot of a place, as [`cover_candidates`] found it.
///
/// # Example
/// ```
/// use ludion_engine::{CoverCandidate, CoverSpot};
///
/// let candidate = CoverCandidate {
///     spot: CoverSpot { place: 1, along: 0.0 },
///     position: [0.0; 3],
///     distance: 2.0,
///     cost: None,
///     held_by: None,
///     over: false,
///     exposure: Vec::new(),
/// };
/// assert_eq!(candidate.clone(), candidate);
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct CoverCandidate {
    /// The place and how far along it.
    pub spot: CoverSpot,
    /// Where a body stands there.
    pub position: [f32; 3],
    /// Straight metres from the request's `from`.
    pub distance: f32,
    /// The route cost from `from`; `None` without a class or a nav grid.
    pub cost: Option<f32>,
    /// The [`CoverHolder`](ludion_components::CoverHolder) whose held spot conflicts with this
    /// one: on the same place and closer than
    /// [`spot_spacing`](crate::CoverConfig::spot_spacing) along it. The nearest; on a tie, the
    /// lower entity. The asker's own hold ([`body`](CoverRequest::body)) is not shown.
    pub held_by: Option<EntityId>,
    /// Whether a standing body sees over the side here (one of
    /// [`Moves::over`](ludion_cover::Moves::over), bounds included).
    pub over: bool,
    /// Per threat and posture: index `threat * postures.len() + posture`.
    pub exposure: Vec<CoverExposure>,
}

/// The nearest or cheapest spot of another place.
///
/// # Example
/// ```
/// use ludion_engine::{CoverNeighbour, CoverSpot};
///
/// let neighbour = CoverNeighbour {
///     spot: CoverSpot { place: 2, along: 0.5 },
///     position: [1.0, 0.0, 0.0],
///     distance: 1.0,
///     cost: Some(1.5),
/// };
/// assert_eq!(neighbour.clone(), neighbour);
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct CoverNeighbour {
    /// The place and how far along it.
    pub spot: CoverSpot,
    /// Where a body stands there.
    pub position: [f32; 3],
    /// Straight metres from the asked spot.
    pub distance: f32,
    /// The route cost from the asked spot; `None` without a class or a nav grid.
    pub cost: Option<f32>,
}

impl Cover {
    /// Where a point given in the frame of `spot` is in the world: the origin at the feet, `+y` up,
    /// `-z` toward the side, `+x` from the place's `a` to `b`, the convention of a
    /// [`SightTarget`](ludion_components::SightTarget)'s points on a body facing the side. `None`
    /// once the place is gone.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::{Cover, CoverConfig, CoverSpot};
    ///
    /// let cover = Cover::new(CoverConfig::default()).unwrap();
    /// let spot = CoverSpot { place: 1, along: 0.0 };
    /// assert_eq!(cover.sight_point(spot, [0.0, 1.6, 0.0]), None);
    /// ```
    pub fn sight_point(&self, spot: CoverSpot, offset: [f32; 3]) -> Option<[f32; 3]> {
        let place = self.place(spot.place)?;
        Some(framed(place.at(spot.along), place.facing, offset))
    }
}

/// `offset` in the frame at `origin` whose `-z` is `facing`.
fn framed(origin: [f32; 3], facing: [f32; 2], offset: [f32; 3]) -> [f32; 3] {
    let right = [-facing[1], facing[0]];
    [
        origin[0] + offset[0] * right[0] - offset[2] * facing[0],
        origin[1] + offset[1],
        origin[2] + offset[0] * right[1] - offset[2] * facing[1],
    ]
}

/// The distances from `a` a place of this length is asked at: every `spacing` below the length,
/// then the length.
fn alongs(long: f32, spacing: f32) -> impl Iterator<Item = f32> {
    (0u32..)
        .map(move |k| k as f32 * spacing)
        .take_while(move |&along| along < long)
        .chain([long])
}

fn straight(from: [f32; 3], to: [f32; 3]) -> f32 {
    let d: [f32; 3] = std::array::from_fn(|i| to[i] - from[i]);
    sqrt(d[0] * d[0] + d[1] * d[1] + d[2] * d[2])
}

fn invalid(
    path: impl Into<String>,
    what: impl Into<String>,
    help: impl Into<String>,
) -> Diagnostic {
    Diagnostic::new(code::COVER_REQUEST_INVALID, what)
        .with_path(path)
        .with_help(help)
}

fn cover_of(world: &World) -> Result<&Cover, Diagnostic> {
    world.resource::<Cover>().ok_or_else(|| {
        invalid(
            "",
            "a cover query ran in a game that configured no cover",
            "opt in with `Engine::builder().cover(CoverConfig::default())` and schedule `cover_update`",
        )
    })
}

fn finite(path: &str, point: [f32; 3]) -> Result<(), Diagnostic> {
    match point.iter().position(|v| !v.is_finite()) {
        Some(i) => Err(invalid(
            format!("{path}/{i}"),
            format!("the cover query's `{path}` component {i} is {}", point[i]),
            "pass finite world coordinates",
        )),
        None => Ok(()),
    }
}

fn counted(path: &str, count: usize) -> Result<(), Diagnostic> {
    if (1..=MOST).contains(&count) {
        return Ok(());
    }
    Err(invalid(
        path,
        format!("the cover query's `{path}` holds {count} entries"),
        format!("pass 1 to {MOST}"),
    ))
}

fn not_negative(path: &str, value: f32) -> Result<(), Diagnostic> {
    if value >= 0.0 {
        return Ok(());
    }
    Err(invalid(
        path,
        format!("the cover query's `{path}` is {value}"),
        "use metres, 0 or more",
    ))
}

fn unknown_class(class: &str, names: String) -> Diagnostic {
    let help = if names.is_empty() {
        "the nav config defines no class: leave the class empty, or add one to `NavConfig.classes`"
            .to_string()
    } else {
        format!("use one of: {names}")
    };
    invalid(
        "/class",
        format!("navigation class `{class}` is not defined"),
        help,
    )
}

fn check(request: &CoverRequest, physics: Option<&PhysicsWorld>) -> Result<(), Diagnostic> {
    finite("/from", request.from)?;
    for i in 0..3 {
        let (low, high) = (request.min[i], request.max[i]);
        if low.is_nan() {
            return Err(invalid(
                format!("/min/{i}"),
                "the cover query's region has a NaN bound",
                "use a number or an infinity",
            ));
        }
        if high.is_nan() || high < low {
            return Err(invalid(
                format!("/max/{i}"),
                format!("the cover query's region runs from {low} to {high}"),
                "give a `max` of at least `min`",
            ));
        }
    }
    counted("/threats", request.threats.len())?;
    for (t, threat) in request.threats.iter().enumerate() {
        finite(&format!("/threats/{t}/eye"), threat.eye)?;
    }
    counted("/postures", request.postures.len())?;
    for (p, posture) in request.postures.iter().enumerate() {
        counted(&format!("/postures/{p}"), posture.len())?;
        for (i, point) in posture.iter().enumerate() {
            finite(&format!("/postures/{p}/{i}/offset"), point.offset)?;
            let Some(physics) = physics else { continue };
            for (k, name) in point.blocked_by.iter().enumerate() {
                if let Err(error) = physics.sweep_filter(&QueryFilter::new().include_layer(name)) {
                    return Err(invalid(
                        format!("/postures/{p}/{i}/blocked_by/{k}"),
                        format!("the cover query is blocked by an undeclared layer `{name}`"),
                        error.to_string(),
                    ));
                }
            }
        }
    }
    if !(request.spacing >= MIN_SPACING && request.spacing.is_finite()) {
        return Err(invalid(
            "/spacing",
            format!("the cover query's `spacing` is {}", request.spacing),
            format!("use a finite number of metres, at least {MIN_SPACING}"),
        ));
    }
    not_negative("/max_cost", request.max_cost)?;
    if !(1..=MOST_RESULTS).contains(&request.max_results) {
        return Err(invalid(
            "/max_results",
            format!("the cover query's `max_results` is {}", request.max_results),
            format!("use 1 to {MOST_RESULTS}"),
        ));
    }
    Ok(())
}

/// The spots of the request's region, in metres of distance from `from`, then by place and along,
/// each with what every threat sees of every posture there. No weighing: a game reads the facts
/// and picks.
///
/// A place is asked every [`spacing`](CoverRequest::spacing) from `a`, and at `b`; the spots
/// inside the region are sorted and cut to `max_results` before any ray is cast. A point is
/// hidden when a ray from the threat's eye to it is stopped by a layer of its `blocked_by`
/// (perception's test); a point with no `blocked_by` is never hidden. With a `class` and a nav
/// grid the spots that cannot be walked to within `max_cost` are dropped; the route search stops
/// once the first `max_results` reachable spots in that order are known.
///
/// It reads the places of the last [`cover_update`](crate::cover_update) and the colliders of the
/// last physics step.
///
/// # Errors
/// `L4153` at the pointer of the field that cannot be used, `""` in a game with no cover.
///
/// # Example
/// ```
/// use ludion_engine::{CoverConfig, CoverRequest, CoverThreat, Engine, cover_candidates};
/// use ludion_components::SightPoint;
///
/// let engine = Engine::builder().cover(CoverConfig::default()).build().unwrap();
/// let head = SightPoint { offset: [0.0, 1.6, 0.0], blocked_by: vec!["default".to_string()].into() };
/// let request = CoverRequest::new(
///     [0.0; 3],
///     [-10.0, -1.0, -10.0],
///     [10.0, 3.0, 10.0],
///     vec![CoverThreat { eye: [0.0, 1.6, -10.0], entity: None }],
///     vec![vec![head]],
/// );
/// // Nothing is loaded, so there are no places.
/// assert!(cover_candidates(engine.world(), &request).unwrap().is_empty());
/// ```
pub fn cover_candidates(
    world: &World,
    request: &CoverRequest,
) -> Result<Vec<CoverCandidate>, Diagnostic> {
    Ok(candidates(world, request, &mut || {})?.0)
}

/// [`cover_candidates`] with a call to `mark` after it gathered the spots and after it searched
/// their routes, for the benchmark to time the parts.
#[doc(hidden)]
pub fn cover_candidates_marked(
    world: &World,
    request: &CoverRequest,
    mark: &mut dyn FnMut(),
) -> Result<Vec<CoverCandidate>, Diagnostic> {
    Ok(candidates(world, request, mark)?.0)
}

/// [`cover_candidates_marked`] with the number of rays it cast.
fn candidates(
    world: &World,
    request: &CoverRequest,
    mark: &mut dyn FnMut(),
) -> Result<(Vec<CoverCandidate>, u32), Diagnostic> {
    let cover = cover_of(world)?;
    let physics = world.resource::<PhysicsWorld>();
    check(request, physics)?;

    let mut found: Vec<(&Place, CoverCandidate)> = Vec::new();
    for place in cover.places_in(request.min, request.max) {
        for along in alongs(length(place), request.spacing) {
            let position = place.at(along);
            if !(0..3).all(|i| request.min[i] <= position[i] && position[i] <= request.max[i]) {
                continue;
            }
            let candidate = CoverCandidate {
                spot: CoverSpot {
                    place: place.id,
                    along,
                },
                position,
                distance: straight(request.from, position),
                cost: None,
                held_by: None,
                over: place
                    .moves
                    .over
                    .iter()
                    .any(|&[from, to]| from <= along && along <= to),
                exposure: Vec::new(),
            };
            found.push((place, candidate));
        }
    }
    // The order of the answer, which the route search stops by.
    let key = |a: &CoverCandidate, b: &CoverCandidate| {
        a.distance
            .total_cmp(&b.distance)
            .then(a.spot.place.cmp(&b.spot.place))
            .then(a.spot.along.total_cmp(&b.spot.along))
    };
    found.sort_by(|(_, a), (_, b)| key(a, b));
    mark();
    if let Some(class) = &request.class {
        let to: Vec<[f32; 3]> = found.iter().map(|(_, c)| c.position).collect();
        let need = request.max_results as usize;
        let costs = nav::route_costs(world, class, request.from, &to, need, request.max_cost)
            .map_err(|names| unknown_class(class, names))?;
        if let Some(costs) = costs {
            for ((_, candidate), cost) in found.iter_mut().zip(costs) {
                candidate.cost = Some(cost);
            }
            found.retain(|(_, c)| c.cost.is_some_and(f32::is_finite));
        }
    }
    found.sort_by(|(_, a), (_, b)| key(a, b));
    found.truncate(request.max_results as usize);
    mark();

    let held = held_spots(world, request.body);
    for (_, candidate) in &mut found {
        let spot = candidate.spot;
        candidate.held_by = held
            .get(&spot.place)
            .and_then(|holds| nearest_hold(holds, spot, cover.config().spot_spacing));
    }

    let rays = expose(cover.config().lean_reach, physics, request, &mut found);
    Ok((found.into_iter().map(|(_, c)| c).collect(), rays))
}

/// The spots held by anyone but `asker`, by place, each place's holders by ascending entity.
fn held_spots(world: &World, asker: Option<EntityId>) -> BTreeMap<u64, Vec<(EntityId, CoverSpot)>> {
    let mut holders: Vec<(EntityId, CoverSpot)> = world
        .entity_indices_with(TypeId::of::<CoverHolder>())
        .filter_map(|index| world.live_id_at(index))
        .filter(|&entity| Some(entity) != asker)
        .filter_map(|entity| {
            let holder = world.component::<CoverHolder>(entity)?;
            let held = holder.state == CoverHoldState::Held;
            Some((entity, holder.spot.filter(|_| held)?))
        })
        .collect();
    holders.sort_unstable_by_key(|&(entity, _)| entity);
    let mut by_place: BTreeMap<u64, Vec<(EntityId, CoverSpot)>> = BTreeMap::new();
    for (entity, spot) in holders {
        by_place.entry(spot.place).or_default().push((entity, spot));
    }
    by_place
}

/// Of one place's `holds`, the nearest that conflicts with `spot`; the first of two as near.
fn nearest_hold(
    holds: &[(EntityId, CoverSpot)],
    spot: CoverSpot,
    spacing: f32,
) -> Option<EntityId> {
    holds
        .iter()
        .filter(|(_, held)| conflicts(*held, spot, spacing))
        .min_by(|(_, a), (_, b)| {
            (a.along - spot.along)
                .abs()
                .total_cmp(&(b.along - spot.along).abs())
        })
        .map(|&(entity, _)| entity)
}

/// Which mask of a [`CoverExposure`] a ray's answer goes to: the standing one, or a lean.
#[derive(Clone, Copy)]
struct Bit {
    candidate: usize,
    exposure: usize,
    end: Option<usize>,
    point: usize,
}

/// Fills the exposure of every candidate, and returns the rays cast.
fn expose(
    lean_reach: f32,
    physics: Option<&PhysicsWorld>,
    request: &CoverRequest,
    found: &mut [(&Place, CoverCandidate)],
) -> u32 {
    let mut rays: Vec<SightRay> = Vec::new();
    let mut bits: Vec<Bit> = Vec::new();
    for (at, (place, candidate)) in found.iter_mut().enumerate() {
        let along = candidate.spot.along;
        // The sideways shift of a lean past `a`, past `b`, where this spot can lean.
        let ends = [(0.0, -lean_reach), (length(place), lean_reach)];
        let leans: [Option<f32>; 2] = std::array::from_fn(|e| {
            (place.moves.lean[e] && along == ends[e].0).then_some(ends[e].1)
        });
        for threat in &request.threats {
            for posture in &request.postures {
                let exposure = candidate.exposure.len();
                candidate.exposure.push(CoverExposure {
                    hidden: 0,
                    lean: leans.map(|shift| shift.map(|_| 0)),
                });
                for (i, point) in posture.iter().enumerate() {
                    if point.blocked_by.is_empty() {
                        continue;
                    }
                    let layers = blockers(point.blocked_by.as_slice(), &[], 0.0, 0.0);
                    let shifts = [(None, Some(0.0)), (Some(0), leans[0]), (Some(1), leans[1])];
                    for (end, shift) in shifts {
                        let Some(shift) = shift else { continue };
                        let mut offset = point.offset;
                        offset[0] += shift;
                        rays.push(SightRay {
                            from: threat.eye,
                            to: framed(candidate.position, place.facing, offset),
                            layers: layers.clone(),
                            owner: threat.entity,
                            target: request.body,
                        });
                        bits.push(Bit {
                            candidate: at,
                            exposure,
                            end,
                            point: i,
                        });
                    }
                }
            }
        }
    }
    let (outcomes, cast) = sight_line::cast(physics, &rays);
    for (bit, outcome) in bits.into_iter().zip(outcomes) {
        if outcome == Cast::Clear {
            continue;
        }
        let exposure = &mut found[bit.candidate].1.exposure[bit.exposure];
        let mask = match bit.end {
            None => Some(&mut exposure.hidden),
            Some(e) => exposure.lean[e].as_mut(),
        };
        if let Some(mask) = mask {
            *mask |= 1 << bit.point;
        }
    }
    cast
}

/// Every place other than `spot`'s within `max_distance` of it, each at one spot: with a `class`
/// and a nav grid the spot cheapest to walk to, sampled every grid cell, and `max_distance` bounds
/// the route cost; else the spot nearest in a straight line. In order of cost (else distance), then
/// place, then along.
///
/// # Errors
/// `L4153` at `""` (no cover), `/spot/place`, `/spot/along`, `/max_distance` or `/class`.
///
/// # Example
/// ```
/// use ludion_engine::{CoverConfig, CoverSpot, Engine, cover_neighbours};
///
/// let engine = Engine::builder().cover(CoverConfig::default()).build().unwrap();
/// let spot = CoverSpot { place: 1, along: 0.0 };
/// let error = cover_neighbours(engine.world(), spot, 10.0, None).unwrap_err();
/// assert_eq!(error.path.as_deref(), Some("/spot/place"));
/// ```
pub fn cover_neighbours(
    world: &World,
    spot: CoverSpot,
    max_distance: f32,
    class: Option<&str>,
) -> Result<Vec<CoverNeighbour>, Diagnostic> {
    let cover = cover_of(world)?;
    let Some(own) = cover.place(spot.place) else {
        return Err(invalid(
            "/spot/place",
            format!("there is no cover place {}", spot.place),
            "ask `Cover::places` for the places there are now",
        ));
    };
    if !spot.along.is_finite() {
        return Err(invalid(
            "/spot/along",
            format!("the cover query's `along` is {}", spot.along),
            "use metres from the place's `a`",
        ));
    }
    not_negative("/max_distance", max_distance)?;
    let cell = match class {
        Some(class) => {
            nav::route_cell_size(world, class).map_err(|names| unknown_class(class, names))?
        }
        None => None,
    };
    let origin = own.at(spot.along);
    // Height is bounded too: every route edge costs at least its 3D length and each end snaps within
    // 1 m, which `REACH_PAD` covers, so no place farther on any axis is within `max_distance`.
    let reach = max_distance + REACH_PAD;
    let near: Vec<&Place> = cover
        .places_in(origin.map(|v| v - reach), origin.map(|v| v + reach))
        .into_iter()
        .filter(|place| place.id != spot.place)
        .collect();
    let neighbour = |place: &Place, along: f32, cost: Option<f32>| {
        let position = place.at(along);
        CoverNeighbour {
            spot: CoverSpot {
                place: place.id,
                along,
            },
            position,
            distance: straight(origin, position),
            cost,
        }
    };

    let mut found: Vec<CoverNeighbour> = Vec::new();
    if let (Some(class), Some(cell)) = (class, cell) {
        let samples: Vec<(usize, f32)> = near
            .iter()
            .enumerate()
            .flat_map(|(i, place)| alongs(length(place), cell).map(move |along| (i, along)))
            .collect();
        let to: Vec<[f32; 3]> = samples
            .iter()
            .map(|&(i, along)| near[i].at(along))
            .collect();
        let costs = nav::route_costs(world, class, origin, &to, to.len(), max_distance)
            .map_err(|names| unknown_class(class, names))?
            .unwrap_or_default();
        let mut best: Vec<Option<(f32, f32)>> = vec![None; near.len()];
        // The samples of a place run from `a`, so a tie keeps the lower `along`.
        for (&(i, along), cost) in samples.iter().zip(costs) {
            if cost.is_finite() && cost <= max_distance && best[i].is_none_or(|(c, _)| cost < c) {
                best[i] = Some((cost, along));
            }
        }
        found.extend(
            near.iter()
                .zip(best)
                .filter_map(|(place, best)| best.map(|(c, a)| neighbour(place, a, Some(c)))),
        );
    } else {
        found.extend(
            near.iter()
                .map(|place| neighbour(place, nearest_along(place, origin), None))
                .filter(|n| n.distance <= max_distance),
        );
    }
    found.sort_by(|a, b| {
        a.cost
            .unwrap_or(a.distance)
            .total_cmp(&b.cost.unwrap_or(b.distance))
            .then(a.spot.place.cmp(&b.spot.place))
            .then(a.spot.along.total_cmp(&b.spot.along))
    });
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CoverConfig, Engine, cover_update};

    /// A 4 m wall, 1 m high, on a floor.
    const SCENE: &str = concat!(
        "format: 1\n",
        "physics:\n",
        "  space: free\n",
        "entities:\n",
        "  - name: floor\n",
        "    components:\n",
        "      Transform:\n",
        "        translation:\n",
        "          - 0.0\n",
        "          - -0.5\n",
        "          - 0.0\n",
        "      Collider:\n",
        "        shape:\n",
        "          box:\n",
        "            half_extents:\n",
        "              - 10.0\n",
        "              - 0.5\n",
        "              - 10.0\n",
        "        body: static\n",
        "  - name: wall\n",
        "    components:\n",
        "      Transform:\n",
        "        translation:\n",
        "          - 0.0\n",
        "          - 0.5\n",
        "          - 0.0\n",
        "      Collider:\n",
        "        shape:\n",
        "          box:\n",
        "            half_extents:\n",
        "              - 2.0\n",
        "              - 0.5\n",
        "              - 0.25\n",
        "        body: static\n",
    );

    #[test]
    fn rays_are_cast_only_for_the_candidates_kept_and_their_leans() {
        let mut engine = Engine::builder()
            .cover(CoverConfig::default())
            .system("cover_update", cover_update)
            .build()
            .expect("boots");
        engine.load_inline_scene(SCENE).expect("the scene loads");
        engine.advance_live();
        engine.advance_live();
        let point = |height: f32| SightPoint {
            offset: [0.0, height, 0.0],
            blocked_by: vec!["default".to_string()].into(),
        };
        let open = SightPoint {
            offset: [0.0, 1.0, 0.0],
            blocked_by: Default::default(),
        };
        let threat = |x: f32| CoverThreat {
            eye: [x, 1.6, 8.0],
            entity: None,
        };
        let mut request = CoverRequest::new(
            [0.0, 0.0, -3.0],
            [-10.0, -1.0, -10.0],
            [10.0, 3.0, 10.0],
            vec![threat(0.0), threat(3.0)],
            vec![vec![point(0.7), open], vec![point(1.6)]],
        );
        for max_results in [1, 4, 256] {
            request.max_results = max_results;
            let (found, rays) =
                candidates(engine.world(), &request, &mut || {}).expect("a valid request");
            assert!(!found.is_empty());
            // Two threats, two points that can be blocked, standing and at each lean offered.
            let stances: usize = found
                .iter()
                .map(|c| 1 + c.exposure[0].lean.iter().flatten().count())
                .sum();
            assert_eq!(rays as usize, stances * 2 * 2, "{max_results}");
            assert!(rays <= max_results * 2 * 3 * 3, "{rays}");
        }
    }
}
