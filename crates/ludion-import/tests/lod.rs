//! Mesh LOD chains from `ludion_import::import`: generated levels (`--lod <screen>:<ratio>`) and
//! authored `<name>_LOD<n>` sibling nodes.

use ludion_import::{ExternalFiles, Import, ImportOptions, LodSpec, import};

/// One mesh of a test glTF: an `n × n` quad grid, optionally on a double-sided material.
struct Grid {
    n: usize,
    double_sided: bool,
    surface: Option<&'static str>,
}

fn grid_bytes(n: usize) -> (Vec<u8>, usize, usize) {
    let side = n + 1;
    let mut bytes = Vec::new();
    for y in 0..side {
        for x in 0..side {
            let (fx, fy) = (x as f32 / n as f32, y as f32 / n as f32);
            for v in [fx, fy, 0.05 * (fx * 6.0).sin() * (fy * 5.0).cos()] {
                bytes.extend(v.to_le_bytes());
            }
        }
    }
    let vertex_bytes = bytes.len();
    let mut indices = 0;
    for y in 0..n {
        for x in 0..n {
            let a = (y * side + x) as u32;
            for i in [
                a,
                a + 1,
                a + side as u32,
                a + 1,
                a + side as u32 + 1,
                a + side as u32,
            ] {
                bytes.extend(i.to_le_bytes());
                indices += 1;
            }
        }
    }
    (bytes, vertex_bytes, indices)
}

