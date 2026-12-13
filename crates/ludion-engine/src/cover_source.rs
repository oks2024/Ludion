//! What [`Cover`](crate::Cover) is derived from: [`CoverConfig`], and the static and resting
//! solids of a [`PhysicsWorld`] as a [`CoverWorld`].

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_cover::{CoverSolid, CoverWorld, Ground, SideSegment, SolidSource};
use ludion_physics::{LayerSet, PhysicsWorld, Solid, SolidPick, SolidView};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::cover_rest::Pose;

/// A protected height that means something to the game, by name.
///
/// # Example
/// ```
/// use ludion_engine::CoverLevel;
///
/// let waist = CoverLevel { name: "waist".into(), height: 1.0 };
/// assert_eq!(waist.height, 1.0);
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CoverLevel {
    /// Its name, unique among the levels.
    pub name: String,
    /// The least protected height, in metres above the floor, that reaches it.
    pub height: f32,
}

/// Which bodies offer cover, what a body is and what counts as protecting it. Metres and
/// degrees.
///
/// Every static body protects and blocks, and so does a kinematic or rigid body that rests on one
/// of [`layers`](Self::layers); only bodies on those layers offer a place.
///
/// # Example
/// ```
/// use ludion_engine::CoverConfig;
/// use ludion_physics::LayerSet;
///
/// let config = CoverConfig {
///     layers: LayerSet::from(vec!["wall".to_string()]),
///     radius: 0.3,
///     ..CoverConfig::default()
/// };
/// assert!(config.validate().is_ok());
/// assert!(CoverConfig { radius: -1.0, ..config }.validate().is_err());
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CoverConfig {
    /// The layers whose bodies offer cover, by body layer or `QueryLayers`; `["default"]`
    /// by default, never empty. A kinematic or rigid body on one of them counts once it has rested
    /// ([`rest_ticks`](Self::rest_ticks)): every such body without an engine motor, a standing
    /// character included, also with `["default"]`.
    pub layers: LayerSet,
    /// The standing body's radius; 0.4 is a standing adult.
    pub radius: f32,
    /// The standing body's height; 1.8 is a standing adult.
    pub height: f32,
    /// The levels, lowest first. The default `low` 0.8 and `high` 1.7 sit so that, less
    /// [`level_tolerance`](Self::level_tolerance), each still hides its own sight point (0.7
    /// crouched, 1.6 standing).
    pub levels: Vec<CoverLevel>,
    /// How far under a level a height may fall and still count: bumps in the ground must not
    /// change a level.
    pub level_tolerance: f32,
    /// The narrowest side that hides a body.
    pub min_width: f32,
    /// How far from vertical a face may lean and still be a side; past it, it is a slope.
    pub max_face_tilt_deg: f32,
    /// The steepest floor a walking body stands on.
    pub max_slope_deg: f32,
    /// The highest rise a walking body steps over.
    pub step_height: f32,
    /// The space under a solid that still protects.
    pub floor_gap: f32,
    /// The least opening that counts: a smaller gap is too small to see through.
    pub min_opening: f32,
    /// The widest gap between two sides meant as one wall.
    pub join_gap: f32,
    /// The farthest two such sides may be out of line.
    pub join_offset: f32,
    /// The largest angle between two such sides.
    pub join_angle_deg: f32,
    /// How far behind a side a solid still protects.
    pub depth: f32,
    /// The farthest apart two probed stations are; features narrower than this may be missed.
    pub station_spacing: f32,
    /// How far to the side of where it stands a body can bring its eyes and arms. Zero: no lean.
    /// [`cover_candidates`](crate::cover_candidates) tests a leaning body as its sight points moved
    /// this far along the place, out past the end; a point offset sideways keeps its offset.
    pub lean_reach: f32,
    /// The highest protection a standing body sees over. Zero: nothing is seen over.
    pub over_height: f32,
    /// A standing body's sight point above its floor: it sees over a side only where the opening
    /// above the protection holds this height.
    pub sight_height: f32,
    /// The highest obstacle a body vaults. Zero: no vault.
    pub vault_height: f32,
    /// The deepest obstacle it vaults. Zero: no vault.
    pub vault_depth: f32,
    /// How far under the floor it starts from a vaulting body may land. Zero: no vault.
    pub vault_drop: f32,
    /// The speed, in metres per second, under which a moving body counts toward rest. It is how
    /// fast any point of the body goes, so turning counts too.
    pub rest_speed: f32,
    /// How many ticks a kinematic or rigid body on one of [`layers`](Self::layers) rests before it
    /// gives cover, at the start of a level too. Every body on a named layer counts, a standing
    /// character without an engine motor included, also with the default `["default"]`. 1 to 65535.
    pub rest_ticks: u32,
    /// Two spots on one place conflict when they are closer than this along it: only one of them
    /// is held. 0.8, twice the default [`radius`](Self::radius), keeps two such bodies apart.
    pub spot_spacing: f32,
    /// The farthest a hold follows its place from where it was claimed, before it is lost. 0.4 is
    /// one default [`radius`](Self::radius): past it the body no longer stands where it was
    /// protected. Under [`join_offset`](Self::join_offset) a wall that is joined anew may lose
    /// holds.
    pub hold_drift: f32,
}

