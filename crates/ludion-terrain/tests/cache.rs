//! The content cache: hits skip the bake, any input change misses, corrupt files recover.

mod common;

use std::cell::Cell;
use std::path::PathBuf;

use common::*;
use ludion_terrain::cache::{self, bake_cached};
use ludion_terrain::{HeightGrid, bake};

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
    assert_eq!(name, format!("{:016x}.heights", first.key));
    // Replace the stored grid with another valid one: a hit returns it, so no bake ran.
    let entry = store.join(&name);
    let marked = HeightGrid::from_bytes(&std::fs::read(&entry).unwrap()).unwrap();
    let other = bake_cached(
        &doc(&text.replace("high: 4.0", "high: 9.0")),
        &counted,
        &store,
    )
    .unwrap()
    .grid;
    assert_ne!(other, marked);
    std::fs::write(&entry, other.to_bytes()).unwrap();
    let second = bake_cached(&document, &counted, &store).unwrap();
    assert!(second.hit);
    assert_eq!(second.key, first.key);
    assert_eq!(second.grid, other);
    assert_eq!(reads.get(), 3, "the files are read once per call");
    let _ = std::fs::remove_dir_all(&store);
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
    let entry = store.join(format!("{:016x}.heights", good.key));
    let bytes = std::fs::read(&entry).unwrap();
    let smaller = bake(&doc(&text.replace("- 33", "- 17")), &reader(&files)).unwrap();
    let mut nan = bytes.clone();
    let last = nan.len() - 4;
    nan[last..].copy_from_slice(&f32::NAN.to_le_bytes());
    // Bytes 16..20 of the header are the spacing.
    let mut spaced = bytes.clone();
    spaced[16..20].copy_from_slice(&2.0f32.to_le_bytes());
    for bad in [smaller.to_bytes(), nan, spaced] {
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