/// A glTF with one mesh per grid and one root node per `(name, mesh)`.
fn gltf(grids: &[Grid], nodes: &[(&str, usize)]) -> String {
    let mut buffer = Vec::new();
    let (mut views, mut accessors, mut meshes, mut materials) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (mesh, grid) in grids.iter().enumerate() {
        let (bytes, vertex_bytes, indices) = grid_bytes(grid.n);
        let at = buffer.len();
        buffer.extend(&bytes);
        let side = grid.n + 1;
        views.push(format!(
            r#"{{"buffer":0,"byteOffset":{at},"byteLength":{vertex_bytes},"target":34962}}"#
        ));
        views.push(format!(
            r#"{{"buffer":0,"byteOffset":{},"byteLength":{},"target":34963}}"#,
            at + vertex_bytes,
            bytes.len() - vertex_bytes
        ));
        accessors.push(format!(
            r#"{{"bufferView":{},"componentType":5126,"count":{},"type":"VEC3","min":[0,0,-0.1],"max":[1,1,0.1]}}"#,
            mesh * 2,
            side * side
        ));
        accessors.push(format!(
            r#"{{"bufferView":{},"componentType":5125,"count":{indices},"type":"SCALAR"}}"#,
            mesh * 2 + 1
        ));
        let extras = grid.surface.map_or(String::new(), |name| {
            format!(r#","extras":{{"ludion_surface":"{name}"}}"#)
        });
        materials.push(format!(
            r#"{{"doubleSided":{}{extras}}}"#,
            grid.double_sided
        ));
        meshes.push(format!(
            r#"{{"name":"m{mesh}","primitives":[{{"attributes":{{"POSITION":{}}},"indices":{},"material":{mesh}}}]}}"#,
            mesh * 2,
            mesh * 2 + 1
        ));
    }
    let nodes: Vec<String> = nodes
        .iter()
        .map(|(name, mesh)| format!(r#"{{"name":"{name}","mesh":{mesh}}}"#))
        .collect();
    format!(
        r#"{{"asset":{{"version":"2.0"}},"nodes":[{}],"meshes":[{}],"materials":[{}],"accessors":[{}],"bufferViews":[{}],"buffers":[{{"byteLength":{},"uri":"data:application/octet-stream;base64,{}"}}]}}"#,
        nodes.join(","),
        meshes.join(","),
        materials.join(","),
        accessors.join(","),
        views.join(","),
        buffer.len(),
        base64::encode(&buffer)
    )
}

fn run(json: &str, lods: &[LodSpec]) -> Result<Import, Vec<ludion_core::diagnostics::Diagnostic>> {
    import(
        json.as_bytes(),
        ExternalFiles::Refused,
        &ImportOptions {
            allow_lossy: false,
            lods: lods.to_vec(),
        },
    )
}

fn spec(screen_size: f64, ratio: Option<f64>) -> LodSpec {
    LodSpec { screen_size, ratio }
}

fn messages(errors: &[ludion_core::diagnostics::Diagnostic]) -> String {
    errors
        .iter()
        .map(|e| format!("{} {}", e.code.as_str(), e.message))
        .collect::<Vec<_>>()
        .join("\n")
}

fn plain(n: usize) -> Grid {
    Grid {
        n,
        double_sided: false,
        surface: None,
    }
}

fn tagged(n: usize, surface: &'static str) -> Grid {
    Grid {
        surface: Some(surface),
        ..plain(n)
    }
}

#[test]
fn no_lod_options_write_no_chain() {
    let import = run(&gltf(&[plain(8)], &[("rock", 0)]), &[]).unwrap();
    assert_eq!(import.meshes.len(), 1);
    assert!(import.meshes[0].doc.lods.is_empty());
}

#[test]
fn generated_levels_are_written_beside_the_base_and_listed_in_it() {
    let json = gltf(&[plain(16)], &[("rock", 0)]);
    let import = run(&json, &[spec(0.25, Some(0.5)), spec(0.1, Some(0.25))]).unwrap();
    let paths: Vec<&str> = import.meshes.iter().map(|m| m.rel_path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "meshes/m0.mesh.yaml",
            "meshes/m0.lod1.mesh.yaml",
            "meshes/m0.lod2.mesh.yaml"
        ]
    );
    let base = &import.meshes[0].doc;
    assert_eq!(
        base.lods
            .iter()
            .map(|l| (l.mesh.as_str(), l.screen_size))
            .collect::<Vec<_>>(),
        [("m0.lod1.mesh.yaml", 0.25), ("m0.lod2.mesh.yaml", 0.1)]
    );
    assert!(import.meshes[1].doc.indices.len() < base.indices.len());
    assert!(import.meshes[2].doc.indices.len() < import.meshes[1].doc.indices.len());
    for level in &import.meshes[1..] {
        assert!(level.doc.lods.is_empty());
    }
    // The whole plan stays valid, as the tree writer checks it.
    for mesh in &import.meshes {
        ludion_scene::check_mesh(&ludion_scene::emit_mesh(&mesh.doc)).expect("a valid document");
    }
}

#[test]
fn a_generated_chain_is_byte_reproducible() {
    let json = gltf(&[plain(16)], &[("rock", 0)]);
    let emit = || -> Vec<String> {
        run(&json, &[spec(0.25, Some(0.5))])
            .unwrap()
            .meshes
            .iter()
            .map(|m| format!("{}\n{}", m.rel_path, ludion_scene::emit_mesh(&m.doc)))
            .collect()
    };
    assert_eq!(emit(), emit());
}

#[test]
fn bad_level_requests_are_l1395() {
    let json = gltf(&[plain(8)], &[("rock", 0)]);
    for (lods, needle) in [
        (vec![spec(0.25, Some(1.5))], "ratio"),
        (
            vec![spec(0.1, Some(0.5)), spec(0.2, Some(0.25))],
            "strictly decreasing",
        ),
        (
            vec![spec(0.5, Some(0.5)), spec(0.4, None)],
            "some LOD levels carry a ratio",
        ),
        (
            vec![
                spec(0.5, Some(0.5)),
                spec(0.4, Some(0.4)),
                spec(0.3, Some(0.3)),
                spec(0.2, Some(0.2)),
            ],
            "at most 3",
        ),
        (vec![spec(0.5, None)], "this glTF has none"),
    ] {
        let errors = run(&json, &lods).expect_err("refused");
        let text = messages(&errors);
        assert!(text.contains("L1395") && text.contains(needle), "{text}");
    }
}

#[test]
fn authored_level_nodes_become_level_documents_and_no_parts() {
    let json = gltf(
        &[plain(8), plain(4), plain(2)],
        &[("rock", 0), ("rock_LOD1", 1), ("rock_LOD2", 2)],
    );
    let import = run(&json, &[]).unwrap();
    assert_eq!(import.prefab.entities.len(), 1, "level nodes are no parts");
    let paths: Vec<&str> = import.meshes.iter().map(|m| m.rel_path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "meshes/m0.mesh.yaml",
            "meshes/m0.lod1.mesh.yaml",
            "meshes/m0.lod2.mesh.yaml"
        ]
    );
    assert_eq!(
        import.meshes[0]
            .doc
            .lods
            .iter()
            .map(|l| l.screen_size)
            .collect::<Vec<_>>(),
        [0.5, 0.25]
    );
    assert_eq!(import.meshes[1].doc.indices.len(), 4 * 4 * 6);
}

#[test]
fn authored_thresholds_come_from_ratio_free_specs() {
    let json = gltf(&[plain(8), plain(4)], &[("rock_LOD0", 0), ("rock_LOD1", 1)]);
    let import = run(&json, &[spec(0.3, None)]).unwrap();
    assert_eq!(import.meshes[0].doc.lods[0].screen_size, 0.3);
    let errors = run(&json, &[spec(0.3, None), spec(0.1, None)]).expect_err("count differs");
    assert!(messages(&errors).contains("1 authored LOD levels but 2"));
}

#[test]
fn authored_chain_errors_are_readable() {
    let gap = gltf(&[plain(8), plain(4)], &[("rock", 0), ("rock_LOD2", 1)]);
    let errors = run(&gap, &[]).expect_err("a gap");
    assert!(
        messages(&errors).contains("no gap or repeat"),
        "{}",
        messages(&errors)
    );

    let orphan = gltf(&[plain(4)], &[("rock_LOD1", 0)]);
    let errors = run(&orphan, &[]).expect_err("no base");
    assert!(
        messages(&errors).contains("no node `rock`"),
        "{}",
        messages(&errors)
    );

    let mismatch = gltf(
        &[
            plain(8),
            Grid {
                n: 4,
                double_sided: true,
                surface: None,
            },
        ],
        &[("rock", 0), ("rock_LOD1", 1)],
    );
    let errors = run(&mismatch, &[]).expect_err("a draw-key mismatch");
    let text = messages(&errors);
    assert!(
        text.contains("L1396") && text.contains("double_sided"),
        "{text}"
    );

    let mixed = gltf(&[plain(8), plain(4)], &[("rock", 0), ("rock_LOD1", 1)]);
    let errors = run(&mixed, &[spec(0.3, Some(0.5))]).expect_err("two sources");
    assert!(
        messages(&errors).contains("one source") || messages(&errors).contains("also requested")
    );

    let too_far = gltf(&[plain(8), plain(4)], &[("rock", 0), ("rock_LOD4", 1)]);
    let errors = run(&too_far, &[]).expect_err("level 4");
    assert!(
        messages(&errors).contains("at most 3"),
        "{}",
        messages(&errors)
    );
}

#[test]
fn a_name_that_only_looks_like_a_level_is_an_ordinary_node() {
    let json = gltf(&[plain(4), plain(4)], &[("rock", 0), ("rock_LODge", 1)]);
    let import = run(&json, &[]).unwrap();
    assert_eq!(import.prefab.entities.len(), 2);
}

#[test]
fn a_generated_chain_carries_the_bases_tag_on_every_level() {
    let json = gltf(&[tagged(16, "rock")], &[("rock", 0)]);
    let specs = [spec(0.25, Some(0.5)), spec(0.1, Some(0.25))];
    let import = run(&json, &specs).unwrap();
    assert_eq!(import.meshes.len(), 3);
    for mesh in &import.meshes {
        let surfaces = mesh.doc.surfaces.as_ref().expect("every level is tagged");
        assert_eq!(surfaces.names, ["rock"]);
        assert_eq!(surfaces.runs, [[mesh.doc.triangle_count() as u32, 0]]);
    }
    let emit = || -> Vec<String> {
        run(&json, &specs)
            .unwrap()
            .meshes
            .iter()
            .map(|m| {
                format!(
                    "{}
{}",
                    m.rel_path,
                    ludion_scene::emit_mesh(&m.doc)
                )
            })
            .collect()
    };
    assert_eq!(emit(), emit());
}

#[test]
fn authored_levels_must_agree_with_the_base_on_the_surface() {
    let same = gltf(
        &[tagged(8, "rock"), tagged(4, "rock")],
        &[("rock", 0), ("rock_LOD1", 1)],
    );
    let import = run(&same, &[]).unwrap();
    assert!(import.meshes.iter().all(|m| m.doc.surfaces.is_some()));

    for (grids, shown) in [
        (
            [tagged(8, "rock"), tagged(4, "grass")],
            "[rock] against [grass]",
        ),
        ([tagged(8, "rock"), plain(4)], "[rock] against untagged"),
    ] {
        let json = gltf(&grids, &[("rock", 0), ("rock_LOD1", 1)]);
        let errors = run(&json, &[]).expect_err("a surface mismatch");
        let text = messages(&errors);
        assert!(
            text.contains("L1396") && text.contains(&format!("`surfaces`: {shown}")),
            "{text}"
        );
    }
}

/// An axis-aligned box as faceted triangles: four vertices and one normal per face.
fn push_box(
    positions: &mut Vec<f32>,
    normals: &mut Vec<f32>,
    indices: &mut Vec<u32>,
    min: [f32; 3],
    size: [f32; 3],
) {
    for axis in 0..3 {
        for side in 0..2 {
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let first = (positions.len() / 3) as u32;
            for (du, dv) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
                let mut p = min;
                p[axis] += size[axis] * side as f32;
                p[u] += size[u] * du;
                p[v] += size[v] * dv;
                positions.extend(p);
                let mut n = [0.0; 3];
                n[axis] = if side == 1 { 1.0 } else { -1.0 };
                normals.extend(n);
            }
            let order = if side == 1 {
                [0, 1, 2, 0, 2, 3]
            } else {
                [0, 2, 1, 0, 3, 2]
            };
            indices.extend(order.map(|corner| first + corner));
        }
    }
}

