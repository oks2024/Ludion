//! One point of the baked ground, and the ground in numbers.
//!
//! [`sample_point`] reads the height, normal, layer weights, surface and water depth at a terrain-local
//! `(x, z)` from the same triangles the collider and physics' `water_depth` use. [`stats`] summarises a
//! whole bake.

use crate::document::TerrainDocument;
use crate::grid::HeightGrid;
use crate::layers::{LayerWeights, SurfaceCells, SurfaceTable};
use ludion_core::math::{acos, sqrt};

/// The `(layer name, weight)` of every layer at a point, in document order.
type Named = Vec<(String, u8)>;

/// The ground at one terrain-local point.
#[derive(Clone, Debug, PartialEq)]
pub struct PointSample {
    /// The collider's height.
    pub height: f32,
    /// The unit normal of the collider triangle.
    pub normal: [f32; 3],
    /// The angle between `normal` and up, in degrees.
    pub slope_deg: f32,
    /// Each layer's weight (0..=255) at the nearest grid point, in document order.
    pub weights: Named,
    /// The surface of the containing cell, `None` when its strongest layer names none.
    pub surface: Option<String>,
    /// The water depth in metres, interpolated over the collider triangle; 0 when dry.
    pub water_depth: f32,
}

/// The ground at local `(x, z)`, `None` outside the extent (the far edge is inside). `water` is
/// [`water_depths`](crate::water_depths)' result for `grid`.
///
/// # Example
/// ```
/// let doc = ludion_terrain::parse(
///     "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\nlayers:\n  - name: grass\n    \
///      material: {}\n    surface: grass\n",
/// )
/// .unwrap();
/// let read = |_: &str| Err("no files".to_string());
/// let grid = ludion_terrain::bake(&doc, &read).unwrap();
/// let weights = ludion_terrain::bake_layers(&doc, &grid, &read).unwrap();
/// let at = ludion_terrain::sample_point(&doc, &grid, &weights, None, 0.0, 0.0).unwrap();
/// assert_eq!(at.normal, [0.0, 1.0, 0.0]);
/// assert_eq!(at.surface.as_deref(), Some("grass"));
/// assert!(ludion_terrain::sample_point(&doc, &grid, &weights, None, 9.0, 0.0).is_none());
/// ```
pub fn sample_point(
    doc: &TerrainDocument,
    grid: &HeightGrid,
    weights: &LayerWeights,
    water: Option<&[f32]>,
    x: f32,
    z: f32,
) -> Option<PointSample> {
    let height = grid.sample(x, z)?;
    let normal = grid.surface_normal(x, z)?;
    let (ix, iz) = grid.cell_at(x, z)?;
    let [sx, _] = grid.size().map(|s| s as usize);
    let points = weights.points();

    let table = SurfaceTable::new(doc, weights.layers());
    let surface = match table.cell(points, sx, ix, iz) {
        SurfaceCells::NONE => None,
        at => Some(table.names[usize::from(at)].clone()),
    };

    let [ex, ez] = grid.extent();
    let spacing = grid.spacing();
    let (u, v) = ((x + ex / 2.0) / spacing, (z + ez / 2.0) / spacing);
    let nearest = |t: f32, max: usize| (t.round() as usize).min(max);
    let near = nearest(v, grid.size()[1] as usize - 1) * sx + nearest(u, sx - 1);
    let weights = doc
        .layers
        .iter()
        .take(weights.layers())
        .enumerate()
        .map(|(l, layer)| (layer.name.clone(), points[near][l]))
        .collect();

    Some(PointSample {
        height,
        normal,
        slope_deg: slope_degrees(normal[1]),
        weights,
        surface,
        water_depth: water.map_or(0.0, |w| {
            water_at(w, grid, ix, iz, u - ix as f32, v - iz as f32)
        }),
    })
}

fn slope_degrees(normal_y: f32) -> f32 {
    acos(normal_y.clamp(-1.0, 1.0)).to_degrees()
}

