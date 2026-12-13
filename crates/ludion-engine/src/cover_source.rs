//! What [`Cover`](crate::Cover) is derived from: [`CoverConfig`], and the static solids of a
//! [`PhysicsWorld`] as a [`CoverWorld`].

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_cover::{CoverSolid, CoverWorld, Ground, SideSegment, SolidSource};
use ludion_physics::{LayerSet, PhysicsWorld, Solid, SolidPick, SolidView};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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

/// Which static bodies offer cover, what a body is and what counts as protecting it. Metres and
/// degrees.
///
/// Every static body protects and blocks; only those on one of [`layers`](Self::layers) offer a
/// place.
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
    /// The layers whose static bodies offer cover, by body layer or `QueryLayers`; `["default"]`
    /// by default, never empty.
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

/// The static solids of one physics world, each marked by whether it offers cover.
pub(crate) struct StaticSolids<'w> {
    physics: &'w PhysicsWorld,
    solids: Vec<CoverSolid>,
}

impl<'w> StaticSolids<'w> {
    /// `solids` must be the list just read from `physics`; `offers` says which of them offer.
    pub(crate) fn new(
        physics: &'w PhysicsWorld,
        solids: &[Solid],
        offers: impl Fn(&Solid) -> bool,
    ) -> Self {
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
        Self { physics, solids }
    }
}

/// A few solids of a [`StaticSolids`], posed about a local origin.
pub(crate) struct Local<'w> {
    view: SolidView<'w>,
    offers: Vec<bool>,
}

impl CoverWorld for StaticSolids<'_> {
    type Local<'a>
        = Local<'a>
    where
        Self: 'a;

    fn solids(&self) -> &[CoverSolid] {
        &self.solids
    }

    fn local(&self, origin: [f32; 3], picks: &[usize]) -> Local<'_> {
        let chosen: Vec<SolidPick> = picks
            .iter()
            .map(|&i| SolidPick {
                entity: self.solids[i].entity,
                pose: None,
            })
            .collect();
        Local {
            view: self
                .physics
                .solid_view(origin, &chosen)
                .expect("the picks are solids this world just listed, at their own poses"),
            offers: picks.iter().map(|&i| self.solids[i].offers).collect(),
        }
    }

    fn side_cells(&self, solid: usize, max_tilt_deg: f32) -> Option<Vec<[i32; 2]>> {
        side_cells(self.physics, &self.solids[solid], max_tilt_deg)
    }
}

/// [`CoverWorld::side_cells`] from a view of the one solid about an origin on the cell grid, near
/// enough to it that no precision is lost.
fn side_cells(
    physics: &PhysicsWorld,
    solid: &CoverSolid,
    max_tilt_deg: f32,
) -> Option<Vec<[i32; 2]>> {
    let cell = ludion_cover::CELL;
    let at: [i32; 3] =
        std::array::from_fn(|i| ((solid.min[i] + solid.max[i]) * 0.5 / cell).round() as i32);
    let pick = SolidPick {
        entity: solid.entity,
        pose: None,
    };
    let view = physics
        .solid_view(at.map(|c| c as f32 * cell), &[pick])
        .expect("a solid this world just listed, at its own pose");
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
