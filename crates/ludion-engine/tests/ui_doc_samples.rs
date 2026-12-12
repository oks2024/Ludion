//! Every `yaml` sample in the doc comments of the UI component files loads as scene text.

use std::path::Path;

use ludion_core::codes::code;
use ludion_core::diagnostics::{Diagnostic, Severity};

/// The `yaml` blocks of the doc comments of `source`, each with the line its fence opens on.
fn samples(source: &str) -> Vec<(usize, Vec<&str>)> {
    let mut out = Vec::new();
    let mut open: Option<(usize, Vec<&str>)> = None;
    for (index, line) in source.lines().enumerate() {
        let line = line.trim_start();
        let Some(text) = line
            .strip_prefix("///")
            .or_else(|| line.strip_prefix("//!"))
        else {
            continue;
        };
        let text = text.strip_prefix(' ').unwrap_or(text);
        match &mut open {
            Some(_) if text == "```" => out.extend(open.take()),
            Some((_, block)) => block.push(text),
            None if text == "```yaml" => open = Some((index + 1, Vec::new())),
            None => {}
        }
    }
    assert!(open.is_none(), "an unclosed yaml fence");
    out
}

/// A one-entity scene holding `block`: a `components:` map, or a bare component map.
fn scene(block: &[&str]) -> String {
    let mut out = String::from("format: 1\nentities:\n");
    let lines: Vec<String> = if block.first() == Some(&"components:") {
        block.iter().map(|line| line.to_string()).collect()
    } else {
        std::iter::once("components:".to_string())
            .chain(block.iter().map(|line| format!("  {line}")))
            .collect()
    };
    for (index, line) in lines.iter().enumerate() {
        out.push_str(if index == 0 { "  - " } else { "    " });
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The errors of `text`. A reference out of range (`L1017`) is left out: a sample is one entity, and a reference in it names a
/// neighbour (a group, a target) that its scene would hold.
fn errors(text: &str) -> Vec<Diagnostic> {
    let scene = match ludion_scene::parse(text) {
        Ok(scene) => scene,
        Err(diagnostics) => return diagnostics,
    };
    let mut all = ludion_scene::validate(&scene, &ludion_engine::builtin_registry());
    all.retain(|d| {
        d.code != code::SCENE_INVALID_ENTITY_REF || !d.message.contains("is out of range")
    });
    if all.is_empty() {
        all = ludion_engine::scene_engine_diagnostics(Path::new("."), &scene);
    }
    all.retain(|d| d.severity == Severity::Error);
    all
}

#[test]
fn every_ui_doc_sample_loads_in_a_scene() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ludion-components/src");
    let mut files: Vec<String> = std::fs::read_dir(&folder)
        .expect("the components source folder")
        .map(|entry| entry.expect("a folder entry").file_name())
        .filter_map(|name| name.into_string().ok())
        .filter(|name| name.starts_with("ui") && name.ends_with(".rs"))
        .collect();
    files.sort();

    let mut checked = 0;
    let mut failures = Vec::new();
    for file in &files {
        let source = std::fs::read_to_string(folder.join(file)).expect("a source file");
        for (line, block) in samples(&source) {
            checked += 1;
            for diagnostic in errors(&scene(&block)) {
                failures.push(format!(
                    "{file}:{line}: {} at {}: {}",
                    diagnostic.code.as_str(),
                    diagnostic.path.as_deref().unwrap_or("-"),
                    diagnostic.message
                ));
            }
        }
    }
    assert!(checked > 0, "no yaml sample found in {files:?}");
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
