//! A voxel model or assembly whose palette is a `kind: palette` file.

use ludion_core::diagnostics::Diagnostic;
use ludion_scene::{
    AssemblyDocument, VoxelDocument, check_assembly, check_voxel, emit_assembly, emit_voxel,
    load_assembly, load_voxel, parse_assembly, parse_voxel, validate_assembly, validate_voxel,
};

const SHARED: &str = "\
format: 1
kind: palette
palette:
  A:
    color: \"#cc4422\"
    roughness: 0.3
  B:
    color: \"#224466\"
ramps:
  - AB
";

const INLINE: &str = "\
palette:
  A:
    color: \"#cc4422\"
    roughness: 0.3
  B:
    color: \"#224466\"
ramps:
  - AB
";

const INCLUDE: &str = "\
palette:
  from: shared.palette.yaml
";

const OVERRIDES: &str = "\
palette:
  from: shared.palette.yaml
  overrides:
    A:
      color: \"#f9edc4\"
    C:
      color: \"#010203\"
      emissive: 2.0
";

const BODY: &str = "slices:\n  -\n    - \"AB\"\n";

fn voxel(palette: &str) -> String {
    format!("format: 1\nkind: voxel\nsize:\n  - 2\n  - 1\n  - 1\n{palette}{BODY}")
}

fn assembly(palette: &str) -> String {
    format!(
        "format: 1\nkind: assembly\nsize:\n  - 2\n  - 1\n  - 1\n{palette}parts:\n  \
         - name: body\n    file: body.part.yaml\n    pivot:\n      - 0\n      - 0\n      - 0\n    \
         place:\n      - 0\n      - 0\n      - 0\n"
    )
}

fn load(palette: &str, shared: &str) -> Result<VoxelDocument, Vec<Diagnostic>> {
    load_voxel(&voxel(palette), &mut |_| Ok(shared.to_string()))
}

fn load_body(palette: &str, shared: &str) -> Result<AssemblyDocument, Vec<Diagnostic>> {
    load_assembly(&assembly(palette), &mut |_| Ok(shared.to_string()))
}

/// The one diagnostic at `pointer`, which every include defect raises under `L1147`.
fn at<T: std::fmt::Debug>(result: Result<T, Vec<Diagnostic>>, pointer: &str) -> Diagnostic {
    let diagnostics = result.expect_err("the document is refused");
    let found = diagnostics
        .iter()
        .find(|d| d.path.as_deref() == Some(pointer))
        .unwrap_or_else(|| panic!("no diagnostic at {pointer}: {diagnostics:?}"));
    assert_eq!(found.code.as_str(), "L1147", "{found:?}");
    found.clone()
}

#[test]
fn palette_include_round_trips_in_both_kinds() {
    let own_ramps = format!("{OVERRIDES}ramps:\n  - BA\n");
    for palette in [INCLUDE, OVERRIDES, own_ramps.as_str()] {
        let source = voxel(palette);
        assert_eq!(emit_voxel(&parse_voxel(&source).unwrap()), source);
        let source = assembly(palette);
        let emitted = emit_assembly(&parse_assembly(&source).unwrap());
        assert_eq!(
            parse_assembly(&emitted).unwrap(),
            parse_assembly(&source).unwrap()
        );
        assert_eq!(emit_assembly(&parse_assembly(&emitted).unwrap()), emitted);
        assert!(emitted.contains(palette.split("ramps:").next().unwrap()));
    }
}

#[test]
fn palette_include_defects_are_refused_at_their_own_pointer() {
    let unknown = format!("{INCLUDE}  form: x\n");
    at(load(&unknown, SHARED), "/palette/form");
    at(load_body(&unknown, SHARED), "/palette/form");

    let empty = "palette:\n  from: \"\"\n";
    at(load(empty, SHARED), "/palette/from");
    at(load_body(empty, SHARED), "/palette/from");

    let long = format!("{INCLUDE}  overrides:\n    AB:\n      color: \"#010203\"\n");
    at(load(&long, SHARED), "/palette/overrides/AB");
    at(load_body(&long, SHARED), "/palette/overrides/AB");
}

#[test]
fn palette_include_equals_the_inline_palette() {
    assert_eq!(
        load(INCLUDE, SHARED).unwrap(),
        check_voxel(&voxel(INLINE)).unwrap()
    );
    assert_eq!(
        load_body(INCLUDE, SHARED).unwrap(),
        check_assembly(&assembly(INLINE)).unwrap()
    );
}

#[test]
fn palette_override_replaces_the_whole_entry_and_adds_glyphs() {
    for palette in [
        load(OVERRIDES, SHARED).unwrap().palette,
        load_body(OVERRIDES, SHARED).unwrap().palette,
    ] {
        let glyphs: Vec<&str> = palette.iter().map(|e| e.glyph.as_str()).collect();
        assert_eq!(glyphs, ["A", "B", "C"]);
        assert_eq!(palette[0].roughness, None);
        assert_eq!(palette[2].emissive, Some(2.0));
    }
}

#[test]
fn palette_ramps_are_inherited_unless_the_document_has_its_own() {
    assert_eq!(load(INCLUDE, SHARED).unwrap().ramps, ["AB"]);
    let own = format!("{INCLUDE}ramps:\n  - BA\n");
    assert_eq!(load(&own, SHARED).unwrap().ramps, ["BA"]);
    assert_eq!(load_body(&own, SHARED).unwrap().ramps, ["BA"]);
}

#[test]
fn palette_include_is_refused_where_no_file_is_read() {
    let refused = at(check_voxel(&voxel(INCLUDE)), "/palette/from");
    assert_eq!(
        refused.message,
        "this model's palette comes from `shared.palette.yaml`, a separate file this command does \
         not read"
    );
    assert_eq!(
        validate_voxel(&parse_voxel(&voxel(INCLUDE)).unwrap()),
        std::slice::from_ref(&refused)
    );
    assert_eq!(
        check_assembly(&assembly(INCLUDE)).unwrap_err(),
        std::slice::from_ref(&refused)
    );
    assert_eq!(
        validate_assembly(&parse_assembly(&assembly(INCLUDE)).unwrap()),
        [refused]
    );
}

#[test]
fn palette_file_defects_point_at_from() {
    let broken = SHARED.replace("#224466", "#22");
    let found = at(load(INCLUDE, &broken), "/palette/from");
    assert!(
        found
            .message
            .starts_with("the shared palette `shared.palette.yaml` at `/palette/B/color`: "),
        "{}",
        found.message
    );
    at(load(INCLUDE, "format: 1\nkind: sprite\n"), "/palette/from");
    at(load(INCLUDE, "a: [\n"), "/palette/from");
}

#[test]
fn palette_missing_a_glyph_after_the_merge_is_the_ordinary_error() {
    let shared = SHARED
        .replace("  B:\n    color: \"#224466\"\n", "")
        .replace("ramps:\n  - AB\n", "");
    let diagnostics = load(INCLUDE, &shared).expect_err("B is gone");
    assert_eq!(diagnostics[0].code.as_str(), "L1114", "{diagnostics:?}");
}
