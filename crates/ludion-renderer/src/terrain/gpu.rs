//! The GPU copies of one terrain: the shared patch indices, the height, normal and weight textures
//! (and the far ring's) and the layer-map arrays with the quadtrees and bind group, the parameter
//! uniforms, and the per-frame patch instances.

use std::cell::OnceCell;
use std::sync::Arc;

use bytemuck::Zeroable;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::math::glam::Vec3;
use ludion_render_graph::Gpu;

use super::maps::{LayerArrays, layer_arrays};
use super::mirror::patch_indices;
use super::tree::{TerrainPatchRaw, TerrainTree};
use super::{FAR_BLEND_CELLS, TERRAIN_MAX_LAYERS, TerrainDraw, TerrainFar, TerrainProjection};
use crate::render::unit_f32_to_f16_bits;
use crate::reused_buffer::ReusedBuffer;
use crate::shader_gen;

/// The instance layout of [`TerrainPatchRaw`], step mode `Instance`.
pub(crate) const PATCH_ATTRIBUTES: [wgpu::VertexAttribute; 5] = wgpu::vertex_attr_array![
    0 => Uint32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4
];

struct Held {
    hash: u64,
    size: [u32; 2],
    spacing: f32,
    height: wgpu::TextureView,
    normal: wgpu::TextureView,
    /// The weights' hash and texel size, then layers 0 to 3 and 4 to 7.
    weights: (u64, [u32; 2], wgpu::TextureView, wgpu::TextureView),
    /// The maps' hash and their arrays.
    maps: (u64, LayerArrays),
    tree: Arc<TerrainTree>,
    far: Option<FarHeld>,
    bind_groups: OnceCell<TerrainBindGroups>,
}

/// A held terrain's group 4: the camera passes', and the casters' without the far ring.
#[derive(Clone)]
pub(crate) struct TerrainBindGroups {
    pub(crate) camera: wgpu::BindGroup,
    pub(crate) shadow: wgpu::BindGroup,
}

/// What identifies a ring's textures: its content hash, size, spacing and weights hash.
type FarKey = (u64, [u32; 2], f32, u64);

#[derive(Clone)]
struct FarHeld {
    key: FarKey,
    /// Height, normal, weights of layers 0 to 3 and of 4 to 7.
    views: [wgpu::TextureView; 4],
    /// The extended tree, over the grid held beside it.
    tree: Arc<TerrainTree>,
}

