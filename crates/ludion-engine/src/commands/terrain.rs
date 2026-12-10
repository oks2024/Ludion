//! The `terrain.*` handlers: shape the reply; the lookup lives in `crate::terrain`.

use ludion_core::diagnostics::Diagnostic;
use ludion_protocol::ResponseBody;
use ludion_protocol::command::TerrainSampleParams;
use ludion_protocol::response::TerrainLayerWeight;

use crate::engine::Engine;

/// `terrain.sample` — the ground at a world point, the numbers `ludion terrain probe` prints.
pub(crate) fn sample(
    engine: &mut Engine,
    params: TerrainSampleParams,
) -> Result<ResponseBody, Diagnostic> {
    let (entity, point) = crate::terrain::sample_at(engine.world(), params.x, params.z)?;
    Ok(ResponseBody::TerrainSample {
        entity,
        height: point.height,
        normal: point.normal,
        slope_deg: point.slope_deg,
        weights: point
            .weights
            .into_iter()
            .map(|(name, weight)| TerrainLayerWeight { name, weight })
            .collect(),
        surface: point.surface,
        water_depth: point.water_depth,
    })
}
