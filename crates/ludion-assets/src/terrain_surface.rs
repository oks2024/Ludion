//! A terrain layer's **surface map**: its normal, metallic-roughness and occlusion maps packed into
//! one linear RGBA8 image. The doc of `TerrainLayerMaps` in `ludion-renderer`'s `terrain.rs` is the
//! contract, and this is its producer:
//!
//! - `r`, `g`: the tangent-space normal's x and y, encoded `v * 0.5 + 0.5` (z is rebuilt);
//! - `b`: the roughness multiplier, glTF metallic-roughness `.g`;
//! - `a`: occlusion, glTF occlusion `.r`.
//!
//! A neutral texel is `(128, 128, 255, 255)`. Metallic stays the layer's flat value.

use ludion_core::codes::code::TERRAIN_LAYER_MAPS;
use ludion_core::diagnostics::Diagnostic;

use crate::{Image, content_hash};

/// The packing's version. Part of every [`surface_hash`], so bumping it invalidates every packed
/// surface.
pub const SURFACE_PACK_VERSION: u32 = 1;

/// The identity of the surface packed from maps of these [content hashes](Image::hash), `None`
/// where the layer has no such map. It depends on which slot holds which hash.
pub fn surface_hash(
    normal: Option<u64>,
    metallic_roughness: Option<u64>,
    occlusion: Option<u64>,
) -> u64 {
    let mut bytes = SURFACE_PACK_VERSION.to_le_bytes().to_vec();
    for slot in [normal, metallic_roughness, occlusion] {
        bytes.push(u8::from(slot.is_some()));
        bytes.extend(slot.unwrap_or(0).to_le_bytes());
    }
    content_hash(&bytes)
}

/// Packs a layer's maps into its surface map, `None` when it has none of them. An absent map packs
/// its neutral value; the result's hash is [`surface_hash`] of the present maps' hashes.
///
/// # Errors
/// `L1850` when the present maps differ in size.
///
/// ```
/// use ludion_assets::Image;
/// use ludion_assets::terrain_surface::pack_surface;
///
/// let occlusion = Image { width: 1, height: 1, rgba: vec![40, 0, 0, 255], hash: 7 };
/// let surface = pack_surface(None, None, Some(&occlusion))?.expect("one map is present");
/// assert_eq!(surface.rgba, [128, 128, 255, 40]);
/// # Ok::<(), ludion_core::diagnostics::Diagnostic>(())
/// ```
pub fn pack_surface(
    normal: Option<&Image>,
    metallic_roughness: Option<&Image>,
    occlusion: Option<&Image>,
) -> Result<Option<Image>, Diagnostic> {
    let present: Vec<(&str, &Image)> = [
        ("normal", normal),
        ("metallic-roughness", metallic_roughness),
        ("occlusion", occlusion),
    ]
    .into_iter()
    .filter_map(|(name, image)| image.map(|image| (name, image)))
    .collect();
    let Some(&(_, first)) = present.first() else {
        return Ok(None);
    };
    let (width, height) = (first.width, first.height);
    if present
        .iter()
        .any(|(_, image)| (image.width, image.height) != (width, height))
    {
        let sizes: Vec<String> = present
            .iter()
            .map(|(name, image)| format!("{name} is {} x {}", image.width, image.height))
            .collect();
        return Err(Diagnostic::new(
            TERRAIN_LAYER_MAPS,
            format!(
                "a terrain layer's maps differ in size: {}",
                sizes.join(", ")
            ),
        )
        .with_help("resize the layer's maps to one size"));
    }

    let mut rgba = [128, 128, 255, 255].repeat(width as usize * height as usize);
    for (index, texel) in rgba.chunks_exact_mut(4).enumerate() {
        let at = index * 4;
        if let Some(map) = normal {
            texel[..2].copy_from_slice(&map.rgba[at..at + 2]);
        }
        if let Some(map) = metallic_roughness {
            texel[2] = map.rgba[at + 1];
        }
        if let Some(map) = occlusion {
            texel[3] = map.rgba[at];
        }
    }
    Ok(Some(Image {
        width,
        height,
        rgba,
        hash: surface_hash(
            normal.map(|map| map.hash),
            metallic_roughness.map(|map| map.hash),
            occlusion.map(|map| map.hash),
        ),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(size: u32, texels: &[[u8; 4]], hash: u64) -> Image {
        Image {
            width: size,
            height: size,
            rgba: texels.concat(),
            hash,
        }
    }

    #[test]
    fn a_packed_surface_takes_each_channel_from_its_map() {
        let texels = |base: u8| -> [[u8; 4]; 4] {
            std::array::from_fn(|texel| {
                std::array::from_fn(|channel| base + (texel * 4 + channel) as u8)
            })
        };
        let normal = map(2, &texels(0), 1);
        let metallic_roughness = map(2, &texels(50), 2);
        let occlusion = map(2, &texels(100), 3);
        let surface = pack_surface(Some(&normal), Some(&metallic_roughness), Some(&occlusion))
            .unwrap()
            .unwrap();
        assert_eq!((surface.width, surface.height), (2, 2));
        assert_eq!(
            surface.rgba,
            [
                [0, 1, 51, 100],
                [4, 5, 55, 104],
                [8, 9, 59, 108],
                [12, 13, 63, 112]
            ]
            .concat()
        );
        assert_eq!(surface.hash, surface_hash(Some(1), Some(2), Some(3)));
    }

    #[test]
    fn a_missing_map_packs_its_neutral_value() {
        let source = map(1, &[[10, 20, 30, 40]], 5);
        let packed = |n, m, o| pack_surface(n, m, o).unwrap().map(|surface| surface.rgba);
        assert_eq!(
            packed(Some(&source), None, None),
            Some(vec![10, 20, 255, 255])
        );
        assert_eq!(
            packed(None, Some(&source), None),
            Some(vec![128, 128, 20, 255])
        );
        assert_eq!(
            packed(None, None, Some(&source)),
            Some(vec![128, 128, 255, 10])
        );
        assert_eq!(packed(None, None, None), None);
    }

    #[test]
    fn maps_of_two_sizes_refuse_with_l1850() {
        let normal = map(2, &[[0; 4]; 4], 1);
        let occlusion = map(1, &[[0; 4]], 2);
        let error = pack_surface(Some(&normal), None, Some(&occlusion)).unwrap_err();
        assert_eq!(error.code, TERRAIN_LAYER_MAPS);
        assert!(
            error
                .message
                .contains("normal is 2 x 2, occlusion is 1 x 1"),
            "{}",
            error.message
        );
    }

    #[test]
    fn the_surface_hash_is_order_sensitive_and_stable() {
        assert_ne!(
            surface_hash(Some(9), None, None),
            surface_hash(None, None, Some(9))
        );
        assert_ne!(
            surface_hash(Some(0), None, None),
            surface_hash(None, None, None)
        );
        // Moving this value means the pack record changed: every cooked surface is orphaned.
        assert_eq!(surface_hash(Some(1), None, Some(3)), 0xb2a8_479b_747a_b0f5);
    }
}