impl Default for CoverConfig {
    fn default() -> Self {
        let ludion_cover::CoverConfig {
            radius,
            height,
            levels,
            level_tolerance,
            min_width,
            max_face_tilt_deg,
            max_slope_deg,
            step_height,
            floor_gap,
            min_opening,
            join_gap,
            join_offset,
            join_angle_deg,
            depth,
            station_spacing,
            lean_reach,
            over_height,
            sight_height,
            vault_height,
            vault_depth,
            vault_drop,
        } = ludion_cover::CoverConfig::default();
        Self {
            layers: LayerSet::from(vec!["default".to_owned()]),
            radius,
            height,
            levels: levels
                .into_iter()
                .map(|level| CoverLevel {
                    name: level.name,
                    height: level.height,
                })
                .collect(),
            level_tolerance,
            min_width,
            max_face_tilt_deg,
            max_slope_deg,
            step_height,
            floor_gap,
            min_opening,
            join_gap,
            join_offset,
            join_angle_deg,
            depth,
            station_spacing,
            lean_reach,
            over_height,
            sight_height,
            vault_height,
            vault_depth,
            vault_drop,
            rest_speed: 0.05,
            rest_ticks: 15,
            spot_spacing: 0.8,
            hold_drift: 0.4,
        }
    }
}

fn invalid(path: String, what: String, help: String) -> Diagnostic {
    Diagnostic::new(code::COVER_CONFIG_INVALID, what)
        .with_path(path)
        .with_help(help)
}

impl CoverConfig {
    /// Checks every field against what it may hold, reporting the first that fails.
    ///
    /// # Errors
    /// `L4150`, with a pointer to the field: a number outside its range, a level list the field's
    /// documentation does not allow, or `layers` empty or with an empty or repeated name.
    ///
    /// # Example
    /// ```
    /// use ludion_engine::CoverConfig;
    ///
    /// let fault = CoverConfig { levels: Vec::new(), ..CoverConfig::default() }
    ///     .validate()
    ///     .unwrap_err();
    /// assert_eq!(fault.path.as_deref(), Some("/levels"));
    /// ```
    pub fn validate(&self) -> Result<(), Diagnostic> {
        if let Err(fault) = self.rules().validate() {
            return Err(invalid(
                format!("/{}", fault.field),
                fault.to_string(),
                format!("make `{}` {}", fault.field, fault.allowed),
            ));
        }
        if !(self.rest_speed > 0.0 && self.rest_speed.is_finite()) {
            return Err(invalid(
                "/rest_speed".to_owned(),
                format!("cover `rest_speed` is {}, not a speed", self.rest_speed),
                "make `rest_speed` above 0, e.g. 0.05".to_owned(),
            ));
        }
        if self.rest_ticks == 0 {
            return Err(invalid(
                "/rest_ticks".to_owned(),
                "cover `rest_ticks` is 0, so a body would never have to rest".to_owned(),
                "make `rest_ticks` 1 or more, e.g. 15".to_owned(),
            ));
        }
        // `CoverRest::rest` counts 1/65536 of a tick in a `u32`.
        if self.rest_ticks > u32::from(u16::MAX) {
            return Err(invalid(
                "/rest_ticks".to_owned(),
                format!(
                    "cover `rest_ticks` is {}, more than a rest can count",
                    self.rest_ticks
                ),
                "make `rest_ticks` at most 65535; 15 is a quarter second".to_owned(),
            ));
        }
        if !(self.spot_spacing > 0.0 && self.spot_spacing.is_finite()) {
            return Err(invalid(
                "/spot_spacing".to_owned(),
                format!(
                    "cover `spot_spacing` is {}, not a distance",
                    self.spot_spacing
                ),
                "make `spot_spacing` above 0, e.g. 0.8".to_owned(),
            ));
        }
        if !(self.hold_drift >= 0.0 && self.hold_drift.is_finite()) {
            return Err(invalid(
                "/hold_drift".to_owned(),
                format!("cover `hold_drift` is {}, not a distance", self.hold_drift),
                "make `hold_drift` 0 or above, e.g. 0.4".to_owned(),
            ));
        }
        if self.layers.is_empty() {
            return Err(invalid(
                "/layers".to_owned(),
                "cover `layers` is empty, so nothing offers cover".to_owned(),
                "name a layer, e.g. `default`".to_owned(),
            ));
        }
        let names = self.layers.as_slice();
        for (i, name) in names.iter().enumerate() {
            if name.is_empty() || names[..i].contains(name) {
                return Err(invalid(
                    format!("/layers/{i}"),
                    format!("cover `layers` entry {i} is `{name}`, empty or repeated"),
                    "name each layer once".to_owned(),
                ));
            }
        }
        Ok(())
    }