pub(crate) struct TerrainGpu {
    indices: wgpu::Buffer,
    index_count: u32,
    instances: ReusedBuffer,
    params: wgpu::Buffer,
    far_params: wgpu::Buffer,
    /// 1×1 stand-ins for a ring's textures, which nothing reads.
    no_far: [wgpu::TextureView; 4],
    /// The frame's patches, kept for its allocation.
    pub(crate) scratch: Vec<TerrainPatchRaw>,
    held: Option<Held>,
    uploads: u64,
    weight_uploads: u64,
    map_uploads: u64,
    far_uploads: u64,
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
        let uniform = |label, size: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let params = uniform(
            "terrain params",
            std::mem::size_of::<shader_gen::TerrainParams>(),
        );
        let far_params = uniform(
            "terrain far params",
            std::mem::size_of::<shader_gen::TerrainFarParams>(),
        );
        let no_far = FAR_FORMATS.map(|format| {
            empty_texture(device, "terrain no far", format, [1, 1])
                .create_view(&wgpu::TextureViewDescriptor::default())
        });
        Self {
            indices,
            index_count: data.len() as u32,
            instances: ReusedBuffer::new("terrain patches", wgpu::BufferUsages::VERTEX),
            params,
            far_params,
            no_far,
            scratch: Vec::new(),
            held: None,
            uploads: 0,
            weight_uploads: 0,
            map_uploads: 0,
            far_uploads: 0,
        }
    }

    /// Makes `draw` the held terrain. The height and normal textures and the tree are rebuilt only
    /// when its content hash, size or spacing differs from the held one's, the weight textures only
    /// when its weights hash or their size does, the map arrays only when its maps hash does, the
    /// far textures only when the ring's key does. Fails,
    /// keeping the held terrain, when the device cannot sample the maps.
    pub(crate) fn prepare(&mut self, gpu: &Gpu, draw: &TerrainDraw) -> Result<(), Diagnostic> {
        let (device, queue) = (gpu.device(), gpu.queue());
        let kept_maps = self
            .held
            .as_ref()
            .map(|held| &held.maps)
            .filter(|maps| maps.0 == draw.maps_hash())
            .cloned();
        let key = (
            draw.weights_hash(),
            draw.weights().map_or([1, 1], |_| draw.size()),
        );
        let kept = self
            .held
            .as_ref()
            .map(|held| &held.weights)
            .filter(|weights| (weights.0, weights.1) == key)
            .cloned();
        let same_grid = self.held.as_ref().is_some_and(|held| {
            held.hash == draw.content_hash()
                && held.size == draw.size()
                && held.spacing == draw.spacing()
        });
        let far_key: Option<FarKey> = draw.far().map(|far| {
            (
                far.content_hash(),
                far.size(),
                far.spacing(),
                far.weights_hash(),
            )
        });
        let held_far = self.held.as_ref().and_then(|held| held.far.as_ref());
        let same_far = held_far.map(|far| far.key) == far_key;
        if same_grid && same_far && kept.is_some() && kept_maps.is_some() {
            return Ok(());
        }
        let maps = match kept_maps {
            Some(maps) => maps,
            None => {
                self.map_uploads += 1;
                (draw.maps_hash(), layer_arrays(gpu, draw)?)
            }
        };
        let weights = kept.unwrap_or_else(|| {
            self.weight_uploads += 1;
            let [a, b] = weight_textures(device, queue, draw.weights(), draw.size());
            (key.0, key.1, a, b)
        });
        let kept_far = held_far.filter(|far| Some(far.key) == far_key).cloned();
        // The extended tree depends on the walkable grid too, so a new grid replaces it.
        let far = far_key.zip(draw.far()).map(|(key, far)| match kept_far {
            Some(kept) if same_grid => kept,
            Some(kept) => FarHeld {
                tree: draw.extended_tree().expect("the draw has a ring"),
                ..kept
            },
            None => {
                self.far_uploads += 1;
                FarHeld {
                    key,
                    views: far_textures(device, queue, far),
                    tree: draw.extended_tree().expect("the draw has a ring"),
                }
            }
        });
        if same_grid && let Some(held) = &mut self.held {
            held.weights = weights;
            held.maps = maps;
            held.far = far;
            held.bind_groups = OnceCell::new();
            return Ok(());
        }
        let heights = texture(
            device,
            queue,
            "terrain height",
            wgpu::TextureFormat::R32Float,
            draw.size(),
            bytemuck::cast_slice(draw.heights()),
        );
        let normals = normal_texture(device, queue, "terrain normal", draw.normals(), draw.size());
        self.held = Some(Held {
            hash: draw.content_hash(),
            size: draw.size(),
            spacing: draw.spacing(),
            height: heights,
            normal: normals,
            weights,
            maps,
            tree: draw.tree(),
            far,
            bind_groups: OnceCell::new(),
        });
        self.uploads += 1;
        Ok(())
    }

    /// Writes `draw`'s parameter uniform for a scene around `scene_origin`, after
    /// [`TerrainGpu::prepare`]; every frame of one terrain around one origin writes the same bytes.
    pub(crate) fn write_params(&self, queue: &wgpu::Queue, draw: &TerrainDraw, scene_origin: Vec3) {
        let size = draw.size();
        let spacing = draw.spacing();
        let mut layers = [shader_gen::TerrainLayerParams::zeroed(); TERRAIN_MAX_LAYERS];
        for (slot, layer) in layers.iter_mut().zip(draw.layers()) {
            let [r, g, b] = layer.base_color;
            slot.base_roughness = [r, g, b, layer.roughness];
            slot.metallic_porosity = [layer.metallic, layer.porosity, 0.0, 0.0];
        }
        for (slot, maps) in layers.iter_mut().zip(draw.layer_maps()) {
            slot.metallic_porosity[2] = maps.normal_scale;
            slot.metallic_porosity[3] = maps.occlusion_strength;
            slot.tiling[0] = maps.tiling;
            // The maps repeat from the world's zero, not the scene's: the origin's own fraction of a
            // repeat, in `f64`, moves the coordinate back there.
            for (lane, origin) in slot.tiling[1..].iter_mut().zip(scene_origin.to_array()) {
                *lane = (f64::from(origin) * f64::from(maps.tiling)).rem_euclid(1.0) as f32;
            }
            for (bit, set) in [
                (shader_gen::TERRAIN_ALBEDO_MAP, maps.albedo.is_some()),
                (shader_gen::TERRAIN_SURFACE_MAP, maps.surface.is_some()),
                (
                    shader_gen::TERRAIN_TRIPLANAR,
                    maps.projection == TerrainProjection::Triplanar,
                ),
            ] {
                if set {
                    slot.flags[0] |= bit;
                }
            }
        }
        let params = shader_gen::TerrainParams {
            origin: draw.origin().to_array(),
            spacing,
            size,
            half_extent: size.map(|side| (side - 1) as f32 * spacing / 2.0),
            layer_count: draw.layers().len() as u32,
            layers,
            ..shader_gen::TerrainParams::zeroed()
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        let far_params = match (draw.far(), draw.extended_tree()) {
            (Some(far), Some(tree)) => shader_gen::TerrainFarParams {
                size: tree.size(),
                offset: tree.offset(),
                far_size: far.size(),
                far_half_extent: far
                    .size()
                    .map(|side| (side - 1) as f32 * far.spacing() / 2.0),
                far_spacing: far.spacing(),
                blend: FAR_BLEND_CELLS * far.spacing(),
            },
            _ => shader_gen::TerrainFarParams::zeroed(),
        };
        queue.write_buffer(&self.far_params, 0, bytemuck::bytes_of(&far_params));
    }

    /// The held terrain's group 4s, made on first use; `None` before [`TerrainGpu::prepare`].
    pub(crate) fn bind_groups(
        &self,
        device: &wgpu::Device,
        [layout, shadow_layout]: [&wgpu::BindGroupLayout; 2],
        sampler: &wgpu::Sampler,
        layer_sampler: &wgpu::Sampler,
    ) -> Option<TerrainBindGroups> {
        let held = self.held.as_ref()?;
        let far = held.far.as_ref().map_or(&self.no_far, |far| &far.views);
        let groups = held.bind_groups.get_or_init(|| {
            let mut entries = vec![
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
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_WEIGHTS_A_BINDING,
                    resource: wgpu::BindingResource::TextureView(&held.weights.2),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_WEIGHTS_B_BINDING,
                    resource: wgpu::BindingResource::TextureView(&held.weights.3),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_ALBEDO_BINDING,
                    resource: wgpu::BindingResource::TextureView(&held.maps.1.views[0]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_SURFACE_BINDING,
                    resource: wgpu::BindingResource::TextureView(&held.maps.1.views[1]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_LAYER_SAMPLER_BINDING,
                    resource: wgpu::BindingResource::Sampler(layer_sampler),
                },
            ];
            let group = |label, layout, entries: &[wgpu::BindGroupEntry<'_>]| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(label),
                    layout,
                    entries,
                })
            };
            let shadow = group("terrain shadow bind group", shadow_layout, &entries);
            entries.extend([
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_FAR_BINDING,
                    resource: self.far_params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_FAR_HEIGHT_BINDING,
                    resource: wgpu::BindingResource::TextureView(&far[0]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_FAR_NORMAL_BINDING,
                    resource: wgpu::BindingResource::TextureView(&far[1]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_FAR_WEIGHTS_A_BINDING,
                    resource: wgpu::BindingResource::TextureView(&far[2]),
                },
                wgpu::BindGroupEntry {
                    binding: shader_gen::TERRAIN_FAR_WEIGHTS_B_BINDING,
                    resource: wgpu::BindingResource::TextureView(&far[3]),
                },
            ]);
            TerrainBindGroups {
                camera: group("terrain bind group", layout, &entries),
                shadow,
            }
        });
        Some(groups.clone())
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

    /// The walkable tree, which the shadow maps draw.
    pub(crate) fn tree(&self) -> Option<&TerrainTree> {
        self.held.as_ref().map(|held| &*held.tree)
    }

    /// The tree the camera draws: the extended one with a far ring, else the walkable one.
    pub(crate) fn camera_tree(&self) -> Option<&TerrainTree> {
        self.held
            .as_ref()
            .map(|held| held.far.as_ref().map_or(&*held.tree, |far| &*far.tree))
    }

    pub(crate) fn index_buffer(&self) -> &wgpu::Buffer {
        &self.indices
    }

    pub(crate) fn index_count(&self) -> u32 {
        self.index_count
    }

    /// How many times the height and normal textures were rebuilt.
    #[cfg(test)]
    pub(crate) fn uploads(&self) -> u64 {
        self.uploads
    }

    /// How many times the far textures were rebuilt.
    #[cfg(test)]
    pub(crate) fn far_uploads(&self) -> u64 {
        self.far_uploads
    }

    /// How many times the layer-map arrays were rebuilt.
    #[cfg(test)]
    pub(crate) fn map_uploads(&self) -> u64 {
        self.map_uploads
    }

    /// How many times the weight textures were rebuilt.
    #[cfg(test)]
    pub(crate) fn weight_uploads(&self) -> u64 {
        self.weight_uploads
    }
}

const FAR_FORMATS: [wgpu::TextureFormat; 4] = [
    wgpu::TextureFormat::R32Float,
    wgpu::TextureFormat::Rg16Float,
    wgpu::TextureFormat::Rgba8Unorm,
    wgpu::TextureFormat::Rgba8Unorm,
];

/// The ring's height, normal and weight textures.
fn far_textures(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    far: &TerrainFar,
) -> [wgpu::TextureView; 4] {
    let size = far.size();
    let height = texture(
        device,
        queue,
        "terrain far height",
        FAR_FORMATS[0],
        size,
        bytemuck::cast_slice(far.heights()),
    );
    let normal = normal_texture(device, queue, "terrain far normal", far.normals(), size);
    let [a, b] = weight_textures(device, queue, far.weights(), size);
    [height, normal, a, b]
}

/// The normals' x and z as an `Rg16Float` texture.
fn normal_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    normals: &[[f32; 3]],
    size: [u32; 2],
) -> wgpu::TextureView {
    let packed: Vec<[u16; 2]> = normals
        .iter()
        .map(|n| [signed_unit_f16(n[0]), signed_unit_f16(n[2])])
        .collect();
    let format = wgpu::TextureFormat::Rg16Float;
    texture(
        device,
        queue,
        label,
        format,
        size,
        bytemuck::cast_slice(&packed),
    )
}

