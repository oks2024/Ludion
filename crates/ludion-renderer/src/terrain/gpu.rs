//! The GPU copies of one terrain: the shared patch indices, the height and normal textures with
//! their quadtree, and the per-frame patch instances.

use super::TerrainDraw;
use super::mirror::patch_indices;
use super::tree::{TerrainPatchRaw, TerrainTree};
use crate::render::unit_f32_to_f16_bits;
use crate::reused_buffer::ReusedBuffer;

/// The instance layout of [`TerrainPatchRaw`], step mode `Instance`.
pub(crate) const PATCH_ATTRIBUTES: [wgpu::VertexAttribute; 2] =
    wgpu::vertex_attr_array![0 => Uint32x4, 1 => Float32x4];

struct Held {
    hash: u64,
    height: wgpu::TextureView,
    normal: wgpu::TextureView,
    tree: TerrainTree,
}

pub(crate) struct TerrainGpu {
    indices: wgpu::Buffer,
    index_count: u32,
    instances: ReusedBuffer,
    held: Option<Held>,
    uploads: u64,
}

impl TerrainGpu {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let data = patch_indices();
        let indices = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("terrain patch indices"),
            size: std::mem::size_of_val(data.as_slice()) as u64,
            usage: wgpu::BufferUsages::INDEX,
            mapped_at_creation: true,
        });
        indices
            .slice(..)
            .get_mapped_range_mut()
            .expect("a buffer mapped at creation is mappable")
            .copy_from_slice(bytemuck::cast_slice(&data));
        indices.unmap();
        Self {
            indices,
            index_count: data.len() as u32,
            instances: ReusedBuffer::new("terrain patches", wgpu::BufferUsages::VERTEX),
            held: None,
            uploads: 0,
        }
    }

    /// Makes `draw` the held terrain. The textures and the tree are rebuilt only when its content
    /// hash differs from the held one.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        draw: &TerrainDraw,
    ) {
        if let Some(held) = &mut self.held
            && held.hash == draw.content_hash()
        {
            held.tree.set_origin(draw.origin());
            return;
        }
        let heights = texture(
            device,
            queue,
            "terrain height",
            wgpu::TextureFormat::R32Float,
            draw.size(),
            bytemuck::cast_slice(draw.heights()),
        );
        let packed: Vec<[u16; 2]> = draw
            .normals()
            .iter()
            .map(|n| [signed_unit_f16(n[0]), signed_unit_f16(n[2])])
            .collect();
        let normals = texture(
            device,
            queue,
            "terrain normal",
            wgpu::TextureFormat::Rg16Float,
            draw.size(),
            bytemuck::cast_slice(&packed),
        );
        self.held = Some(Held {
            hash: draw.content_hash(),
            height: heights,
            normal: normals,
            tree: TerrainTree::new(draw),
        });
        self.uploads += 1;
    }

    /// Writes one frame's patches; the buffer may be longer than they are.
    pub(crate) fn write_patches(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        patches: &[TerrainPatchRaw],
    ) -> wgpu::Buffer {
        let bytes: &[u8] = bytemuck::cast_slice(patches);
        self.instances
            .write(device, queue, bytes.len() as u64, |mut view| {
                view.copy_from_slice(bytes);
            })
    }

    pub(crate) fn height_view(&self) -> Option<&wgpu::TextureView> {
        self.held.as_ref().map(|held| &held.height)
    }

    pub(crate) fn normal_view(&self) -> Option<&wgpu::TextureView> {
        self.held.as_ref().map(|held| &held.normal)
    }

    pub(crate) fn tree(&self) -> Option<&TerrainTree> {
        self.held.as_ref().map(|held| &held.tree)
    }

    pub(crate) fn index_buffer(&self) -> &wgpu::Buffer {
        &self.indices
    }

    pub(crate) fn index_count(&self) -> u32 {
        self.index_count
    }

    /// How many times the textures were rebuilt.
    #[cfg(test)]
    pub(crate) fn uploads(&self) -> u64 {
        self.uploads
    }
}

/// A one-mip texture of `size` 4-byte texels holding `bytes`.
fn texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    format: wgpu::TextureFormat,
    size: [u32; 2],
    bytes: &[u8],
) -> wgpu::TextureView {
    let extent = wgpu::Extent3d {
        width: size[0],
        height: size[1],
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    queue.write_texture(
        texture.as_image_copy(),
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size[0] * 4),
            rows_per_image: Some(size[1]),
        },
        extent,
    );
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

/// A value in `[-1, 1]` as IEEE half-float bits.
pub(super) fn signed_unit_f16(v: f32) -> u16 {
    unit_f32_to_f16_bits(v.abs()) | if v.is_sign_negative() { 0x8000 } else { 0 }
}
