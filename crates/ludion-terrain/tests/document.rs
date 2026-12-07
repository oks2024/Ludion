//! Round trip, idempotence and minimality of the canonical writer.

use ludion_terrain::{emit, parse};

fn canonical(text: &str) -> String {
    emit(&parse(text).unwrap_or_else(|d| panic!("{d:?}")))
}

#[test]
fn a_document_using_every_feature_has_one_canonical_text() {
    let once = canonical(include_str!("data/full.in.yaml"));
    assert_eq!(once, include_str!("data/full.yaml"));
    assert_eq!(
        canonical(&once),
        once,
        "emit -> parse -> emit is idempotent"
    );
}

#[test]
fn a_minimal_document_emits_no_key_it_did_not_have() {
    let text = "format: 1
kind: terrain
size:
  - 65
  - 65
spacing: 1.0
heights:
  - op: stamp
    at:
      - 0.0
      - 0.0
    radius: 5.0
    height: 2.0
";
    assert_eq!(canonical(text), text);
}

#[test]
fn a_short_float_stays_short() {
    let text = "format: 1
kind: terrain
size:
  - 9
  - 9
spacing: 0.1
";
    assert_eq!(canonical(text), text);
}
