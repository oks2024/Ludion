//! Stepped zoom: the whole pixel scales of a `pixels_per_unit`, and the count of notches.

/// The greatest scale a rig takes; every whole number up to it is exact in `f32`.
const MAX_SCALE: f32 = (1u32 << 24) as f32;
/// The relative slack that keeps a height or a range end that is itself a step.
const SCALE_SLACK: f32 = 1e-5;
/// Notches this close to a whole one make it: ten of 0.1 are one.
const NOTCH_SLACK: f32 = 1e-4;

/// The whole pixel scale `pixel_snap` draws at a visible `height`, for a render `extent_h` pixels
/// high and art of `ppu` texels a world unit: the screen pixels one texel covers, rounded, at
/// least 1. `height` and `ppu` are above 0.
///
/// # Example
///
/// ```
/// use ludion_camera::{scale_height, whole_scale};
///
/// let scale = whole_scale(12.0, 1080, 16.0);
/// assert_eq!(scale, 6.0);
/// assert_eq!(scale_height(scale, 1080, 16.0), 11.25);
/// ```
#[must_use]
pub fn whole_scale(height: f32, extent_h: u32, ppu: f32) -> f32 {
    (extent_h as f32 / (height * ppu)).round().max(1.0)
}

/// The visible height at which one texel of `ppu` covers `scale` pixels of `extent_h`.
///
/// # Example
///
/// ```
/// use ludion_camera::scale_height;
///
/// assert_eq!(scale_height(4.0, 720, 16.0), 11.25);
/// ```
#[must_use]
pub fn scale_height(scale: f32, extent_h: u32, ppu: f32) -> f32 {
    extent_h as f32 / (scale * ppu)
}

/// The whole scales of one render height: those whose visible height is inside `min..max`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Scales {
    extent_h: u32,
    ppu: f32,
    lo: f32,
    hi: f32,
}

impl Scales {
    pub(crate) fn new(extent_h: u32, ppu: f32, min: f32, max: f32) -> Self {
        let at = |height: f32| extent_h as f32 / (height * ppu);
        Self {
            extent_h,
            ppu,
            lo: (at(max) * (1.0 - SCALE_SLACK)).ceil().clamp(1.0, MAX_SCALE),
            hi: (at(min) * (1.0 + SCALE_SLACK)).floor().min(MAX_SCALE),
        }
    }

    /// Whether any whole scale shows a height inside the range.
    pub(crate) fn any(&self) -> bool {
        self.lo <= self.hi
    }

    /// The scale in range nearest to `scale`; with none in range, the greatest that still shows
    /// `min`, at least 1.
    pub(crate) fn fit(&self, scale: f32) -> f32 {
        if self.any() {
            scale.clamp(self.lo, self.hi)
        } else {
            self.hi.max(1.0)
        }
    }

    /// The fitted ends of the range, the farthest view first.
    pub(crate) fn ends(&self) -> (f32, f32) {
        (self.fit(self.lo), self.fit(self.hi))
    }

    /// [`scale_height`] at this render height.
    pub(crate) fn height(&self, scale: f32) -> f32 {
        scale_height(scale, self.extent_h, self.ppu)
    }

    /// [`whole_scale`] at this render height, not fitted to the range.
    pub(crate) fn drawn(&self, height: f32) -> f32 {
        whole_scale(height, self.extent_h, self.ppu).min(MAX_SCALE)
    }

    /// The closest scale whose view holds `height`, fitted; `height` may be zero or infinite.
    pub(crate) fn containing(&self, height: f32) -> f32 {
        let scale = self.extent_h as f32 / (height * self.ppu) * (1.0 + SCALE_SLACK);
        self.fit(scale.floor().min(MAX_SCALE))
    }
}

/// The notches held plus this tick's, as the whole steps they make and the part left over. A change
/// of direction drops what was held first.
pub(crate) fn count_notches(held: f32, notches: f32) -> (f32, f32) {
    let held = if held * notches < 0.0 { 0.0 } else { held };
    let total = held + notches;
    if !total.is_finite() {
        return (0.0, 0.0);
    }
    let whole = (total + NOTCH_SLACK.copysign(total)).trunc();
    let rest = total - whole;
    let rest = if rest.abs() <= NOTCH_SLACK { 0.0 } else { rest };
    (whole, rest)
}