fn boxes_gltf(boxes: &[([f32; 3], [f32; 3])]) -> String {
    let (mut positions, mut normals, mut indices) = (Vec::new(), Vec::new(), Vec::new());
    for &(min, size) in boxes {
        push_box(&mut positions, &mut normals, &mut indices, min, size);
    }
    let bounds = |pick: fn(f32, f32) -> f32| -> [f32; 3] {
        std::array::from_fn(|axis| {
            positions
                .chunks(3)
                .map(|p| p[axis])
                .reduce(pick)
                .expect("a box has vertices")
        })
    };
    let (min, max) = (bounds(f32::min), bounds(f32::max));
    let mut buffer: Vec<u8> = positions.iter().flat_map(|v| v.to_le_bytes()).collect();
    let split = buffer.len();
    buffer.extend(normals.iter().flat_map(|v| v.to_le_bytes()));
    buffer.extend(indices.iter().flat_map(|v| v.to_le_bytes()));
    let vertices = positions.len() / 3;
    format!(
        r#"{{"asset":{{"version":"2.0"}},"nodes":[{{"name":"prop","mesh":0}}],"meshes":[{{"primitives":[{{"attributes":{{"POSITION":0,"NORMAL":1}},"indices":2}}]}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":{vertices},"type":"VEC3","min":{min:?},"max":{max:?}}},{{"bufferView":1,"componentType":5126,"count":{vertices},"type":"VEC3"}},{{"bufferView":2,"componentType":5125,"count":{count},"type":"SCALAR"}}],"bufferViews":[{{"buffer":0,"byteLength":{split}}},{{"buffer":0,"byteOffset":{split},"byteLength":{split}}},{{"buffer":0,"byteOffset":{at},"byteLength":{bytes}}}],"buffers":[{{"byteLength":{total},"uri":"data:application/octet-stream;base64,{data}"}}]}}"#,
        count = indices.len(),
        at = 2 * split,
        bytes = indices.len() * 4,
        total = buffer.len(),
        data = base64::encode(&buffer)
    )
}

