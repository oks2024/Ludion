//! A mesh that no GPU buffer holds: the renderer uploads an empty placeholder in its place, so the
//! rest of the frame draws, and says so through [`Renderer::refused_meshes`].
//!
//! [`Renderer::refused_meshes`]: crate::Renderer::refused_meshes

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;

use crate::mesh::{max_mesh_indices, max_mesh_vertices};

/// One mesh, or one level of a mesh's LOD chain, the renderer draws nothing for.
///
/// ```
/// let refused = ludion_renderer::RefusedMesh {
///     hash: 0x2A,
///     level: 0,
///     vertices: 3_000_000,
///     indices: 4_500_000,
/// };
/// assert_eq!(refused.key(), "mesh:000000000000002a:0");
/// println!("{}", refused.diagnostic());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RefusedMesh {
    /// The base mesh's [`MeshData::hash`](crate::MeshData::hash).
    pub hash: u64,
    /// `0` is the mesh itself, `k` its `lods[k - 1]`.
    pub level: usize,
    /// The vertices the refused mesh or level holds.
    pub vertices: u64,
    /// The indices it holds.
    pub indices: u64,
}

impl RefusedMesh {
    /// The key that names this mesh and level in a once-only report.
    pub fn key(&self) -> String {
        format!("mesh:{:016x}:{}", self.hash, self.level)
    }

    /// The `L1860` for this mesh.
    pub fn diagnostic(&self) -> Diagnostic {
        let level = match self.level {
            0 => String::new(),
            level => format!(" level {level}"),
        };
        Diagnostic::new(
            code::MESH_TOO_LARGE,
            format!(
                "the mesh with content hash {:016x}{level} is too large for the GPU: {} vertices \
                 and {} indices, where one mesh holds at most {} vertices and {} indices; nothing \
                 is drawn for it (`ludion check-scene` names the file)",
                self.hash,
                self.vertices,
                self.indices,
                max_mesh_vertices(),
                max_mesh_indices(),
            ),
        )
        .with_help(
            "split the model into several smaller ones; for a voxel model, also fill single-cell \
             gaps and use fewer alternating colours, so faces merge",
        )
    }
}

/// Whether a mesh of these counts is over either buffer limit.
pub(super) fn exceeds(vertices: u64, indices: u64) -> bool {
    vertices > max_mesh_vertices() || indices > max_mesh_indices()
}

#[cfg(test)]
mod tests {
    use ludion_core::math::glam::Vec3;

    use super::*;
    use crate::cull::AssetBounds;
    use crate::render::mesh_payload;
    use crate::scene::MeshData;

    const OVERSIZED: usize = 3_145_728;

    /// `positions` and every other list empty.
    fn positions_only(positions: Vec<f32>) -> MeshData {
        MeshData {
            positions,
            normals: Vec::new(),
            colors: Vec::new(),
            materials: Vec::new(),
            porosity: Vec::new(),
            uvs: Vec::new(),
            tangents: Vec::new(),
            weights: Vec::new(),
            bone_indices: Vec::new(),
            skin_joints: Vec::new(),
            textures: None,
            authored_material: false,
            base_color_mean: [1.0; 4],
            rim: None,
            blend: false,
            double_sided: false,
            indices: Vec::new(),
            hash: 1,
            lods: Vec::new(),
        }
    }

    fn quad() -> MeshData {
        let mut mesh = positions_only(vec![
            -1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 1.0, 1.0, 0.0, -1.0, 1.0, 0.0,
        ]);
        mesh.normals = [0.0, 0.0, 1.0].repeat(4);
        mesh.colors = vec![1.0; 16];
        mesh.materials = [1.0, 0.0, 0.0].repeat(4);
        mesh.porosity = vec![0.5; 4];
        mesh.uvs = vec![0.0; 8];
        mesh.tangents = [1.0, 0.0, 0.0, 1.0].repeat(4);
        mesh.weights = [1.0, 0.0, 0.0, 0.0].repeat(4);
        mesh.bone_indices = vec![0; 16];
        mesh.indices = vec![0, 1, 2, 0, 2, 3];
        mesh
    }

    fn oversized() -> MeshData {
        let mut positions = vec![0.0; OVERSIZED * 3];
        positions[..3].copy_from_slice(&[-2.0, -3.0, -4.0]);
        positions[3..6].copy_from_slice(&[5.0, 6.0, 7.0]);
        positions_only(positions)
    }

    #[test]
    fn a_mesh_at_each_limit_is_kept_and_one_over_is_not() {
        let (vertices, indices) = (max_mesh_vertices(), max_mesh_indices());
        assert!(!exceeds(vertices, indices));
        assert!(exceeds(vertices + 1, 0));
        assert!(exceeds(0, indices + 1));
    }

    #[test]
    fn an_oversized_mesh_uploads_an_empty_placeholder() {
        let mesh = oversized();
        let payload = mesh_payload(&mesh);
        assert_eq!((payload.vertex_count, payload.index_count), (0, 0));
        assert_eq!((payload.vertices.len(), payload.indices.len()), (1, 1));
        assert_eq!(payload.refused, Some((OVERSIZED as u64, 0)));
    }

    #[test]
    fn an_ordinary_mesh_uploads_itself() {
        let mesh = quad();
        let payload = mesh_payload(&mesh);
        assert_eq!(payload.refused, None);
        assert_eq!((payload.vertex_count, payload.index_count), (4, 6));
        assert_eq!(payload.vertices.len(), 4);
        assert_eq!(*payload.indices, *mesh.indices);
    }

    #[test]
    fn an_oversized_mesh_keeps_its_real_box() {
        let bounds = AssetBounds::of_mesh(&oversized());
        let real = bounds.local.expect("a box");
        assert_eq!(real.min, Vec3::new(-2.0, -3.0, -4.0));
        assert_eq!(real.max, Vec3::new(5.0, 6.0, 7.0));
    }

    #[test]
    fn the_report_tells_meshes_and_levels_apart_and_gives_counts_and_limits() {
        let refused = RefusedMesh {
            hash: 7,
            level: 2,
            vertices: 3_000_001,
            indices: 4_500_002,
        };
        assert_ne!(refused.key(), RefusedMesh { hash: 8, ..refused }.key());
        assert_ne!(
            refused.key(),
            RefusedMesh {
                level: 0,
                ..refused
            }
            .key()
        );
        let diagnostic = refused.diagnostic();
        assert_eq!(diagnostic.code, code::MESH_TOO_LARGE);
        for part in [
            "3000001".to_string(),
            "4500002".to_string(),
            "level 2".to_string(),
            max_mesh_vertices().to_string(),
            max_mesh_indices().to_string(),
        ] {
            assert!(
                diagnostic.message.contains(&part),
                "{part} in {}",
                diagnostic.message
            );
        }
    }
}
