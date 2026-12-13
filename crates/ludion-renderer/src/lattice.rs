//! Patterns anchored to the world are lattices. The GPU gets whole cells and a remainder, so a frame
//! drawn around another origin shows the same pattern.

/// The whole cells of `cell` metres below `origin` and the remainder: with `p` relative to `origin`,
/// the world cell of `p` is `floor((p + phase) / cell) + cells`. At zero, `(0, 0.0)`.
///
/// Computed in `f64`. `cell` is the `f32` the shader divides by: 0.35 is not `0.35_f32`, and far out
/// the difference is several cells.
///
/// # Example
/// ```
/// use ludion_renderer::lattice;
///
/// assert_eq!(lattice(0.0_f32, 0.35), (0, 0.0));
/// let (cells, phase) = lattice(1024.0_f32, 3.0);
/// assert_eq!((cells, phase), (341, 1.0));
/// ```
pub fn lattice(origin: impl Into<f64>, cell: f32) -> (i32, f32) {
    let (origin, cell) = (origin.into(), f64::from(cell));
    let cells = (origin / cell).floor();
    (cells as i32, (origin - cells * cell) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lattice_of_zero_is_zero_bits() {
        for cell in [0.35, 0.5, 1.0, 3.0, 8.0] {
            for zero in [0.0_f32, -0.0] {
                let (cells, phase) = lattice(zero, cell);
                assert_eq!((cells, phase.to_bits()), (0, 0), "{cell} at {zero}");
            }
        }
    }

    #[test]
    fn lattice_cells_and_places_agree_with_f64_far_out() {
        let origins = [1024.0, -1024.0, 9_123.7, -9_123.7, 51_200.0, -51_200.0];
        for cell in [0.35_f32, 0.5, 1.0, 3.0, 8.0] {
            for origin in origins {
                let (cells, phase) = lattice(origin as f32, cell);
                for step in -200..200 {
                    let p = step as f32 * 0.217;
                    // The shader's arithmetic.
                    let at = p + phase;
                    let local = (at / cell).floor();
                    let place = at - local * cell;
                    let world = f64::from(origin as f32) + f64::from(p);
                    let got = f64::from(local as i32 + cells) * f64::from(cell) + f64::from(place);
                    assert!(
                        (got - world).abs() < 1e-3,
                        "{cell} {origin} {p}: {got} {world}"
                    );
                    let truth = (world / f64::from(cell)).floor();
                    let edge = (world / f64::from(cell)).fract().abs();
                    let near_edge = edge.min(1.0 - edge) * f64::from(cell) < 1e-3;
                    assert!(
                        near_edge || local as i32 + cells == truth as i32,
                        "{cell} {origin} {p}: cell {} vs {truth}",
                        local as i32 + cells
                    );
                }
            }
        }
    }
}
