//! The two layer-map arrays of one terrain, one slice per layer slot: decoded images with their mip
//! chains built here, or cooked blocks copied as stored.

use ludion_assets::mips::{Level, next_mip};
use ludion_core::codes::code::TERRAIN_LAYER_MAPS;
use ludion_core::diagnostics::Diagnostic;
use ludion_render_graph::Gpu;

use super::TerrainDraw;
use crate::compressed;
use crate::mipgen::mip_level_count;
use crate::render::copy_levels_staged;
use crate::scene::MapImage;

/// The albedo array, then the surface array.
#[derive(Clone)]
pub(super) struct LayerArrays {
    pub(super) views: [wgpu::TextureView; 2],
}

pub(super) fn layer_arrays(gpu: &Gpu, draw: &TerrainDraw) -> Result<LayerArrays, Diagnostic> {
    let [albedo, surface] = [("terrain albedo", true), ("terrain surface", false)];
    let slices = |pick: fn(&super::TerrainLayerMaps) -> Option<&MapImage>| {
        draw.layer_maps().iter().map(pick).collect::<Vec<_>>()
    };
    let albedo = array(gpu, albedo, &slices(|maps| maps.albedo.as_ref()))?;
    let surface = array(gpu, surface, &slices(|maps| maps.surface.as_ref()))?;
    Ok(LayerArrays {
        views: [albedo, surface],
    })
}

/// One array over `slices`; with no map it is a 1×1 dummy. An empty slot stays as wgpu zeroes it.
/// Cooked maps are already validated, so only the device can refuse them.
fn array(
    gpu: &Gpu,
    (label, srgb): (&str, bool),
    slices: &[Option<&MapImage>],
) -> Result<wgpu::TextureView, Diagnostic> {
    let source_format = if srgb {
        wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    };
    let Some(first) = slices.iter().flatten().next() else {
        let texture = array_texture(gpu, label, source_format, [1, 1], 1, 1);
        return Ok(array_view(&texture));
    };
    let size = first.size();
    let depth = slices.len() as u32;
    let present = || {
        (0u32..)
            .zip(slices)
            .filter_map(|(slot, image)| image.map(|image| (slot, image)))
    };
    match first {
        MapImage::Source(_) => {
            let levels = mip_level_count(size[0], size[1]);
            let texture = array_texture(gpu, label, source_format, size, depth, levels);
            for (slot, image) in present() {
                if let MapImage::Source(image) = image {
                    let level0 = Level {
                        width: image.width as usize,
                        height: image.height as usize,
                        rgba: image.rgba.clone(),
                    };
                    write_chain(gpu, &texture, slot, level0, srgb);
                }
            }
            Ok(array_view(&texture))
        }
        MapImage::Cooked(cooked) => {
            let format = cooked.image.format;
            if !gpu.supports_compressed(format) {
                return Err(Diagnostic::new(
                    TERRAIN_LAYER_MAPS,
                    format!("this GPU cannot sample {format:?} terrain layer maps"),
                )
                .with_help("load the layer maps from their PNGs, or cook for this GPU's target"));
            }
            let texture = array_texture(
                gpu,
                label,
                compressed::wgpu_format(format, srgb),
                size,
                depth,
                cooked.image.level_count(),
            );
            for (slot, image) in present() {
                if let MapImage::Cooked(cooked) = image {
                    copy_levels_staged(gpu, &texture, &cooked.image, slot);
                }
            }
            Ok(array_view(&texture))
        }
    }
}

fn array_texture(
    gpu: &Gpu,
    label: &str,
    format: wgpu::TextureFormat,
    size: [u32; 2],
    depth: u32,
    levels: u32,
) -> wgpu::Texture {
    gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: depth,
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// The array view, also of a one-slice texture, whose default view would be plain 2D.
fn array_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

/// Writes `level` and every mip under it into slice `slot`.
fn write_chain(gpu: &Gpu, texture: &wgpu::Texture, slot: u32, mut level: Level, srgb: bool) {
    for mip in 0..texture.mip_level_count() {
        if mip > 0 {
            level = next_mip(&level, srgb);
        }
        let (width, height) = (level.width as u32, level.height as u32);
        gpu.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: mip,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: slot,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &level.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
}