    /// The numbers the places are derived with. Destructured so a new field cannot be left out.
    pub(crate) fn rules(&self) -> ludion_cover::CoverConfig {
        let Self {
            layers: _,
            radius,
            height,
            levels,
            level_tolerance,
            min_width,
            max_face_tilt_deg,
            max_slope_deg,
            step_height,
            floor_gap,
            min_opening,
            join_gap,
            join_offset,
            join_angle_deg,
            depth,
            station_spacing,
            lean_reach,
            over_height,
            sight_height,
            vault_height,
            vault_depth,
            vault_drop,
            rest_speed: _,
            rest_ticks: _,
            spot_spacing: _,
            hold_drift: _,
        } = self;
        ludion_cover::CoverConfig {
            radius: *radius,
            height: *height,
            levels: levels
                .iter()
                .map(|level| ludion_cover::Level {
                    name: level.name.clone(),
                    height: level.height,
                })
                .collect(),
            level_tolerance: *level_tolerance,
            min_width: *min_width,
            max_face_tilt_deg: *max_face_tilt_deg,
            max_slope_deg: *max_slope_deg,
            step_height: *step_height,
            floor_gap: *floor_gap,
            min_opening: *min_opening,
            join_gap: *join_gap,
            join_offset: *join_offset,
            join_angle_deg: *join_angle_deg,
            depth: *depth,
            station_spacing: *station_spacing,
            lean_reach: *lean_reach,
            over_height: *over_height,
            sight_height: *sight_height,
            vault_height: *vault_height,
            vault_depth: *vault_depth,
            vault_drop: *vault_drop,
        }
    }
}

/// The solids of one physics world that cover reads, each marked by whether it offers.
pub(crate) struct CoverSolids<'w> {
    physics: &'w PhysicsWorld,
    solids: Vec<CoverSolid>,
    /// Where each of `solids` is read: a mover at its settled pose, a static at its own (`None`).
    poses: Vec<Option<Pose>>,
}

impl<'w> CoverSolids<'w> {
    /// `solids`, ascending, must be what `physics` holds at `settled`'s poses; `settled` ascends
    /// too, and `offers` says which solids offer.
    pub(crate) fn new(
        physics: &'w PhysicsWorld,
        solids: &[Solid],
        settled: &[(EntityId, Pose)],
        offers: impl Fn(&Solid) -> bool,
    ) -> Self {
        let poses = solids
            .iter()
            .map(|solid| {
                settled
                    .binary_search_by_key(&solid.entity, |&(entity, _)| entity)
                    .ok()
                    .map(|i| settled[i].1)
            })
            .collect();
        let solids = solids
            .iter()
            .map(|solid| CoverSolid {
                entity: solid.entity,
                min: solid.min,
                max: solid.max,
                offers: offers(solid),
                hollow: solid.hollow,
            })
            .collect();
        Self {
            physics,
            solids,
            poses,
        }
    }

    fn pick(&self, solid: usize) -> SolidPick {
        SolidPick {
            entity: self.solids[solid].entity,
            pose: self.poses[solid],
        }
    }
}

/// A few solids of a [`CoverSolids`], posed about a local origin.
pub(crate) struct Local<'w> {
    view: SolidView<'w>,
    offers: Vec<bool>,
}

impl CoverWorld for CoverSolids<'_> {
    type Local<'a>
        = Local<'a>
    where
        Self: 'a;

    fn solids(&self) -> &[CoverSolid] {
        &self.solids
    }

    fn local(&self, origin: [f32; 3], picks: &[usize]) -> Local<'_> {
        let chosen: Vec<SolidPick> = picks.iter().map(|&i| self.pick(i)).collect();
        Local {
            view: self
                .physics
                .solid_view(origin, &chosen)
                .expect("the picks are solids this world just listed, at poses it gave"),
            offers: picks.iter().map(|&i| self.solids[i].offers).collect(),
        }
    }

    fn side_cells(&self, solid: usize, max_tilt_deg: f32) -> Option<Vec<[i32; 2]>> {
        side_cells(
            self.physics,
            &self.solids[solid],
            self.pick(solid),
            max_tilt_deg,
        )
    }
}