/// The depth over the collider triangle, as physics' `TerrainGrid::water_depth` interpolates it.
fn water_at(water: &[f32], grid: &HeightGrid, ix: usize, iz: usize, fx: f32, fz: f32) -> f32 {
    let sx = grid.size()[0] as usize;
    let at = |ix: usize, iz: usize| water.get(iz * sx + ix).copied().unwrap_or(0.0);
    let (d01, d10) = (at(ix + 1, iz), at(ix, iz + 1));
    if fx + fz <= 1.0 {
        let d00 = at(ix, iz);
        d00 + fx * (d01 - d00) + fz * (d10 - d00)
    } else {
        let d11 = at(ix + 1, iz + 1);
        d11 + (1.0 - fx) * (d10 - d11) + (1.0 - fz) * (d01 - d11)
    }
}

/// The ground in numbers: see [`stats`].
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainStats {
    /// The mean height over every grid point.
    pub height_mean: f32,
    /// The fraction of cell triangles (two per cell) in each slope band, in degrees:
    /// `[0,10) [10,20) [20,30) [30,45) [45,90]`. Sums to 1.
    pub slope_bands: [f32; 5],
    /// Each layer's mean weight over the grid points, 0..1, in document order.
    pub layers: Vec<(String, f32)>,
    /// The fraction of cells per surface name, in layer order, then `"(none)"` when a cell has no
    /// surface. Sums to 1 with at least one layer; empty without layers.
    pub surfaces: Vec<(String, f32)>,
    /// The fraction of grid points under water (depth above 0).
    pub wet_fraction: f32,
    /// The deepest water at any grid point, 0 when dry.
    pub max_water_depth: f32,
}

/// The slope bands' lower edges in degrees, and the label of each band.
pub const SLOPE_BANDS: [(f32, &str); 5] = [
    (0.0, "0-10"),
    (10.0, "10-20"),
    (20.0, "20-30"),
    (30.0, "30-45"),
    (45.0, "45-90"),
];