fn assert_no_level_is_empty(boxes: &[([f32; 3], [f32; 3])]) {
    let json = boxes_gltf(boxes);
    let empty: Vec<f64> = [0.5, 0.25, 0.1, 0.05, 0.01]
        .into_iter()
        .filter(|&ratio| {
            let import = run(&json, &[spec(0.25, Some(ratio))]).expect("imports");
            import.meshes[1].doc.indices.is_empty()
        })
        .collect();
    assert!(empty.is_empty(), "empty levels at ratios {empty:?}");
}

#[test]
fn a_cubes_levels_are_never_empty() {
    assert_no_level_is_empty(&[([0.0; 3], [1.0; 3])]);
}

#[test]
fn a_plates_levels_are_never_empty() {
    assert_no_level_is_empty(&[([0.0; 3], [1.0, 0.05, 1.0])]);
}

#[test]
fn a_poles_levels_are_never_empty() {
    assert_no_level_is_empty(&[([0.0; 3], [0.05, 2.0, 0.05])]);
}

#[test]
fn a_four_bar_fences_levels_are_never_empty() {
    let bar = |x: f32| ([x, 0.0, 0.0], [0.05, 1.0, 0.05]);
    assert_no_level_is_empty(&[bar(0.0), bar(0.3), bar(0.6), bar(0.9)]);
}