/// The height `steps` notches from `height` through the ascending `heights`, positive closer: each
/// goes to the next one strictly past, and the last one stays.
pub(crate) fn step_height(heights: &[f32], height: f32, steps: f32) -> f32 {
    let count = steps.abs() as usize;
    let past = if steps > 0.0 {
        heights
            .iter()
            .rev()
            .filter(|&&h| h < height)
            .take(count)
            .last()
    } else {
        heights.iter().filter(|&&h| h > height).take(count).last()
    };
    past.copied().unwrap_or(height)
}

/// The first of the ascending `heights` that holds `height`, else the greatest.
pub(crate) fn containing_height(heights: &[f32], height: f32) -> f32 {
    heights
        .iter()
        .find(|&&h| h * (1.0 + SCALE_SLACK) >= height)
        .or_else(|| heights.last())
        .copied()
        .unwrap_or(height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_end_that_is_a_step_is_in_it() {
        // 1080 / 16 / 4 is 16.875, the height of scale 4.
        let scales = Scales::new(1080, 16.0, 16.875, 33.75);
        assert_eq!((scales.lo, scales.hi), (2.0, 4.0));
        assert_eq!(scales.ends(), (2.0, 4.0));
        assert_eq!([1.0, 3.0, 9.0].map(|k| scales.fit(k)), [2.0, 3.0, 4.0]);
    }

    #[test]
    fn a_range_without_a_scale_takes_the_greatest_that_shows_min() {
        // Scales 2.25 to 2.8 only.
        let narrow = Scales::new(1080, 16.0, 24.0, 30.0);
        assert!(!narrow.any());
        assert_eq!(narrow.fit(9.0), 2.0);
        assert_eq!(narrow.ends(), (2.0, 2.0));
        let tiny = Scales::new(1, 16.0, 4.0, 40.0);
        assert!(!tiny.any());
        assert_eq!(tiny.fit(5.0), 1.0);
        assert!(tiny.height(tiny.fit(5.0)).is_finite());
    }

    #[test]
    fn zero_and_infinite_heights_fit() {
        let scales = Scales::new(1080, 16.0, 4.0, 40.0);
        assert_eq!(scales.containing(0.0), 16.0);
        assert_eq!(scales.containing(f32::INFINITY), 2.0);
        assert_eq!(scales.containing(scales.height(5.0)), 5.0);
        assert_eq!(scales.containing(scales.height(5.0) * 1.01), 4.0);
    }

    #[test]
    fn notches_add_up_and_a_reversal_drops_them() {
        let mut held = 0.0;
        let mut steps = 0.0;
        for _ in 0..10 {
            let (whole, rest) = count_notches(held, 0.1);
            (steps, held) = (steps + whole, rest);
        }
        assert_eq!((steps, held), (1.0, 0.0));
        assert_eq!(count_notches(0.6, -0.5), (0.0, -0.5));
        assert_eq!(count_notches(0.0, -3.25), (-3.0, -0.25));
        assert_eq!(count_notches(0.5, f32::NAN), (0.0, 0.0));
    }

    #[test]
    fn steps_go_strictly_past_the_height() {
        let list = [4.0, 8.0, 16.0, 32.0];
        assert_eq!(step_height(&list, 8.0, 1.0), 4.0);
        assert_eq!(step_height(&list, 8.0, -2.0), 32.0);
        assert_eq!(step_height(&list, 10.0, 1.0), 8.0);
        assert_eq!(step_height(&list, 10.0, -1.0), 16.0);
        assert_eq!(step_height(&list, 3.0, 1.0), 3.0);
        assert_eq!(step_height(&list, 32.0, -5.0), 32.0);
        assert_eq!(containing_height(&list, 8.0), 8.0);
        assert_eq!(containing_height(&list, 8.5), 16.0);
        assert_eq!(containing_height(&list, 99.0), 32.0);
    }
}
