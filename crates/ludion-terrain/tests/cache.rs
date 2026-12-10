//! The content cache: hits skip the bake, any input change misses, corrupt files recover.

mod common;

use std::cell::Cell;
use std::path::PathBuf;

use common::*;
use ludion_terrain::cache::{self, bake_cached};
use ludion_terrain::{HeightGrid, bake, bake_far, bake_layers};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ludion-terrain-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

const WITH_IMAGE: &str = "heights:\n  - op: image\n    file: h.png\n    low: 0.0\n    high: 4.0\n  - op: noise\n    type: smooth\n    scale: 5.0\n    height: 1.0\n";

fn setup() -> (String, Files) {
    let mut files = Files::new();
    files.insert(
        "h.png".into(),
        gray16(17, |x, z| ((x * 900 + z * 400) % 60000) as u16),
    );
    (format!("{}{WITH_IMAGE}", head(33, "1.0")), files)
}

#[test]
fn a_second_call_returns_an_equal_grid_without_baking() {
    let (text, files) = setup();
    let store = scratch("hit");
    let document = doc(&text);
    let reads = Cell::new(0);
    let counted = |p: &str| {
        reads.set(reads.get() + 1);
        reader(&files)(p)
    };
    let first = bake_cached(&document, &counted, &store).unwrap();
    assert!(!first.hit);
    assert_eq!(first.grid, bake(&document, &reader(&files)).unwrap());
    let stored: Vec<_> = std::fs::read_dir(&store).unwrap().collect();
    assert_eq!(stored.len(), 1);
    let name = stored[0]
        .as_ref()
        .unwrap()
        .file_name()
        .into_string()
        .unwrap();
    assert_eq!(name, format!("{:016x}.bake", first.key));
    // Replace the stored bake with another valid one: a hit returns it, so no bake ran.
    let entry = store.join(&name);
    let other = bake_cached(
        &doc(&text.replace("high: 4.0", "high: 9.0")),
        &counted,
        &store,
    )
    .unwrap();
    assert_ne!(other.grid, first.grid);
    std::fs::copy(store.join(format!("{:016x}.bake", other.key)), &entry).unwrap();
    let second = bake_cached(&document, &counted, &store).unwrap();
    assert!(second.hit);
    assert_eq!(second.key, first.key);
    assert_eq!(second.grid, other.grid);
    assert_eq!(reads.get(), 3, "the files are read once per call");
    let _ = std::fs::remove_dir_all(&store);
}

#[test]
fn a_stored_entry_is_a_hit_with_an_equal_bake() {
    let (text, files) = setup();
    let document = doc(&text);
    let first = bake_cached(&document, &reader(&files), &scratch("entry-a")).unwrap();
    assert!(!first.hit);
    let store = scratch("entry-b");
    let path = cache::store_entry(&first, &store).unwrap();
    assert_eq!(path, store.join(cache::entry_name(first.key)));
    let second = bake_cached(&document, &reader(&files), &store).unwrap();
    assert!(second.hit);
    assert_eq!(
        (second.grid, second.weights, second.far),
        (first.grid, first.weights, first.far)
    );
    let _ = std::fs::remove_dir_all(&store);
    let _ = std::fs::remove_dir_all(scratch("entry-a"));
}

#[test]
fn changing_one_image_byte_changes_the_key() {
    let (text, mut files) = setup();
    let document = doc(&text);
    let list = |f: &Files| vec![("h.png".to_string(), f["h.png"].clone())];
    let before = cache::key(&document, &list(&files));
    let bytes = files.get_mut("h.png").unwrap();
    let last = bytes.len() / 2;
    bytes[last] ^= 1;
    assert_ne!(before, cache::key(&document, &list(&files)));
    let other = doc(&text.replace("high: 4.0", "high: 4.5"));
    assert_ne!(before, cache::key(&other, &list(&setup().1)));
}

#[test]
fn a_truncated_cache_file_is_rebaked_and_replaced() {
    let (text, files) = setup();
    let store = scratch("corrupt");
    let document = doc(&text);
    let good = bake_cached(&document, &reader(&files), &store).unwrap();
    let entry = std::fs::read_dir(&store)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let bytes = std::fs::read(&entry).unwrap();
    std::fs::write(&entry, &bytes[..bytes.len() / 2]).unwrap();
    let again = bake_cached(&document, &reader(&files), &store).unwrap();
    assert!(!again.hit, "a corrupt entry is a miss");
    assert_eq!(again.grid, good.grid);
    assert_eq!(
        std::fs::read(&entry).unwrap(),
        bytes,
        "the file was replaced"
    );
    let _ = std::fs::remove_dir_all(&store);
}

