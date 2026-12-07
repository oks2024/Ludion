//! The files a terrain document references.

use crate::document::{HeightStep, Mask, TerrainDocument};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::paths::{climbing_refusal, normalize};

/// One file reference: where it sits in the document and the path as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRef<'a> {
    /// The JSON Pointer of the field holding the path.
    pub pointer: String,
    /// The path as written, relative to the content root.
    pub path: &'a str,
}

fn mask_files<'a>(mask: &'a Mask, pointer: &str, out: &mut Vec<FileRef<'a>>) {
    if let Some(path) = &mask.image {
        out.push(FileRef {
            pointer: format!("{pointer}/image"),
            path,
        });
    }
}

impl TerrainDocument {
    /// Every referenced file in document order: height steps (an image step's `file`, then its
    /// mask's image), layer material textures, rules and weights, scatter rules and meshes.
    pub fn files(&self) -> Vec<FileRef<'_>> {
        let mut out = Vec::new();
        for (i, step) in self.heights.iter().enumerate() {
            if let HeightStep::Image(s) = step {
                out.push(FileRef {
                    pointer: format!("/heights/{i}/file"),
                    path: &s.file,
                });
            }
            if let Some(mask) = step.mask() {
                mask_files(mask, &format!("/heights/{i}/mask"), &mut out);
            }
        }
        for (i, layer) in self.layers.iter().enumerate() {
            for (field, texture) in layer.material.textures() {
                if let Some(t) = texture {
                    out.push(FileRef {
                        pointer: format!("/layers/{i}/material/{field}/path"),
                        path: &t.path,
                    });
                }
            }
            if let Some(mask) = &layer.rule {
                mask_files(mask, &format!("/layers/{i}/rule"), &mut out);
            }
            if let Some(path) = &layer.weight {
                out.push(FileRef {
                    pointer: format!("/layers/{i}/weight"),
                    path,
                });
            }
        }
        for (i, layer) in self.scatter.iter().enumerate() {
            if let Some(mask) = &layer.rule {
                mask_files(mask, &format!("/scatter/{i}/rule"), &mut out);
            }
            for (k, kind) in layer.kinds.iter().enumerate() {
                out.push(FileRef {
                    pointer: format!("/scatter/{i}/kinds/{k}/mesh"),
                    path: &kind.mesh,
                });
            }
        }
        out
    }
}

/// Checks every referenced file: its spelling first, then `exists`, which is given the path with its
/// `name/..` segments folded.
///
/// A path may start with at most `climb` `..` segments: how far the recipe's directory sits below
/// the project root.
///
/// # Errors
/// One `L1778` per badly spelled or missing file.
pub fn check_files(
    doc: &TerrainDocument,
    climb: usize,
    exists: &dyn Fn(&str) -> bool,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for file in doc.files() {
        if let Some(refusal) = climbing_refusal(file.path, climb) {
            out.push(
                Diagnostic::new(
                    code::TERRAIN_FILE,
                    format!("the path `{}` {}", file.path, refusal.describe()),
                )
                .with_path(file.pointer)
                .with_help("write a content-root-relative path such as `terrain/heights.png`"),
            );
        } else if !exists(&normalize(file.path)) {
            out.push(
                Diagnostic::new(
                    code::TERRAIN_FILE,
                    format!("the file `{}` does not exist", file.path),
                )
                .with_path(file.pointer)
                .with_help("create the file or correct the path"),
            );
        }
    }
    out
}