/// The two weight textures, layers 0 to 3 and 4 to 7, of `size` points; without weights, 1×1
/// textures of layer 0.
fn weight_textures(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    points: Option<&[[u8; TERRAIN_MAX_LAYERS]]>,
    size: [u32; 2],
) -> [wgpu::TextureView; 2] {
    let first_only = [[u8::MAX, 0, 0, 0, 0, 0, 0, 0]];
    let (points, size) = match points {
        Some(points) => (points, size),
        None => (&first_only[..], [1, 1]),
    };
    [(0, "terrain weights a"), (4, "terrain weights b")].map(|(first, label)| {
        let texels: Vec<u8> = points
            .iter()
            .flat_map(|point| &point[first..first + 4])
            .copied()
            .collect();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        texture(device, queue, label, format, size, &texels)
    })
}

/// A one-mip texture of `size` texels, zeroed until written.
fn empty_texture(
    device: &wgpu::Device,
    label: &str,
    format: wgpu::TextureFormat,
    size: [u32; 2],
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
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
    let texture = empty_texture(device, label, format, size);
    queue.write_texture(
        texture.as_image_copy(),
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size[0] * 4),
            rows_per_image: Some(size[1]),
        },
        texture.size(),
    );
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

/// A value in `[-1, 1]` as IEEE half-float bits.
pub(super) fn signed_unit_f16(v: f32) -> u16 {
    unit_f32_to_f16_bits(v.abs()) | if v.is_sign_negative() { 0x8000 } else { 0 }
}