fn refused_level(edit: impl FnOnce(&mut serde_json::Value), needle: &str) {
    let mut document: serde_json::Value = serde_json::from_str(&gltf(
        &[plain(8), plain(4)],
        &[("rock", 0), ("rock_LOD1", 1)],
    ))
    .unwrap();
    edit(&mut document);
    let text = match run(&document.to_string(), &[]) {
        Ok(import) => panic!("imported with {} meshes", import.meshes.len()),
        Err(errors) => messages(&errors),
    };
    assert!(text.contains("L1395") && text.contains(needle), "{text}");
}

#[test]
fn a_scaled_authored_level_is_refused() {
    refused_level(
        |d| d["nodes"][1]["scale"] = serde_json::json!([0.01, 0.01, 0.01]),
        "rock_LOD1",
    );
}

#[test]
fn a_rotated_authored_level_is_refused() {
    let half = std::f64::consts::FRAC_1_SQRT_2;
    refused_level(
        |d| d["nodes"][1]["rotation"] = serde_json::json!([0.0, half, 0.0, half]),
        "rock_LOD1",
    );
}

#[test]
fn an_authored_level_with_an_extra_primitive_is_refused() {
    refused_level(
        |d| {
            let primitive = d["meshes"][1]["primitives"][0].clone();
            d["meshes"][1]["primitives"]
                .as_array_mut()
                .unwrap()
                .push(primitive);
        },
        "primitive",
    );
}

