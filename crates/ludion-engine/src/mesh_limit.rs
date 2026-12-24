//! The one verdict on whether a mesh fits the GPU: each of its vertex and index buffers has a size
//! limit, so a mesh over either count is refused where it is loaded.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_renderer::{max_mesh_indices, max_mesh_vertices};

/// Refuses a mesh of `vertices` and `indices` that no GPU buffer holds. `subject` names the mesh and
/// its file: a reload reply carries no entity, so the message alone must say what to repair.
///
/// # Errors
/// `L1860` if either count is over its limit.
pub(crate) fn check(subject: &str, vertices: u64, indices: u64) -> Result<(), Diagnostic> {
    let (most_vertices, most_indices) = (max_mesh_vertices(), max_mesh_indices());
    #[cfg(test)]
    let most_vertices = LOWERED_VERTICES.get().unwrap_or(most_vertices);
    if vertices <= most_vertices && indices <= most_indices {
        return Ok(());
    }
    Err(Diagnostic::new(
        code::MESH_TOO_LARGE,
        format!(
            "{subject} is too large for the GPU: {vertices} vertices and {indices} indices, where \
             one mesh holds at most {most_vertices} vertices and {most_indices} indices"
        ),
    )
    .with_help(
        "split the model into several smaller ones; for a voxel model, also fill single-cell gaps \
         and use fewer alternating colours, so faces merge",
    ))
}

#[cfg(test)]
thread_local! {
    static LOWERED_VERTICES: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Lowers this thread's vertex limit until dropped, so a test can exceed it with a small mesh.
#[cfg(test)]
pub(crate) struct LoweredVertexLimit(Option<u64>);

#[cfg(test)]
impl LoweredVertexLimit {
    pub(crate) fn to(vertices: u64) -> Self {
        Self(LOWERED_VERTICES.replace(Some(vertices)))
    }
}

#[cfg(test)]
impl Drop for LoweredVertexLimit {
    fn drop(&mut self) {
        LOWERED_VERTICES.set(self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mesh_at_each_limit_passes_and_one_over_fails() {
        let (vertices, indices) = (max_mesh_vertices(), max_mesh_indices());
        assert!(check("`a.voxel.yaml`", vertices, indices).is_ok());
        for (over_vertices, over_indices) in [(vertices + 1, 0), (0, indices + 1)] {
            let fault = check("`voxels/a.voxel.yaml`", over_vertices, over_indices).unwrap_err();
            assert_eq!(fault.code, code::MESH_TOO_LARGE);
            for part in [
                "`voxels/a.voxel.yaml`".to_string(),
                over_vertices.to_string(),
                over_indices.to_string(),
                vertices.to_string(),
                indices.to_string(),
            ] {
                assert!(fault.message.contains(&part), "{part} in {}", fault.message);
            }
        }
    }
}
