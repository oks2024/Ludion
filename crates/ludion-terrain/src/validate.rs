//! Semantic checks over a parsed [`TerrainDocument`]: everything the schema cannot say.
//!
//! Every rule collects, never stops at the first, and names its value with a JSON Pointer.

use crate::document::{
    Band, ClampStep, HeightStep, LayerMaterial, MAX_HEIGHT_METRES, MAX_LAYERS,
    MAX_PATH_BREADTH_METRES, MAX_PATH_OVERHANG_METRES, MAX_PATH_POINTS, MAX_PATH_SAMPLES,
    MAX_POINTS_PER_SIDE, MAX_SMOOTH_CELLS, MAX_SPACING_METRES, MAX_SPAN_METRES,
    MAX_TOTAL_PATH_POINTS, MAX_TOTAL_PATH_SAMPLES, MIN_SPACING_METRES, Mask, NoiseStep,
    ScatterLayer, TerrainDocument,
};
use crate::far::far_size;
use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, DiagnosticCode};
use ludion_core::math::sqrt;
use ludion_core::suggest::nearest;
use std::collections::BTreeSet;

/// Where a mask sits, which decides whether it may read layers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Site {
    Step,
    LayerRule,
    ScatterRule,
}

struct Checker<'a> {
    doc: &'a TerrainDocument,
    out: Vec<Diagnostic>,
}

/// Checks `doc` and returns every problem found, in document order.
///
/// # Errors
/// Not a `Result`: an empty list means the document is valid. Codes are `L1774` limits, `L1775`
/// values, `L1776` masks and `L1777` names.
pub fn validate(doc: &TerrainDocument) -> Vec<Diagnostic> {
    let mut c = Checker {
        doc,
        out: Vec::new(),
    };
    c.limits();
    c.names();
    c.paths();
    c.path_cost();
    c.heights();
    c.layers();
    c.scatter();
    c.out
}

