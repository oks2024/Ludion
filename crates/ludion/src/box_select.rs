//! Box selection: the `spatial3d` handles whose **centre** projects inside a rectangle dragged on
//! screen, sorted by handle and layer-filtered, for perspective and orthographic cameras.
//!
//! The rectangle is inclusive on all four edges, and a backward drag is the same rectangle. An item
//! is selected exactly when [`world_to_pixel`](crate::math::world_to_pixel) returns a pixel inside
//! the rectangle — the final test shares its code path, so the two agree bit for bit at any distance
//! from the world origin — and, for an
//! orthographic camera, its centre is in front of the camera plane (`world_to_pixel` projects points
//! behind an orthographic eye; a perspective camera already drops them). A BVH prune skips the items
//! that are clearly outside.
//!
//! Hills and walls are not considered: the game drops hidden units in a second pass, one physics ray
//! per selected item (`cargo run -p ludion --example box_select`; the guide is
//! `ludion docs spatial-3d`).
//!
//! ```
//! use ludion::box_select::{ScreenCamera, ScreenRect, select_in_screen_rect};
//! use ludion::math::Projection;
//! use ludion::prelude::spatial3d::{Filter, Handle, Index3d, Item, Volume};
//!
//! let mut index = Index3d::new();
//! for (i, center) in [[0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [0.0, 0.0, 20.0]].into_iter().enumerate() {
//!     let volume = Volume::Sphere { center, radius: 0.5 };
//!     index.push(Item { handle: Handle::slot(i as u32, 0), volume, layers: 1 });
//! }
//! index.build();
//! let camera = ScreenCamera {
//!     translation: [0.0, 0.0, 10.0],
//!     rotation_deg: [0.0; 3],
//!     projection: Projection::Perspective { fov_y_deg: 60.0 },
//!     near: 0.1,
//!     far: 100.0,
//!     viewport: (800, 600),
//! };
//! // Dragged up-left around the screen centre: only the item at the origin is inside; the one at
//! // z = 20 is behind the camera.
//! let rect = ScreenRect::from_drag([450.0, 350.0], [350.0, 250.0]);
//! let mut out = Vec::new();
//! select_in_screen_rect(&index, &camera, rect, &Filter::new(1), &mut out);
//! assert_eq!(out, [Handle::slot(0, 0)]);
//! ```

use crate::math::{Projection, clip_to_pixel, sub_cell, view_and_projection};
use ludion_core::math::glam::Vec3;
use ludion_engine::cell_origin;
use ludion_spatial::spatial3d::{Filter, Frustum, Handle, Index3d};

/// How far, in metres, a plane shifted out of the camera's cell is widened.
const CELL_PAD: f32 = 1.0 / 64.0;

/// A dragged rectangle in render-target pixels (origin top-left, +Y down), the space
/// [`world_to_pixel`](crate::math::world_to_pixel) returns and `InputState`'s `mouse().position()`
/// reports. Inclusive on all four edges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenRect {
    /// The top-left corner.
    pub min: [f32; 2],
    /// The bottom-right corner.
    pub max: [f32; 2],
}

impl ScreenRect {
    /// The rectangle between a drag's `start` and `end`, in either direction.
    pub fn from_drag(start: [f32; 2], end: [f32; 2]) -> Self {
        Self {
            min: [start[0].min(end[0]), start[1].min(end[1])],
            max: [start[0].max(end[0]), start[1].max(end[1])],
        }
    }
}

/// The camera exactly as [`world_to_pixel`](crate::math::world_to_pixel) takes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenCamera {
    /// The camera's world translation.
    pub translation: [f32; 3],
    /// The camera's Euler XYZ rotation, in degrees.
    pub rotation_deg: [f32; 3],
    /// Perspective or orthographic.
    pub projection: Projection,
    /// The near plane distance.
    pub near: f32,
    /// The far plane distance.
    pub far: f32,
    /// The render-target size in pixels.
    pub viewport: (u32, u32),
}

/// Fills `out` with the handles of items on `filter`'s layers whose centre projects inside `rect`,
/// sorted by handle. Clears `out` first; a degenerate camera (one `world_to_pixel` rejects) or a
/// non-finite `rect` selects nothing. An inverted `rect` behaves like [`ScreenRect::from_drag`]. A
/// finite rect reaching far off screen is fine: the prune leaves that side unbounded.
pub fn select_in_screen_rect(
    index: &Index3d,
    camera: &ScreenCamera,
    rect: ScreenRect,
    filter: &Filter,
    out: &mut Vec<Handle>,
) {
    out.clear();
    if !rect.min.iter().chain(&rect.max).all(|v| v.is_finite()) {
        return;
    }
    // Everything but the index is relative to the camera's cell, as in `world_to_pixel`.
    let cell = cell_origin(camera.translation);
    let Some((view, proj)) = view_and_projection(
        sub_cell(camera.translation, cell),
        camera.rotation_deg,
        camera.projection,
        camera.near,
        camera.far,
        camera.viewport,
    ) else {
        return;
    };
    // The same product, in the same order, as `world_to_pixel`'s matrix.
    let view_proj = proj * view;
    if !view_proj.is_finite() {
        return;
    }
    let rect = ScreenRect::from_drag(rect.min, rect.max);
    let (vw, vh) = (camera.viewport.0 as f32, camera.viewport.1 as f32);
    let ndc = |p: [f32; 2]| [p[0] / vw * 2.0 - 1.0, 1.0 - p[1] / vh * 2.0];
    let Some(frustum) =
        Frustum::from_clip_rect(view_proj.to_cols_array_2d(), ndc(rect.min), ndc(rect.max))
    else {
        return;
    };
    let ortho = matches!(camera.projection, Projection::Orthographic { .. });
    let frustum = if ortho {
        // View-space `z <= 0`: in front of the camera plane.
        match frustum.with_plane((-view.row(2)).to_array()) {
            Some(frustum) => frustum,
            None => return,
        }
    } else {
        frustum
    };
    let Some(frustum) = to_world(frustum, cell) else {
        return;
    };
    let inside = |p: [f32; 2]| {
        rect.min[0] <= p[0] && p[0] <= rect.max[0] && rect.min[1] <= p[1] && p[1] <= rect.max[1]
    };
    index.centers_in_frustum(
        &frustum,
        filter,
        |item| {
            let center = sub_cell(item.volume.center(), cell);
            let in_front = !ortho || (view * Vec3::from_array(center).extend(1.0)).z < 0.0;
            in_front && clip_to_pixel(view_proj, center, camera.viewport).is_some_and(inside)
        },
        out,
    );
}

/// The cell-relative `frustum` in the index's world space. The prune only has to be conservative, so
/// each plane is also pushed out by [`CELL_PAD`] to cover the rounding of the shift. A zero cell
/// returns `frustum` itself.
fn to_world(frustum: Frustum, cell: [f32; 3]) -> Option<Frustum> {
    if cell == [0.0; 3] {
        return Some(frustum);
    }
    let planes: Vec<[f32; 4]> = frustum
        .planes()
        .iter()
        .map(|&[x, y, z, d]| {
            let shift = x * cell[0] + y * cell[1] + z * cell[2];
            let pad = CELL_PAD * (x.abs() + y.abs() + z.abs());
            [x, y, z, d - shift + pad]
        })
        .collect();
    Frustum::new(&planes)
}
