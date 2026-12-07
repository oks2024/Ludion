//! The GPU copies of one terrain: the shared patch indices, the height and normal textures with
//! their quadtree and bind group, the parameter uniform, and the per-frame patch instances.

use std::cell::OnceCell;

use super::TerrainDraw;
use super::mirror::patch_indices;
use super::tree::{TerrainPatchRaw, TerrainTree};
use crate::render::unit_f32_to_f16_bits;
use crate::reused_buffer::ReusedBuffer;
use crate::shader_gen;

/// The instance layout of [`TerrainPatchRaw`], step mode `Instance`.
pub(crate) const PATCH_ATTRIBUTES: [wgpu::VertexAttribute; 2] =
    wgpu::vertex_attr_array![0 => Uint32x4, 1 => Float32x4];

struct Held {
    hash: u64,
    size: [u32; 2],
    spacing: f32,
    height: wgpu::TextureView,
    normal: wgpu::TextureView,
    tree: TerrainTree,
    bind_group: OnceCell<wgpu::BindGroup>,
}

pub(crate) struct TerrainGpu {
    indices: wgpu::Buffer,
    index_count: u32,
    instances: ReusedBuffer,
    params: wgpu::Buffer,
    /// The frame's patches, kept for its allocation.
    pub(crate) scratch: Vec<TerrainPatchRaw>,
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
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("terrain params"),
            size: std::mem::size_of::<shader_gen::TerrainParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            indices,
            index_count: data.len() as u32,
            instances: ReusedBuffer::new("terrain patches", wgpu::BufferUsages::VERTEX),
            params,
            scratch: Vec::new(),
            held: None,
            uploads: 0,
        }
    }

    /// Makes `draw` the held terrain. The textures and the tree are rebuilt only when its content
    /// hash, size or spacing differs from the held one's.
    pub(crate) fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        draw: &TerrainDraw,
    ) {
        if let Some(held) = &mut self.held
            && held.hash == draw.content_hash()
            && held.size == draw.size()
            && held.spacing == draw.spacing()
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
            size: draw.size(),
            spacing: draw.spacing(),
            height: heights,
            normal: normals,
            tree: TerrainTree::new(draw),
            bind_group: OnceCell::new(),
        });
        self.uploads += 1;
    }

    /// Writes `draw`'s parameter uniform; every frame of one terrain writes the same bytes.
    pub(crate) fn write_params(&self, queue: &wgpu::Queue, draw: &TerrainDraw) {
        let size = draw.size();
        let spacing = draw.spacing();
        let params = shader_gen::TerrainParams {
            origin: draw.origin().to_array(),
            spacing,
            size,
            half_extent: size.map(|side| (side - 1) as f32 * spacing / 2.0),
            base_color: draw.base_color(),
            roughness: draw.roughness(),
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
    }

    /// The held terrain's group 4, made on first use; `None` before [`TerrainGpu::prepare`].
    pub(crate) fn bind_group(
        &self,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
    ) -> Option<wgpu::BindGroup> {
        let held = self.held.as_ref()?;
        let group = held.bind_group.get_or_init(|| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("terrain bind group"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: shader_gen::TERRAIN_BINDING,
                        resource: self.params.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::TERRAIN_HEIGHT_BINDING,
                        resource: wgpu::BindingResource::TextureView(&held.height),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::TERRAIN_NORMAL_BINDING,
                        resource: wgpu::BindingResource::TextureView(&held.normal),
                    },
                    wgpu::BindGroupEntry {
                        binding: shader_gen::TERRAIN_SAMPLER_BINDING,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        });
        Some(group.clone())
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

    #[cfg(test)]
    pub(crate) fn height_view(&self) -> Option<&wgpu::TextureView> {
        self.held.as_ref().map(|held| &held.height)
    }

    #[cfg(test)]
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