/// Summarises a bake in document order, sequentially: the same input gives the same bytes.
///
/// # Example
/// ```
/// let doc = ludion_terrain::parse("format: 1\nkind: terrain\nsize:\n  - 5\n  - 5\nspacing: 1.0\n").unwrap();
/// let read = |_: &str| Err("no files".to_string());
/// let grid = ludion_terrain::bake(&doc, &read).unwrap();
/// let weights = ludion_terrain::bake_layers(&doc, &grid, &read).unwrap();
/// let stats = ludion_terrain::stats(&doc, &grid, &weights, None);
/// assert_eq!(stats.slope_bands, [1.0, 0.0, 0.0, 0.0, 0.0]);
/// ```
pub fn stats(
    doc: &TerrainDocument,
    grid: &HeightGrid,
    weights: &LayerWeights,
    water: Option<&[f32]>,
) -> TerrainStats {
    let [sx, sz] = grid.size().map(|s| s as usize);
    let heights = grid.heights();
    let height_mean =
        (heights.iter().map(|&h| f64::from(h)).sum::<f64>() / heights.len() as f64) as f32;

    let spacing = grid.spacing();
    let mut bands = [0u64; 5];
    let band = |gx: f32, gz: f32| {
        let degrees = slope_degrees(1.0 / sqrt(gx * gx + 1.0 + gz * gz));
        SLOPE_BANDS
            .iter()
            .rposition(|&(low, _)| degrees >= low)
            .unwrap_or(0)
    };
    for iz in 0..sz - 1 {
        for ix in 0..sx - 1 {
            let at = |dx: usize, dz: usize| heights[(iz + dz) * sx + ix + dx];
            let (h00, h01, h10, h11) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
            let g = |a: f32, b: f32| (a - b) / spacing;
            bands[band(g(h01, h00), g(h10, h00))] += 1;
            bands[band(g(h11, h10), g(h11, h01))] += 1;
        }
    }
    let triangles = (2 * (sx - 1) * (sz - 1)) as f32;
    let slope_bands = bands.map(|n| n as f32 / triangles);

    let points = weights.points();
    let layers = doc
        .layers
        .iter()
        .take(weights.layers())
        .enumerate()
        .map(|(l, layer)| {
            let total: u64 = points.iter().map(|p| u64::from(p[l])).sum();
            (
                layer.name.clone(),
                total as f32 / (255.0 * points.len() as f32),
            )
        })
        .collect();

    let surfaces = if weights.layers() == 0 {
        Vec::new()
    } else {
        let table = SurfaceTable::new(doc, weights.layers());
        let mut counts = vec![0u64; table.names.len() + 1];
        for iz in 0..sz - 1 {
            for ix in 0..sx - 1 {
                let slot = match table.cell(points, sx, ix, iz) {
                    SurfaceCells::NONE => table.names.len(),
                    at => usize::from(at),
                };
                counts[slot] += 1;
            }
        }
        let cells = ((sx - 1) * (sz - 1)) as f32;
        let mut named: Vec<(String, f32)> = table
            .names
            .iter()
            .zip(&counts)
            .map(|(name, &n)| (name.clone(), n as f32 / cells))
            .collect();
        if let Some(&none) = counts.last().filter(|&&n| n > 0) {
            named.push(("(none)".to_string(), none as f32 / cells));
        }
        named
    };

    let (wet_fraction, max_water_depth) = water.map_or((0.0, 0.0), |w| {
        let wet = w.iter().filter(|&&d| d > 0.0).count();
        (
            wet as f32 / w.len() as f32,
            w.iter().fold(0.0, |m: f32, &d| m.max(d)),
        )
    });

    TerrainStats {
        height_mean,
        slope_bands,
        layers,
        surfaces,
        wet_fraction,
        max_water_depth,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bake, bake_layers, surface_cells, water_depths};

    const READ: &dyn Fn(&str) -> Result<Vec<u8>, String> = &|_| Err("no files".to_string());

    fn baked(text: &str) -> (TerrainDocument, HeightGrid, LayerWeights) {
        let doc = crate::parse(text).unwrap();
        let grid = bake(&doc, READ).unwrap();
        let weights = bake_layers(&doc, &grid, READ).unwrap();
        (doc, grid, weights)
    }

    const HEAD: &str = "format: 1\nkind: terrain\nsize:\n  - 17\n  - 17\nspacing: 1.0\n";
    const TWO_LAYERS: &str = "layers:\n  - name: grass\n    material: {}\n    surface: grass\n    rule:\n      height:\n        min: -100.0\n        max: 0.9\n        fade: 0.0\n  \
        - name: rock\n    material: {}\n    surface: rock\n    rule:\n      height:\n        min: 0.9\n        max: 100.0\n        fade: 0.0\n";
    const HILL: &str = "heights:\n  - op: stamp\n    at:\n      - 0.0\n      - 0.0\n    radius: 6.0\n    height: 3.0\n";

    #[test]
    fn height_equals_the_grid_sample() {
        let (doc, grid, weights) = baked(&format!("{HEAD}{HILL}"));
        for (x, z) in [(0.0, 0.0), (1.3, -2.7), (-8.0, 8.0), (3.1, 4.9)] {
            let at = sample_point(&doc, &grid, &weights, None, x, z).unwrap();
            assert_eq!(Some(at.height), grid.sample(x, z));
        }
    }

    #[test]
    fn flat_ground_is_level() {
        let (doc, grid, weights) = baked(HEAD);
        let at = sample_point(&doc, &grid, &weights, None, 2.5, -1.5).unwrap();
        assert_eq!(
            (at.normal, at.slope_deg, at.water_depth),
            ([0.0, 1.0, 0.0], 0.0, 0.0)
        );
        assert!(at.surface.is_none() && at.weights.is_empty());
    }

    #[test]
    fn a_tilted_plane_has_the_analytic_slope() {
        let (doc, _, weights) = baked(HEAD);
        // 1 m rise per metre along x: 45 degrees.
        let heights = (0..17 * 17).map(|i| (i % 17) as f32).collect();
        let grid = HeightGrid::new([17, 17], 1.0, heights);
        for (x, z) in [(0.25, 0.25), (0.9, 0.9), (-3.0, 5.0)] {
            let at = sample_point(&doc, &grid, &weights, None, x, z).unwrap();
            assert!(
                (at.slope_deg - 45.0).abs() < 1e-3,
                "{} at {x},{z}",
                at.slope_deg
            );
            let len = at.normal.iter().map(|c| c * c).sum::<f32>();
            assert!((len - 1.0).abs() < 1e-5);
            assert!(at.normal[0] < 0.0 && at.normal[2].abs() < 1e-6);
        }
    }

    #[test]
    fn water_at_a_pond_centre_equals_the_depth_grid() {
        let text = format!(
            "{HEAD}paths:\n  - name: pond\n    points:\n      - - -4.0\n        - 0.0\n      - - 4.0\n        - 0.0\n    width: 2.0\n    water:\n      - 0.5\n"
        );
        let (doc, grid, weights) = baked(&text);
        let depths = water_depths(&doc, &grid).unwrap();
        let at = sample_point(&doc, &grid, &weights, Some(&depths), 0.0, 0.0).unwrap();
        assert_eq!(at.water_depth, depths[8 * 17 + 8]);
        assert_eq!(at.water_depth, 0.5);
        let dry = sample_point(&doc, &grid, &weights, Some(&depths), -8.0, 8.0).unwrap();
        assert_eq!(dry.water_depth, 0.0);
    }

    #[test]
    fn the_surface_matches_surface_cells_over_every_cell() {
        let (doc, grid, weights) = baked(&format!("{HEAD}{HILL}{TWO_LAYERS}"));
        let cells = surface_cells(&doc, &weights);
        let mut rock = 0;
        for iz in 0..16 {
            for ix in 0..16 {
                let (x, z) = (-8.0 + ix as f32 + 0.5, -8.0 + iz as f32 + 0.5);
                let at = sample_point(&doc, &grid, &weights, None, x, z).unwrap();
                let want = match cells.cells()[iz * 16 + ix] {
                    SurfaceCells::NONE => None,
                    i => Some(cells.names()[usize::from(i)].as_str()),
                };
                assert_eq!(at.surface.as_deref(), want);
                rock += usize::from(want == Some("rock"));
                assert_eq!(at.weights.len(), 2);
            }
        }
        assert!(rock > 0 && rock < 256, "the hill splits the cells: {rock}");
    }

    #[test]
    fn off_the_extent_is_none() {
        let (doc, grid, weights) = baked(HEAD);
        assert!(sample_point(&doc, &grid, &weights, None, 8.0, 8.0).is_some());
        assert!(sample_point(&doc, &grid, &weights, None, 8.01, 0.0).is_none());
        assert!(sample_point(&doc, &grid, &weights, None, 0.0, -8.5).is_none());
    }

    #[test]
    fn stats_fractions_sum_to_one_and_split_the_layers() {
        let (doc, grid, weights) = baked(&format!("{HEAD}{HILL}{TWO_LAYERS}"));
        let s = stats(&doc, &grid, &weights, None);
        assert!((s.slope_bands.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert!((s.surfaces.iter().map(|(_, f)| f).sum::<f32>() - 1.0).abs() < 1e-5);
        assert!((s.layers.iter().map(|(_, f)| f).sum::<f32>() - 1.0).abs() < 1e-5);
        assert_eq!(
            s.surfaces
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>(),
            ["grass", "rock"]
        );
        assert!(s.surfaces[1].1 > 0.0 && s.surfaces[0].1 > s.surfaces[1].1);
        assert!(s.height_mean > 0.0);
        assert_eq!((s.wet_fraction, s.max_water_depth), (0.0, 0.0));
    }

    #[test]
    fn a_flat_one_layer_ground_is_all_one_surface_and_wet_where_the_water_is() {
        let text = format!(
            "{HEAD}layers:\n  - name: mud\n    material: {{}}\n    surface: mud\npaths:\n  - name: pond\n    points:\n      - - -4.0\n        - 0.0\n      - - 4.0\n        - 0.0\n    width: 2.0\n    water:\n      - 0.5\n"
        );
        let (doc, grid, weights) = baked(&text);
        let depths = water_depths(&doc, &grid).unwrap();
        let s = stats(&doc, &grid, &weights, Some(&depths));
        assert_eq!(s.surfaces, [("mud".to_string(), 1.0)]);
        assert_eq!(s.layers, [("mud".to_string(), 1.0)]);
        assert_eq!(s.slope_bands, [1.0, 0.0, 0.0, 0.0, 0.0]);
        assert!(s.wet_fraction > 0.0 && s.wet_fraction < 0.5);
        assert_eq!(s.max_water_depth, 0.5);
    }
}