/// [`CoverWorld::side_cells`] from a view of the one solid about an origin on the cell grid, near
/// enough to it that no precision is lost.
fn side_cells(
    physics: &PhysicsWorld,
    solid: &CoverSolid,
    pick: SolidPick,
    max_tilt_deg: f32,
) -> Option<Vec<[i32; 2]>> {
    let cell = ludion_cover::CELL;
    let at: [i32; 3] =
        std::array::from_fn(|i| ((solid.min[i] + solid.max[i]) * 0.5 / cell).round() as i32);
    let view = physics
        .solid_view(at.map(|c| c as f32 * cell), &[pick])
        .expect("a solid this world just listed, at a pose it gave");
    let cells = view.side_cells(0, cell, max_tilt_deg)?;
    Some(
        cells
            .into_iter()
            .map(|[x, z]| [x + at[0], z + at[2]])
            .collect(),
    )
}

impl SolidSource for Local<'_> {
    fn solid_count(&self) -> usize {
        self.view.solids().len()
    }

    fn solid(&self, index: usize) -> CoverSolid {
        let solid = self.view.solids()[index];
        CoverSolid {
            entity: solid.entity,
            min: solid.min,
            max: solid.max,
            offers: self.offers[index],
            hollow: solid.hollow,
        }
    }

    fn slice(
        &self,
        index: usize,
        height: f32,
        min: [f32; 2],
        max: [f32; 2],
        out: &mut Vec<SideSegment>,
    ) {
        let mut segments = Vec::new();
        self.view.slice(index, height, min, max, &mut segments);
        out.clear();
        out.extend(segments.into_iter().map(|s| SideSegment {
            a: s.a,
            b: s.b,
            outward: s.outward,
            tilt_deg: s.tilt_deg,
            round: s.round,
        }));
    }

    fn floor_heights(
        &self,
        min: [f32; 3],
        max: [f32; 3],
        max_slope_deg: f32,
        out: &mut Vec<[f32; 2]>,
    ) {
        self.view.floor_heights(min, max, max_slope_deg, out);
    }

    fn floor_below(&self, point: [f32; 3], max_drop: f32) -> Option<Ground> {
        self.view.floor_below(point, max_drop).map(|floor| Ground {
            y: floor.y,
            normal: floor.normal,
        })
    }

    fn body_fits(&self, feet: [f32; 3], radius: f32, height: f32) -> bool {
        self.view.body_fits(feet, radius, height)
    }

    fn blocked_heights(
        &self,
        from: [f32; 2],
        to: [f32; 2],
        low: f32,
        high: f32,
        out: &mut Vec<[f32; 2]>,
    ) {
        self.view.blocked_heights(from, to, low, high, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_is_the_crates_default() {
        assert_eq!(
            CoverConfig::default().rules(),
            ludion_cover::CoverConfig::default()
        );
    }

    #[test]
    fn every_field_reaches_the_rules() {
        let config = CoverConfig {
            layers: LayerSet::from(vec!["wall".to_owned()]),
            radius: 1.0,
            height: 2.0,
            levels: vec![CoverLevel {
                name: "one".to_owned(),
                height: 3.0,
            }],
            level_tolerance: 4.0,
            min_width: 5.0,
            max_face_tilt_deg: 6.0,
            max_slope_deg: 7.0,
            step_height: 8.0,
            floor_gap: 9.0,
            min_opening: 10.0,
            join_gap: 11.0,
            join_offset: 12.0,
            join_angle_deg: 13.0,
            depth: 14.0,
            station_spacing: 15.0,
            lean_reach: 16.0,
            over_height: 17.0,
            sight_height: 21.0,
            vault_height: 18.0,
            vault_depth: 19.0,
            vault_drop: 20.0,
            rest_speed: 22.0,
            rest_ticks: 23,
            spot_spacing: 24.0,
            hold_drift: 25.0,
        };
        let expected = ludion_cover::CoverConfig {
            radius: 1.0,
            height: 2.0,
            levels: vec![ludion_cover::Level {
                name: "one".to_owned(),
                height: 3.0,
            }],
            level_tolerance: 4.0,
            min_width: 5.0,
            max_face_tilt_deg: 6.0,
            max_slope_deg: 7.0,
            step_height: 8.0,
            floor_gap: 9.0,
            min_opening: 10.0,
            join_gap: 11.0,
            join_offset: 12.0,
            join_angle_deg: 13.0,
            depth: 14.0,
            station_spacing: 15.0,
            lean_reach: 16.0,
            over_height: 17.0,
            sight_height: 21.0,
            vault_height: 18.0,
            vault_depth: 19.0,
            vault_drop: 20.0,
        };
        assert_eq!(config.rules(), expected);
    }
}
