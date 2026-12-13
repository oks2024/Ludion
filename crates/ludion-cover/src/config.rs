//! [`CoverConfig`], the numbers runs, places and moves are derived with.

use std::fmt;

/// A protected height that means something to the game, by name.
///
/// # Example
/// ```
/// use ludion_cover::Level;
///
/// let waist = Level { name: "waist".into(), height: 1.0 };
/// assert_eq!(waist.height, 1.0);
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    /// Its name, unique among the levels.
    pub name: String,
    /// The least protected height, in metres above the floor, that reaches it.
    pub height: f32,
}

/// What a body is and what counts as protecting it. Metres and degrees. The functions that take a
/// config expect a [valid](Self::validate) one.
///
/// # Example
/// ```
/// use ludion_cover::CoverConfig;
///
/// let config = CoverConfig { radius: 0.3, ..CoverConfig::default() };
/// assert!(config.validate().is_ok());
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct CoverConfig {
    /// The standing body's radius; 0.4 is a standing adult.
    pub radius: f32,
    /// The standing body's height; 1.8 is a standing adult.
    pub height: f32,
    /// The levels, lowest first. The default `low` 0.8 and `high` 1.7 sit so that, less
    /// [`level_tolerance`](Self::level_tolerance), each still hides its own sight point (0.7
    /// crouched, 1.6 standing).
    pub levels: Vec<Level>,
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
        let level = |name: &str, height| Level {
            name: name.to_owned(),
            height,
        };
        Self {
            radius: 0.4,
            height: 1.8,
            levels: vec![level("low", 0.8), level("high", 1.7)],
            level_tolerance: 0.1,
            min_width: 0.5,
            max_face_tilt_deg: 30.0,
            max_slope_deg: 45.0,
            step_height: 0.35,
            floor_gap: 0.2,
            min_opening: 0.3,
            join_gap: 0.2,
            join_offset: 0.05,
            join_angle_deg: 10.0,
            depth: 1.0,
            station_spacing: 0.25,
            lean_reach: 0.8,
            over_height: 1.3,
            sight_height: 1.6,
            vault_height: 1.2,
            vault_depth: 1.0,
            vault_drop: 1.0,
        }
    }
}

/// Why a [`CoverConfig`] is refused.
///
/// # Example
/// ```
/// use ludion_cover::CoverConfig;
///
/// let fault = CoverConfig { radius: -1.0, ..CoverConfig::default() }.validate().unwrap_err();
/// assert_eq!(fault.field, "radius");
/// assert_eq!(fault.to_string(), "`radius` is -1.0; it must be above zero");
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigFault {
    /// The field at fault.
    pub field: &'static str,
    /// What it holds.
    pub value: String,
    /// What it may hold.
    pub allowed: &'static str,
}

impl fmt::Display for ConfigFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            field,
            value,
            allowed,
        } = self;
        write!(f, "`{field}` is {value}; it must be {allowed}")
    }
}

impl std::error::Error for ConfigFault {}

fn fault(field: &'static str, value: impl fmt::Debug, allowed: &'static str) -> ConfigFault {
    ConfigFault {
        field,
        value: format!("{value:?}"),
        allowed,
    }
}

impl CoverConfig {
    /// Checks every field against what it may hold, reporting the first that fails.
    ///
    /// # Errors
    /// The [`ConfigFault`] of that field.
    ///
    /// # Example
    /// ```
    /// use ludion_cover::CoverConfig;
    ///
    /// assert!(CoverConfig::default().validate().is_ok());
    /// ```
    pub fn validate(&self) -> Result<(), ConfigFault> {
        let lengths = [
            ("radius", self.radius),
            ("height", self.height),
            ("min_width", self.min_width),
            ("step_height", self.step_height),
            ("min_opening", self.min_opening),
            ("depth", self.depth),
            ("station_spacing", self.station_spacing),
            ("sight_height", self.sight_height),
        ];
        for (field, value) in lengths {
            if !(value.is_finite() && value > 0.0) {
                return Err(fault(field, value, "above zero"));
            }
        }
        let margins = [
            ("floor_gap", self.floor_gap),
            ("join_gap", self.join_gap),
            ("join_offset", self.join_offset),
            ("level_tolerance", self.level_tolerance),
            ("lean_reach", self.lean_reach),
            ("over_height", self.over_height),
            ("vault_height", self.vault_height),
            ("vault_depth", self.vault_depth),
            ("vault_drop", self.vault_drop),
        ];
        for (field, value) in margins {
            if !(value.is_finite() && value >= 0.0) {
                return Err(fault(field, value, "zero or above"));
            }
        }
        let angles = [
            ("max_face_tilt_deg", self.max_face_tilt_deg),
            ("max_slope_deg", self.max_slope_deg),
            ("join_angle_deg", self.join_angle_deg),
        ];
        for (field, value) in angles {
            if !(0.0..=80.0).contains(&value) {
                return Err(fault(field, value, "from 0 to 80 degrees"));
            }
        }
        if self.height < 2.0 * self.radius {
            return Err(fault("height", self.height, "at least twice `radius`"));
        }
        if self.sight_height > self.height {
            return Err(fault("sight_height", self.sight_height, "at most `height`"));
        }
        if !(1..=8).contains(&self.levels.len()) {
            return Err(fault("levels", self.levels.len(), "1 to 8 levels long"));
        }
        for (i, level) in self.levels.iter().enumerate() {
            if level.name.is_empty() || self.levels[..i].iter().any(|l| l.name == level.name) {
                return Err(fault("levels", &level.name, "named, each name once"));
            }
            let below = i.checked_sub(1).map_or(0.0, |j| self.levels[j].height);
            if !(level.height.is_finite() && level.height > below) {
                return Err(fault("levels", level.height, "above zero and ascending"));
            }
        }
        if self.step_height >= self.height - 2.0 * self.radius {
            return Err(fault(
                "step_height",
                self.step_height,
                "below `height` less twice `radius`",
            ));
        }
        if self.level_tolerance >= self.levels[0].height {
            return Err(fault(
                "level_tolerance",
                self.level_tolerance,
                "below the lowest level",
            ));
        }
        Ok(())
    }

    /// The least protected height that reaches `level`.
    pub(crate) fn least(&self, level: &Level) -> f32 {
        level.height - self.level_tolerance
    }

    /// The lowest level's height.
    pub(crate) fn lowest(&self) -> f32 {
        self.levels.first().map_or(0.0, |l| l.height)
    }

    /// How far above a floor protection is looked for: 1 m over the body or the top level.
    pub(crate) fn scan_height(&self) -> f32 {
        let top = self.levels.last().map_or(0.0, |l| l.height);
        self.height.max(top) + 1.0
    }
}
