//! Surface ribbons: long-lived marks painted on whatever surface lies under a path.
//!
//! A ribbon is a list of [`SurfaceRibbonInstance`], one per chunk of its path. The lit decal pass
//! paints the pixel the depth buffer holds, so a mark never z-fights and takes the receiver's light
//! and shadow. A pixel is painted within [`RIBBON_HALF_HEIGHT`] of the path, so an upward face of an
//! unskinned object lower than that is painted too. A bend tighter than half the width folds and may
//! darken twice.
//!
//! ```
//! use std::sync::Arc;
//! use ludion_renderer::{RibbonChunk, RibbonSample, SurfaceRibbonInstance};
//! use ludion_core::math::glam::Vec3;
//!
//! let samples: Vec<_> = (0..3)
//!     .map(|i| RibbonSample { position: Vec3::new(i as f32, 0.0, 0.0), normal: Vec3::Y, strength: 1.0 })
//!     .collect();
//! let ribbon = SurfaceRibbonInstance {
//!     chunk: Arc::new(RibbonChunk::new(1, samples, None, None)),
//!     open: false,
//!     width: 0.3,
//!     color: [0.02, 0.02, 0.02, 0.8],
//!     roughness: None,
//! };
//! assert_eq!(ribbon.chunk.max.x, 2.0);
//! ```

use std::sync::Arc;

use ludion_core::math::glam::Vec3;

/// The most segments one chunk may hold.
pub const RIBBON_CHUNK_SEGMENTS: usize = 64;

/// How far above or below the path a surface is still painted, in metres. Far away the band widens by
/// 0.05 of a pixel's footprint, so a low object there can catch a faint trace.
pub const RIBBON_HALF_HEIGHT: f32 = 0.10;

/// One point of a ribbon's path, in world space.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RibbonSample {
    /// A point on the surface.
    pub position: Vec3,
    /// The surface's unit normal there.
    pub normal: Vec3,
    /// The mark's opacity there, `0..=1`.
    pub strength: f32,
}

/// A run of consecutive samples. Its segments must neither overlap nor cross.
#[derive(Clone, PartialEq, Debug)]
pub struct RibbonChunk {
    /// Unique among the chunks of a scene; the samples of a finished chunk never change.
    pub id: u64,
    /// At most [`RIBBON_CHUNK_SEGMENTS`] + 1.
    pub samples: Vec<RibbonSample>,
    /// The neighbour across the first end; `None` where the stretch ends.
    pub before: Option<RibbonSample>,
    /// The neighbour across the last end; `None` where the stretch ends.
    pub after: Option<RibbonSample>,
    /// The least corner of the sample positions.
    pub min: Vec3,
    /// The greatest corner of the sample positions.
    pub max: Vec3,
}

impl RibbonChunk {
    /// A chunk over `samples`, with its bounds.
    pub fn new(
        id: u64,
        samples: Vec<RibbonSample>,
        before: Option<RibbonSample>,
        after: Option<RibbonSample>,
    ) -> RibbonChunk {
        let (min, max) = samples.iter().fold(
            (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
            |(min, max), s| (min.min(s.position), max.max(s.position)),
        );
        RibbonChunk {
            id,
            samples,
            before,
            after,
            min,
            max,
        }
    }
}

/// One chunk of a ribbon as drawn. Width, colour and roughness belong to the whole ribbon.
#[derive(Clone, PartialEq, Debug)]
pub struct SurfaceRibbonInstance {
    /// The path.
    pub chunk: Arc<RibbonChunk>,
    /// Whether samples are still being added to the chunk.
    pub open: bool,
    /// Width in metres.
    pub width: f32,
    /// Linear RGB and opacity.
    pub color: [f32; 4],
    /// The painted roughness; `None` keeps the receiver's.
    pub roughness: Option<f32>,
}

/// The chunk's anchor: its first sample rounded to a multiple of 64 m. Sample positions are taken
/// relative to it, which is exact in `f32`, so two chunks hold the same points at their join.
pub(crate) fn chunk_anchor(chunk: &RibbonChunk) -> Vec3 {
    chunk
        .samples
        .first()
        .map_or(Vec3::ZERO, |s| (s.position / 64.0).round() * 64.0)
}