impl Checker<'_> {
    fn push(&mut self, code: DiagnosticCode, message: String, pointer: &str, help: &str) {
        self.out.push(
            Diagnostic::new(code, message)
                .with_path(pointer)
                .with_help(help),
        );
    }

    fn value(&mut self, message: String, pointer: &str, help: &str) {
        self.push(code::TERRAIN_VALUE, message, pointer, help);
    }

    /// Reports a non-finite number; true when `v` is finite.
    fn finite(&mut self, v: f32, pointer: &str) -> bool {
        if v.is_finite() {
            return true;
        }
        self.value(
            format!("{v} is not a finite number"),
            pointer,
            "use an ordinary number",
        );
        false
    }

    fn positive(&mut self, v: f32, pointer: &str, what: &str) {
        if self.finite(v, pointer) && v <= 0.0 {
            self.value(
                format!("{what} is {v}, which must be greater than zero"),
                pointer,
                "use a positive number",
            );
        }
    }

    fn non_negative(&mut self, v: Option<f32>, pointer: &str, what: &str) {
        if let Some(v) = v
            && self.finite(v, pointer)
            && v < 0.0
        {
            self.value(
                format!("{what} is {v}, which must not be negative"),
                pointer,
                "use zero or a positive number",
            );
        }
    }

    /// Reports a magnitude above `max`; a non-finite `v` is [`Self::finite`]'s to report.
    fn cap(&mut self, v: f32, max: f32, pointer: &str, what: &str) {
        if v.is_finite() && v.abs() > max {
            self.value(
                format!("{what} is {v}, whose magnitude must be at most {max}"),
                pointer,
                "use a smaller number",
            );
        }
    }

    /// A signed number of metres on the vertical axis.
    fn height(&mut self, v: f32, pointer: &str, what: &str) {
        if self.finite(v, pointer) {
            self.cap(v, MAX_HEIGHT_METRES, pointer, what);
        }
    }

    /// A positive horizontal length in metres.
    fn span(&mut self, v: f32, pointer: &str, what: &str) {
        self.positive(v, pointer, what);
        self.cap(v, MAX_SPAN_METRES, pointer, what);
    }

    fn octave_shape(&mut self, s: &NoiseStep, at: &str) {
        if let Some(v) = s.lacunarity
            && self.finite(v, &format!("{at}/lacunarity"))
            && !(1.0..=4.0).contains(&v)
        {
            self.value(
                format!("lacunarity {v} is outside [1, 4]"),
                &format!("{at}/lacunarity"),
                "use a multiplier such as 2",
            );
        }
        if let Some(v) = s.gain
            && self.finite(v, &format!("{at}/gain"))
            && !(v > 0.0 && v <= 1.0)
        {
            self.value(
                format!("gain {v} is outside (0, 1]"),
                &format!("{at}/gain"),
                "use a multiplier such as 0.5",
            );
        }
    }

    fn limits(&mut self) {
        let doc = self.doc;
        for (axis, side) in doc.size.iter().enumerate() {
            if !(2..=MAX_POINTS_PER_SIDE).contains(side) {
                self.push(
                    code::TERRAIN_LIMIT,
                    format!("size {side} is outside 2..={MAX_POINTS_PER_SIDE} points per side"),
                    &format!("/size/{axis}"),
                    "use a size such as 1025",
                );
            }
        }
        if !(MIN_SPACING_METRES..=MAX_SPACING_METRES).contains(&doc.spacing) {
            self.push(
                code::TERRAIN_LIMIT,
                format!(
                    "spacing {} is outside {MIN_SPACING_METRES}..={MAX_SPACING_METRES} m",
                    doc.spacing
                ),
                "/spacing",
                "use a spacing in metres such as 1.0",
            );
        }
        if doc.layers.len() > MAX_LAYERS {
            self.push(
                code::TERRAIN_LIMIT,
                format!(
                    "{} layers declared; at most {MAX_LAYERS} are supported",
                    doc.layers.len()
                ),
                &format!("/layers/{MAX_LAYERS}"),
                "merge or drop layers",
            );
        }
        for (i, layer) in doc.scatter.iter().enumerate() {
            if layer.kinds.is_empty() {
                self.push(
                    code::TERRAIN_LIMIT,
                    format!("scatter layer `{}` has no kinds", layer.name),
                    &format!("/scatter/{i}/kinds"),
                    "list at least one kind with a `mesh`",
                );
            }
        }
        if let Some(far) = &doc.far {
            self.positive(far.width, "/far/width", "the far ring width");
            if self.finite(far.spacing, "/far/spacing")
                && doc.spacing.is_finite()
                && far.spacing < doc.spacing
            {
                self.push(
                    code::TERRAIN_LIMIT,
                    format!(
                        "far spacing {} is finer than the terrain spacing {}",
                        far.spacing, doc.spacing
                    ),
                    "/far/spacing",
                    "make the far ring at least as coarse as the terrain",
                );
            }
            if [far.width, far.spacing]
                .iter()
                .all(|v| v.is_finite() && *v > 0.0)
            {
                let side = far_size(doc, far).into_iter().max().unwrap_or(0);
                if side > MAX_POINTS_PER_SIDE {
                    self.push(
                        code::TERRAIN_LIMIT,
                        format!(
                            "the far ring needs {side} points per side; at most \
                             {MAX_POINTS_PER_SIDE} are supported"
                        ),
                        "/far/width",
                        "narrow far.width or coarsen far.spacing",
                    );
                }
            }
        }
    }

    fn names(&mut self) {
        let doc = self.doc;
        let lists: [(&str, Vec<&str>); 3] = [
            ("paths", doc.paths.iter().map(|p| p.name.as_str()).collect()),
            (
                "layers",
                doc.layers.iter().map(|l| l.name.as_str()).collect(),
            ),
            (
                "scatter",
                doc.scatter.iter().map(|s| s.name.as_str()).collect(),
            ),
        ];
        for (list, names) in lists {
            let mut seen = BTreeSet::new();
            for (i, name) in names.into_iter().enumerate() {
                let pointer = format!("/{list}/{i}/name");
                if name.is_empty() {
                    self.push(
                        code::TERRAIN_NAME,
                        format!("an entry of `{list}` has an empty name"),
                        &pointer,
                        "give it a name",
                    );
                } else if !seen.insert(name) {
                    self.push(
                        code::TERRAIN_NAME,
                        format!("`{name}` is declared twice in `{list}`"),
                        &pointer,
                        "rename one of them",
                    );
                }
            }
        }
    }

    fn unknown(&mut self, kind: &str, name: &str, known: &[&str], pointer: &str) {
        let help = match nearest(name, known.iter().copied()) {
            Some(near) => format!("did you mean `{near}`?"),
            None if known.is_empty() => format!("declare the {kind} first"),
            None => format!("declared: {}", known.join(", ")),
        };
        self.push(
            code::TERRAIN_NAME,
            format!("no {kind} named `{name}`"),
            pointer,
            &help,
        );
    }

    fn paths(&mut self) {
        let doc = self.doc;
        let reach = doc
            .extent()
            .map(|side| side / 2.0 + MAX_PATH_OVERHANG_METRES);
        let sized = doc.spacing.is_finite() && doc.spacing >= MIN_SPACING_METRES;
        for (i, path) in doc.paths.iter().enumerate() {
            let at = format!("/paths/{i}");
            if path.points.len() < 2 {
                self.value(
                    format!(
                        "path `{}` has {} point(s); it needs at least 2",
                        path.name,
                        path.points.len()
                    ),
                    &format!("{at}/points"),
                    "add points so it forms a line",
                );
            }
            for (k, p) in path.points.iter().enumerate() {
                let x = self.finite(p[0], &format!("{at}/points/{k}/0"));
                let z = self.finite(p[1], &format!("{at}/points/{k}/1"));
                if x && z && sized && (p[0].abs() > reach[0] || p[1].abs() > reach[1]) {
                    self.value(
                        format!(
                            "point [{}, {}] is more than {MAX_PATH_OVERHANG_METRES} m outside the terrain",
                            p[0], p[1]
                        ),
                        &format!("{at}/points/{k}"),
                        &format!(
                            "keep x within ±{} and z within ±{}",
                            reach[0], reach[1]
                        ),
                    );
                }
            }
            self.positive(path.width, &format!("{at}/width"), "the width");
            self.non_negative(path.bank, &format!("{at}/bank"), "the bank");
            let breadth = path.width + 2.0 * path.bank();
            self.cap(
                breadth,
                MAX_PATH_BREADTH_METRES,
                &format!("{at}/width"),
                "the width plus both banks",
            );
            if let Some(water) = &path.water {
                if water.len() != 1 && water.len() != path.points.len() {
                    self.value(
                        format!(
                            "`water` has {} values; it needs 1 or one per point ({})",
                            water.len(),
                            path.points.len()
                        ),
                        &format!("{at}/water"),
                        "give one level, or one per point",
                    );
                }
                for (k, w) in water.iter().enumerate() {
                    self.height(*w, &format!("{at}/water/{k}"), "the water level");
                }
            }
        }
    }

    /// Bounds what paths cost a bake. A total is reported once, at the path that crosses it.
    fn path_cost(&mut self) {
        let doc = self.doc;
        let sized = doc.spacing.is_finite() && doc.spacing >= MIN_SPACING_METRES;
        let (mut points, mut samples) = (0usize, 0.0f64);
        for (i, path) in doc.paths.iter().enumerate() {
            let at = format!("/paths/{i}/points");
            let count = path.points.len();
            if count > MAX_PATH_POINTS {
                self.push(
                    code::TERRAIN_LIMIT,
                    format!(
                        "path `{}` has {count} points; at most {MAX_PATH_POINTS} are supported",
                        path.name
                    ),
                    &at,
                    "simplify the line or split it into several paths",
                );
            }
            if points <= MAX_TOTAL_PATH_POINTS && points + count > MAX_TOTAL_PATH_POINTS {
                self.push(
                    code::TERRAIN_LIMIT,
                    format!("the paths hold more than {MAX_TOTAL_PATH_POINTS} points together"),
                    &at,
                    "simplify or drop paths",
                );
            }
            points += count;
            if !sized {
                continue;
            }
            let length: f64 = path
                .points
                .windows(2)
                .map(|w| {
                    let (dx, dz) = (w[1][0] - w[0][0], w[1][1] - w[0][1]);
                    f64::from(sqrt(dx * dx + dz * dz))
                })
                .sum();
            let needed = length / f64::from(doc.spacing);
            if !needed.is_finite() {
                continue;
            }
            if needed > MAX_PATH_SAMPLES {
                self.push(
                    code::TERRAIN_LIMIT,
                    format!(
                        "path `{}` is {length:.0} m long, more than {MAX_PATH_SAMPLES} grid spacings",
                        path.name
                    ),
                    &at,
                    "shorten the path or use a coarser `spacing`",
                );
            }
            if samples <= MAX_TOTAL_PATH_SAMPLES && samples + needed > MAX_TOTAL_PATH_SAMPLES {
                self.push(
                    code::TERRAIN_LIMIT,
                    format!(
                        "the paths are more than {MAX_TOTAL_PATH_SAMPLES} grid spacings long together"
                    ),
                    &at,
                    "shorten or drop paths, or use a coarser `spacing`",
                );
            }
            samples += needed;
        }
    }

    fn heights(&mut self) {
        let doc = self.doc;
        let mut images = 0;
        for (i, step) in doc.heights.iter().enumerate() {
            let at = format!("/heights/{i}");
            match step {
                HeightStep::Noise(s) => {
                    self.span(s.scale, &format!("{at}/scale"), "the scale");
                    self.height(s.height, &format!("{at}/height"), "the height");
                    if let Some(o) = s.octaves
                        && !(1..=16).contains(&o)
                    {
                        self.value(
                            format!("octaves {o} is outside 1..=16"),
                            &format!("{at}/octaves"),
                            "use 1 to 16 octaves",
                        );
                    }
                    self.octave_shape(s, &at);
                }
                HeightStep::Image(s) => {
                    images += 1;
                    if images == 2 {
                        self.value(
                            "more than one `image` step".to_string(),
                            &at,
                            "keep one heightmap image; combine others with masks",
                        );
                    }
                    self.cap(s.low, MAX_HEIGHT_METRES, &format!("{at}/low"), "low");
                    self.cap(s.high, MAX_HEIGHT_METRES, &format!("{at}/high"), "high");
                    if self.finite(s.low, &format!("{at}/low"))
                        & self.finite(s.high, &format!("{at}/high"))
                        && s.low >= s.high
                    {
                        self.value(
                            format!("low {} is not below high {}", s.low, s.high),
                            &format!("{at}/low"),
                            "make `low` smaller than `high`",
                        );
                    }
                }
                HeightStep::Stamp(s) => {
                    self.finite(s.at[0], &format!("{at}/at/0"));
                    self.finite(s.at[1], &format!("{at}/at/1"));
                    self.span(s.radius, &format!("{at}/radius"), "the radius");
                    self.height(s.height, &format!("{at}/height"), "the height");
                }
                HeightStep::Pad(s) => {
                    self.finite(s.at[0], &format!("{at}/at/0"));
                    self.finite(s.at[1], &format!("{at}/at/1"));
                    self.span(s.size[0], &format!("{at}/size/0"), "the size");
                    self.span(s.size[1], &format!("{at}/size/1"), "the size");
                    self.height(s.level, &format!("{at}/level"), "the level");
                    if let Some(y) = s.yaw {
                        self.finite(y, &format!("{at}/yaw"));
                    }
                    self.non_negative(s.falloff, &format!("{at}/falloff"), "the falloff");
                    if let Some(f) = s.falloff {
                        self.cap(f, MAX_SPAN_METRES, &format!("{at}/falloff"), "the falloff");
                    }
                }
                HeightStep::Path(s) => {
                    let depth = format!("{at}/depth");
                    self.non_negative(Some(s.depth), &depth, "the depth");
                    self.cap(s.depth, MAX_HEIGHT_METRES, &depth, "the depth");
                    if doc.path(&s.path).is_none() {
                        let known: Vec<&str> = doc.paths.iter().map(|p| p.name.as_str()).collect();
                        self.unknown("path", &s.path, &known, &format!("{at}/path"));
                    }
                }
                HeightStep::Smooth(s) => {
                    let radius = format!("{at}/radius");
                    self.positive(s.radius, &radius, "the radius");
                    if doc.spacing.is_finite() && doc.spacing > 0.0 {
                        let max = MAX_SMOOTH_CELLS * doc.spacing;
                        self.cap(s.radius, max, &radius, "the radius");
                    }
                }
                HeightStep::Clamp(s) => self.clamp(s, &at),
                HeightStep::Relax(s) => {
                    if self.finite(s.max_slope, &format!("{at}/max_slope"))
                        && !(s.max_slope > 0.0 && s.max_slope < 90.0)
                    {
                        self.value(
                            format!("max_slope {} is outside (0, 90) degrees", s.max_slope),
                            &format!("{at}/max_slope"),
                            "use a slope such as 35",
                        );
                    }
                    if let Some(p) = s.passes
                        && !(1..=64).contains(&p)
                    {
                        self.value(
                            format!("passes {p} is outside 1..=64"),
                            &format!("{at}/passes"),
                            "use 1 to 64 passes",
                        );
                    }
                }
            }
            if let Some(mask) = step.mask() {
                self.mask(mask, &format!("{at}/mask"), Site::Step);
            }
        }
    }

    fn clamp(&mut self, s: &ClampStep, at: &str) {
        match (s.min, s.max) {
            (None, None) => self.value(
                "a `clamp` step needs `min`, `max` or both".to_string(),
                at,
                "add a bound",
            ),
            (min, max) => {
                for (name, v) in [("min", min), ("max", max)] {
                    if let Some(v) = v {
                        self.cap(v, MAX_HEIGHT_METRES, &format!("{at}/{name}"), name);
                    }
                }
                let lo = min.is_none_or(|v| self.finite(v, &format!("{at}/min")));
                let hi = max.is_none_or(|v| self.finite(v, &format!("{at}/max")));
                if let (Some(min), Some(max)) = (min, max)
                    && lo
                    && hi
                    && min > max
                {
                    self.value(
                        format!("min {min} is above max {max}"),
                        &format!("{at}/min"),
                        "swap the bounds",
                    );
                }
            }
        }
    }

    fn layers(&mut self) {
        let doc = self.doc;
        for (i, layer) in doc.layers.iter().enumerate() {
            let at = format!("/layers/{i}");
            self.material(&layer.material, &format!("{at}/material"));
            if let Some(rule) = &layer.rule {
                self.mask(rule, &format!("{at}/rule"), Site::LayerRule);
            }
            if let Some(t) = layer.tiling {
                self.positive(t, &format!("{at}/tiling"), "the tiling");
            }
        }
    }

    fn unit(&mut self, v: f32, pointer: &str, what: &str) {
        if self.finite(v, pointer) && !(0.0..=1.0).contains(&v) {
            self.value(
                format!("{what} {v} is outside [0, 1]"),
                pointer,
                "use a value from 0 to 1",
            );
        }
    }

    fn material(&mut self, m: &LayerMaterial, at: &str) {
        if let Some(color) = m.color {
            for (c, v) in color.iter().enumerate() {
                self.unit(*v, &format!("{at}/color/{c}"), "the colour channel");
            }
        }
        for (name, v) in [
            ("roughness", m.roughness),
            ("metallic", m.metallic),
            ("porosity", m.porosity),
        ] {
            if let Some(v) = v {
                self.unit(v, &format!("{at}/{name}"), name);
            }
        }
        for (field, texture) in m.textures() {
            let Some(t) = texture else { continue };
            let at = format!("{at}/{field}");
            if let Some(s) = t.scale {
                if field == "normal_texture" {
                    self.positive(s, &format!("{at}/scale"), "the scale");
                } else {
                    self.value(
                        "`scale` applies to `normal_texture` only".to_string(),
                        &format!("{at}/scale"),
                        "remove it",
                    );
                }
            }
            if let Some(s) = t.strength {
                if field == "occlusion_texture" {
                    self.unit(s, &format!("{at}/strength"), "the strength");
                } else {
                    self.value(
                        "`strength` applies to `occlusion_texture` only".to_string(),
                        &format!("{at}/strength"),
                        "remove it",
                    );
                }
            }
        }
    }

    fn scatter(&mut self) {
        let doc = self.doc;
        for (i, layer) in doc.scatter.iter().enumerate() {
            let at = format!("/scatter/{i}");
            self.positive(layer.density, &format!("{at}/density"), "the density");
            if let Some(rule) = &layer.rule {
                self.mask(rule, &format!("{at}/rule"), Site::ScatterRule);
            }
            self.kinds(layer, &at);
        }
    }

    fn kinds(&mut self, layer: &ScatterLayer, at: &str) {
        for (k, kind) in layer.kinds.iter().enumerate() {
            let at = format!("{at}/kinds/{k}");
            if let Some(w) = kind.weight {
                self.positive(w, &format!("{at}/weight"), "the weight");
            }
            if let Some([lo, hi]) = kind.scale {
                let a = self.finite(lo, &format!("{at}/scale/0"));
                let b = self.finite(hi, &format!("{at}/scale/1"));
                if a && b && (lo <= 0.0 || lo > hi) {
                    self.value(
                        format!("scale range [{lo}, {hi}] must be positive and ordered"),
                        &format!("{at}/scale"),
                        "write [min, max] with 0 < min <= max",
                    );
                }
            }
            if let Some(t) = kind.tilt
                && self.finite(t, &format!("{at}/tilt"))
                && !(0.0..=1.0).contains(&t)
            {
                self.value(
                    format!("tilt {t} is outside [0, 1]"),
                    &format!("{at}/tilt"),
                    "use 0 (upright) to 1 (follows the slope)",
                );
            }
            if let Some(r) = kind.range {
                self.positive(r, &format!("{at}/range"), "the range");
            }
            match &kind.collider {
                Some(crate::ScatterCollider::Capsule { radius, height }) => {
                    self.positive(*radius, &format!("{at}/collider/radius"), "the radius");
                    self.positive(*height, &format!("{at}/collider/height"), "the height");
                }
                Some(crate::ScatterCollider::Box { size }) => {
                    for (a, v) in size.iter().enumerate() {
                        self.positive(*v, &format!("{at}/collider/size/{a}"), "the size");
                    }
                }
                None => {}
            }
        }
    }

    fn band(&mut self, band: &Band, at: &str, limit: Option<(f32, f32)>) {
        self.bounds(band.min, band.max, band.fade, at, limit);
    }

    fn bounds(
        &mut self,
        min: Option<f32>,
        max: Option<f32>,
        fade: Option<f32>,
        at: &str,
        limit: Option<(f32, f32)>,
    ) {
        self.non_negative(fade, &format!("{at}/fade"), "the fade");
        if let Some(f) = fade {
            self.cap(f, MAX_SPAN_METRES, &format!("{at}/fade"), "the fade");
        }
        // A band with a `limit` is bounded by it; the others are metres.
        if limit.is_none() {
            for (name, v) in [("min", min), ("max", max)] {
                if let Some(v) = v {
                    self.cap(v, MAX_SPAN_METRES, &format!("{at}/{name}"), name);
                }
            }
        }
        if min.is_none() && max.is_none() {
            self.push(
                code::TERRAIN_MASK,
                "a band needs `min`, `max` or both".to_string(),
                at,
                "add a bound",
            );
            return;
        }
        let mut ok = true;
        for (name, v) in [("min", min), ("max", max)] {
            let Some(v) = v else { continue };
            if !self.finite(v, &format!("{at}/{name}")) {
                ok = false;
            } else if let Some((lo, hi)) = limit
                && !(lo..=hi).contains(&v)
            {
                ok = false;
                self.push(
                    code::TERRAIN_MASK,
                    format!("{name} {v} is outside {lo}..={hi}"),
                    &format!("{at}/{name}"),
                    "slopes are in degrees, 0 flat to 90 vertical",
                );
            }
        }
        if let (Some(min), Some(max)) = (min, max)
            && ok
            && min > max
        {
            self.push(
                code::TERRAIN_MASK,
                format!("min {min} is above max {max}"),
                &format!("{at}/min"),
                "swap the bounds",
            );
        }
    }

    fn mask(&mut self, mask: &Mask, at: &str, site: Site) {
        if !mask.has_term() {
            self.push(
                code::TERRAIN_MASK,
                "a mask has no term".to_string(),
                at,
                "add one of height, slope, path, noise, layer or image",
            );
        }
        if let Some(b) = &mask.height {
            self.band(b, &format!("{at}/height"), None);
        }
        if let Some(b) = &mask.slope {
            self.band(b, &format!("{at}/slope"), Some((0.0, 90.0)));
        }
        if let Some(b) = &mask.path {
            let at = format!("{at}/path");
            self.bounds(b.min, b.max, b.fade, &at, None);
            if self.doc.path(&b.path).is_none() {
                let known: Vec<&str> = self.doc.paths.iter().map(|p| p.name.as_str()).collect();
                self.unknown("path", &b.path, &known, &format!("{at}/path"));
            }
        }
        if let Some(n) = &mask.noise {
            let at = format!("{at}/noise");
            self.span(n.scale, &format!("{at}/scale"), "the scale");
            if self.finite(n.threshold, &format!("{at}/threshold"))
                && !(0.0..=1.0).contains(&n.threshold)
            {
                self.value(
                    format!("threshold {} is outside [0, 1]", n.threshold),
                    &format!("{at}/threshold"),
                    "noise values run 0 to 1",
                );
            }
            self.non_negative(n.fade, &format!("{at}/fade"), "the fade");
        }
        if let Some(l) = &mask.layer {
            let at = format!("{at}/layer");
            if site != Site::ScatterRule {
                self.push(
                    code::TERRAIN_MASK,
                    "only a scatter rule can read a layer's weight".to_string(),
                    &at,
                    "move the `layer` term into a scatter `rule`",
                );
            } else if !self.doc.layers.iter().any(|d| d.name == l.layer) {
                let known: Vec<&str> = self.doc.layers.iter().map(|d| d.name.as_str()).collect();
                self.unknown("layer", &l.layer, &known, &format!("{at}/layer"));
            }
            if self.finite(l.min, &format!("{at}/min")) && !(0.0..=1.0).contains(&l.min) {
                self.value(
                    format!("min {} is outside [0, 1]", l.min),
                    &format!("{at}/min"),
                    "a layer weight runs 0 to 1",
                );
            }
        }
    }
}
