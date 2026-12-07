//! Water depth per grid point, from the paths' `water` levels over the baked bed.

use crate::bake::points;
use crate::document::TerrainDocument;
use crate::grid::HeightGrid;
use crate::path::PathGeom;

/// The water depth in metres at every point of `grid`, row-major like [`HeightGrid::heights`], or
/// `None` when no path of `doc` has `water`. A point is wet for a path within `width / 2 + bank` of
/// its centreline and below the level there; where paths overlap the deepest wins.
///
/// # Example
/// ```
/// let doc = ludion_terrain::parse(
///     "format: 1\nkind: terrain\nsize:\n  - 9\n  - 9\nspacing: 1.0\npaths:\n  - name: pond\n    \
///      points:\n      - - -4.0\n        - 0.0\n      - - 4.0\n        - 0.0\n    width: 2.0\n    \
///      water:\n      - 0.5\n",
/// )
/// .unwrap();
/// let grid = ludion_terrain::bake(&doc, &|_| Err("no files".into())).unwrap();
/// let depths = ludion_terrain::water_depths(&doc, &grid).unwrap();
/// assert_eq!((depths[4 * 9 + 4], depths[0]), (0.5, 0.0));
/// ```
pub fn water_depths(doc: &TerrainDocument, grid: &HeightGrid) -> Option<Vec<f32>> {
    let paths: Vec<(PathGeom, f32)> = doc
        .paths
        .iter()
        .filter(|path| path.water.is_some())
        .map(|path| {
            let reach = path.width / 2.0 + path.bank();
            let geom = PathGeom::new(path, Some(reach), grid.extent(), grid.spacing());
            (geom, reach)
        })
        .collect();
    if paths.is_empty() {
        return None;
    }
    Some(points(grid, |_, _, x, z, ground| {
        paths.iter().fold(0.0, |deepest, (path, reach)| {
            let (distance, arc) = path.nearest(x, z);
            if distance <= *reach {
                f32::max(deepest, path.water_at(arc) - ground)
            } else {
                deepest
            }
        })
    }))
}