#[test]
fn a_zero_scale_matrix_on_a_level_node_is_refused_as_such() {
    let mut document: serde_json::Value = serde_json::from_str(&gltf(
        &[plain(8), plain(4)],
        &[("rock", 0), ("rock_LOD1", 1)],
    ))
    .unwrap();
    document["nodes"][1]["matrix"] =
        serde_json::json!([0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
    let errors = run(&document.to_string(), &[]).expect_err("a zero scale is refused");
    let text = messages(&errors);
    assert!(
        text.contains("L1201") && text.contains("rock_LOD1") && text.contains("zero scale"),
        "{text}"
    );
}

#[test]
fn a_skinned_level_takes_its_scale_from_its_joints_not_the_base_node() {
    let mut document: serde_json::Value = serde_json::from_str(&gltf(
        &[plain(8), plain(4)],
        &[("rock", 0), ("rock_LOD1", 1)],
    ))
    .unwrap();
    // Every vertex fully on the one joint; both meshes read the same two views.
    let vertices = 9 * 9;
    let mut bytes = vec![0_u8; vertices * 4];
    for _ in 0..vertices {
        bytes.extend(
            [1.0_f32, 0.0, 0.0, 0.0]
                .iter()
                .flat_map(|w| w.to_le_bytes()),
        );
    }
    let buffer = document["buffers"].as_array().unwrap().len();
    let view = document["bufferViews"].as_array().unwrap().len();
    let accessor = document["accessors"].as_array().unwrap().len();
    let mut push = |key: &str, value: serde_json::Value| {
        document[key].as_array_mut().unwrap().push(value);
    };
    push(
        "buffers",
        serde_json::json!({"byteLength": bytes.len(),
            "uri": format!("data:application/octet-stream;base64,{}", base64::encode(&bytes))}),
    );
    push(
        "bufferViews",
        serde_json::json!({"buffer": buffer, "byteLength": vertices * 4}),
    );
    push(
        "bufferViews",
        serde_json::json!({"buffer": buffer, "byteOffset": vertices * 4, "byteLength": vertices * 16}),
    );
    for count in [81, 25] {
        push(
            "accessors",
            serde_json::json!({"bufferView": view, "componentType": 5121, "count": count, "type": "VEC4"}),
        );
        push(
            "accessors",
            serde_json::json!({"bufferView": view + 1, "componentType": 5126, "count": count, "type": "VEC4"}),
        );
    }
    // The level has a skin of its own, whose joint carries the level node's scale.
    push("nodes", serde_json::json!({"name": "bone"}));
    push(
        "nodes",
        serde_json::json!({"name": "bone", "scale": [2.0, 2.0, 2.0]}),
    );
    for mesh in 0..2 {
        let attributes = &mut document["meshes"][mesh]["primitives"][0]["attributes"];
        attributes["JOINTS_0"] = serde_json::json!(accessor + 2 * mesh);
        attributes["WEIGHTS_0"] = serde_json::json!(accessor + 2 * mesh + 1);
        document["nodes"][mesh]["skin"] = serde_json::json!(mesh);
    }
    document["skins"] = serde_json::json!([{"joints": [2]}, {"joints": [3]}]);
    document["nodes"][1]["scale"] = serde_json::json!([2.0, 2.0, 2.0]);

    let import = run(&document.to_string(), &[]).expect("the joints say the two agree");
    assert_eq!(import.meshes[0].doc.lods.len(), 1);
}

fn level_warnings(json: &str, lods: &[LodSpec]) -> Vec<String> {
    run(json, lods)
        .expect("imports")
        .warnings
        .iter()
        .filter(|d| d.code.as_str() == "L1247")
        .map(|d| d.message.clone())
        .collect()
}

#[test]
fn a_level_equal_to_the_one_before_is_l1247() {
    let json = gltf(&[plain(8)], &[("rock", 0)]);
    let warnings = level_warnings(&json, &[spec(0.5, Some(0.5)), spec(0.25, Some(0.5))]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("m0.lod2") && warnings[0].contains("same as the level before"),
        "{warnings:?}"
    );
}

#[test]
fn a_level_above_its_ratio_is_l1247() {
    let json = boxes_gltf(&[([0.0; 3], [1.0; 3])]);
    let warnings = level_warnings(&json, &[spec(0.5, Some(0.01))]);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("above its ratio"), "{warnings:?}");
}