#[test]
fn a_cache_file_of_another_size_or_with_a_nan_is_rebaked() {
    let (text, files) = setup();
    let store = scratch("unusable");
    let document = doc(&text);
    let good = bake_cached(&document, &reader(&files), &store).unwrap();
    let entry = store.join(format!("{:016x}.bake", good.key));
    let bytes = std::fs::read(&entry).unwrap();
    let smaller =
        bake_cached(&doc(&text.replace("- 33", "- 17")), &reader(&files), &store).unwrap();
    let smaller = std::fs::read(store.join(format!("{:016x}.bake", smaller.key))).unwrap();
    // The heights section starts after the bundle's magic and its length.
    let heights = 4 + 8;
    let last = heights + good.grid.to_bytes().len() - 4;
    let mut nan = bytes.clone();
    nan[last..last + 4].copy_from_slice(&f32::NAN.to_le_bytes());
    // Bytes 16..20 of the grid's header are the spacing.
    let mut spaced = bytes.clone();
    spaced[heights + 16..heights + 20].copy_from_slice(&2.0f32.to_le_bytes());
    for bad in [smaller, nan, spaced] {
        std::fs::write(&entry, bad).unwrap();
        let again = bake_cached(&document, &reader(&files), &store).unwrap();
        assert!(!again.hit);
        assert_eq!(again.grid, good.grid);
        assert_eq!(std::fs::read(&entry).unwrap(), bytes);
    }
    let _ = std::fs::remove_dir_all(&store);
}

#[test]
fn bytes_round_trip_and_bad_bytes_are_refused() {
    let (text, files) = setup();
    let grid = bake(&doc(&text), &reader(&files)).unwrap();
    let bytes = grid.to_bytes();
    assert_eq!(HeightGrid::from_bytes(&bytes), Some(grid.clone()));
    assert!(HeightGrid::from_bytes(&bytes[..bytes.len() - 1]).is_none());
    let mut wrong = bytes.clone();
    wrong[0] = b'X';
    assert!(HeightGrid::from_bytes(&wrong).is_none());
    let mut version = bytes;
    version[4] = 9;
    assert!(HeightGrid::from_bytes(&version).is_none());
    assert_eq!(cache::DIR, ".ludion/terrain");
}

#[test]
fn a_hit_returns_the_weights_and_far_grid_and_a_corrupt_bundle_rebakes() {
    let files = fixtures();
    let store = scratch("layered");
    let document = doc(&layered(33));
    let first = bake_cached(&document, &reader(&files), &store).unwrap();
    assert!(!first.hit);
    assert_eq!(
        first.weights,
        bake_layers(&document, &first.grid, &reader(&files)).unwrap()
    );
    assert_eq!(first.far, bake_far(&document, &reader(&files)).unwrap());
    assert!(first.far.is_some());
    let second = bake_cached(&document, &reader(&files), &store).unwrap();
    assert!(second.hit);
    assert_eq!(second.weights, first.weights);
    assert_eq!(second.far, first.far);

    let entry = store.join(format!("{:016x}.bake", first.key));
    let bytes = std::fs::read(&entry).unwrap();
    let mut padded = bytes.clone();
    padded.push(0);
    let mut magic = bytes.clone();
    magic[0] = b'X';
    for bad in [bytes[..bytes.len() - 1].to_vec(), padded, magic] {
        std::fs::write(&entry, bad).unwrap();
        let again = bake_cached(&document, &reader(&files), &store).unwrap();
        assert!(!again.hit);
        assert_eq!(again.far, first.far);
        assert_eq!(std::fs::read(&entry).unwrap(), bytes);
    }
    let _ = std::fs::remove_dir_all(&store);
}

#[test]
fn a_layer_weight_file_is_part_of_the_key() {
    let mut files = fixtures();
    let store = scratch("weight-key");
    let document = doc(&layered(17));
    let first = bake_cached(&document, &reader(&files), &store).unwrap();
    files.insert("paint.png".into(), gray8(5, |_, _| 7));
    let second = bake_cached(&document, &reader(&files), &store).unwrap();
    assert!(!second.hit);
    assert_ne!(second.key, first.key);
    let _ = std::fs::remove_dir_all(&store);
}
