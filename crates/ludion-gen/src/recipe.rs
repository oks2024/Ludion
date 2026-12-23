//! Resolving a `kind: generation` recipe against the filesystem.
//!
//! [`ludion_scene`] owns the recipe's text and reads no file: `workflow` and every `images` entry
//! are checked for shape there, never for existence. This module is the caller that resolution is
//! the job of — every path is taken relative to the recipe document's own directory, the rule a
//! sculpt's `shape: voxel` part already follows, so a recipe folder moves as a unit. A recipe may
//! come from a stranger and its files are sent to a server, so each one must be a file of the
//! project once links are followed, and an image must open like a picture.

use std::io::Read;
use std::path::{Path, PathBuf};

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_scene::GenerationDocument;

use crate::workflow::{Graph, pointer_token};

/// The folder a project's generation recipes, workflows and run scratch live under. A recipe's
/// project root is the directory holding this one.
pub const GENERATION_DIR: &str = "generation";

/// A recipe read from disk with every path it names resolved.
#[derive(Clone, Debug)]
pub struct Resolved {
    /// The parsed, validated recipe.
    pub doc: GenerationDocument,
    /// The recipe file itself.
    pub recipe_path: PathBuf,
    /// A 16-hex content hash of the recipe file's bytes.
    pub recipe_hash: String,
    /// The workflow file the recipe names, resolved against the recipe's directory.
    pub workflow_path: PathBuf,
    /// [`Resolved::workflow_path`] with its links followed: the file to open, never to record.
    pub workflow_real_path: PathBuf,
    /// A 16-hex content hash of the workflow file's bytes — what makes a later edit to it
    /// detectable from an accepted asset's provenance.
    pub workflow_hash: String,
    /// The parsed API-format graph, before any override is applied.
    pub graph: Graph,
    /// Every `images:` entry, `(name, resolved path)`, sorted by name as the document holds them.
    pub images: Vec<(String, PathBuf)>,
    /// The file to open for each of [`Resolved::images`], in that order, links followed. Never
    /// recorded.
    pub image_real_paths: Vec<PathBuf>,
}

impl Resolved {
    /// The recipe's name: its `name:` key, or the file stem with the `.gen` half of `.gen.yaml`
    /// dropped, so `idol-portrait.gen.yaml` names its run folder `idol-portrait`. This is what the
    /// run folder is called.
    pub fn name(&self) -> String {
        self.doc.name.clone().unwrap_or_else(|| {
            self.recipe_path
                .file_stem()
                .map(|stem| {
                    let stem = stem.to_string_lossy();
                    stem.strip_suffix(".gen").unwrap_or(&stem).to_string()
                })
                .unwrap_or_else(|| "recipe".to_string())
        })
    }

    /// The project the recipe belongs to: [`project_root`] of the recipe file.
    pub fn project_root(&self) -> PathBuf {
        project_root(&self.recipe_path)
    }
}

/// Reads and resolves a recipe.
///
/// # Errors
/// Everything [`ludion_scene::check_generation`] reports (`L1161` structure, `L1162` data), plus
/// [`code::GENERATION_DATA`] at `/workflow` or `/images/<name>` for a path that does not resolve
/// or leaves the project, or an image that is not a picture, and
/// [`code::WORKFLOW_NOT_API`] when the workflow file is not an API-format graph.
pub fn resolve(recipe_path: &Path) -> Result<Resolved, Vec<Diagnostic>> {
    let source = read_to_string(recipe_path).map_err(|diagnostic| vec![diagnostic])?;
    let doc = ludion_scene::check_generation(&source)?;

    let root = project_root(recipe_path);
    let directory = recipe_path.parent().unwrap_or_else(|| Path::new("."));
    let workflow_path = normalize(&directory.join(&doc.workflow));
    if relative_to(&root, &workflow_path).is_none() {
        return Err(vec![workflow_outside_root(&doc.workflow)]);
    }
    let unreadable_workflow = |error: std::io::Error| {
        vec![
            unreadable(&workflow_path, &error)
                .with_path("/workflow")
                .with_help(format!(
                    "`workflow` is resolved against this document's directory (`{}`); commit the \
                     API-format graph there",
                    directory.display()
                )),
        ]
    };
    let workflow_real_path = real_path_within(&root, &workflow_path)
        .map_err(unreadable_workflow)?
        .ok_or_else(|| vec![workflow_outside_root(&doc.workflow)])?;
    let workflow_source =
        std::fs::read_to_string(&workflow_real_path).map_err(unreadable_workflow)?;

    let mut diagnostics = Vec::new();
    let mut images = Vec::new();
    let mut image_real_paths = Vec::new();
    for (name, relative) in &doc.images {
        let path = normalize(&directory.join(relative));
        match checked_image(&root, &path, name, relative) {
            Ok(real) => {
                images.push((name.clone(), path));
                image_real_paths.push(real);
            }
            Err(diagnostic) => {
                diagnostics.push(diagnostic.with_path(format!("/images/{}", pointer_token(name))))
            }
        }
    }
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }

    let graph = Graph::parse(&workflow_source, &workflow_path.display().to_string())
        .map_err(|diagnostic| vec![diagnostic])?;

    Ok(Resolved {
        recipe_hash: content_hash(source.as_bytes()),
        workflow_hash: content_hash(workflow_source.as_bytes()),
        doc,
        recipe_path: recipe_path.to_path_buf(),
        workflow_path,
        workflow_real_path,
        graph,
        images,
        image_real_paths,
    })
}

/// The file to upload for the `images:` entry `name: relative`, resolved to `path`.
fn checked_image(
    root: &Path,
    path: &Path,
    name: &str,
    relative: &str,
) -> Result<PathBuf, Diagnostic> {
    let refused = |problem: String| {
        Diagnostic::new(
            code::GENERATION_DATA,
            format!("the image `{name}` names `{relative}`, {problem}"),
        )
    };
    let outside = || {
        refused("which resolves outside the project root".to_string()).with_help(
            "an `images:` file is sent to the server, so it belongs under the project, links \
             included; `gen run --image <path>` takes any file",
        )
    };
    if relative_to(root, path).is_none() {
        return Err(outside());
    }
    if !path.is_file() {
        return Err(refused(format!(
            "and no file is there (resolved to `{}`)",
            path.display()
        ))
        .with_help(
            "an `images:` path is resolved against this document's directory, and the file must be \
             committed — a scratch candidate goes through `gen run --image <path>` instead",
        ));
    }
    let real = real_path_within(root, path)
        .map_err(|error| unreadable(path, &error))?
        .ok_or_else(outside)?;
    let mut header = Vec::new();
    std::fs::File::open(&real)
        .and_then(|file| file.take(18).read_to_end(&mut header))
        .map_err(|error| unreadable(path, &error))?;
    if !is_picture(&header) {
        return Err(refused("which is not a picture".to_string()).with_help(
            "an `images:` entry is a PNG, JPEG, WebP, GIF, BMP or TIFF file, read from its \
                 first bytes, not its extension",
        ));
    }
    Ok(real)
}

/// Whether `header`, a file's first 18 bytes, opens a PNG, JPEG, WebP, GIF, BMP or TIFF.
fn is_picture(header: &[u8]) -> bool {
    const MAGIC: [&[u8]; 6] = [
        b"\x89PNG\r\n\x1a\n",
        b"\xff\xd8\xff",
        b"GIF87a",
        b"GIF89a",
        b"II*\0",
        b"MM\0*",
    ];
    let webp = header.starts_with(b"RIFF") && header.get(8..12) == Some(b"WEBP");
    // `BM` alone opens plenty of text: require the reserved zeros and a known DIB header size too.
    let bmp = header.starts_with(b"BM")
        && header.get(6..10) == Some(&[0; 4])
        && header.get(14..18).is_some_and(|size| {
            [12, 40, 52, 56, 64, 108, 124]
                .iter()
                .any(|known: &u32| size == known.to_le_bytes())
        });
    webp || bmp || MAGIC.iter().any(|magic| header.starts_with(magic))
}

/// The real path of `path`, links followed, when it sits below `root`'s real path; `None` when it
/// does not. An empty `root` is the working directory. The result is for opening only: it is
/// absolute and machine-specific, so nothing records or prints it.
pub(crate) fn real_path_within(root: &Path, path: &Path) -> std::io::Result<Option<PathBuf>> {
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    let real = path.canonicalize()?;
    Ok(real.starts_with(root.canonicalize()?).then_some(real))
}

/// The project a recipe or run folder at `path` belongs to, walking up from it: the first folder
/// holding `ludion.toml`, or the parent of the first folder named `generation/`, whichever comes
/// first; `path`'s own directory with neither. Every path `run.json` records is relative to this,
/// and a recipe's files must sit below it. The root keeps `path`'s spelling where that reaches it
/// (`""` is the working directory) and is absolute otherwise, as for `idol.gen.yaml` run from
/// inside `generation/recipes`.
pub fn project_root(path: &Path) -> PathBuf {
    // Walked absolute only: a relative spelling stops short of the folders above the working
    // directory, and `..` does not climb.
    match root_above(&absolute(path)) {
        Some(root) => path
            .ancestors()
            .skip(1)
            .find(|spelled| absolute(spelled) == root)
            .map_or(root, Path::to_path_buf),
        None => path.parent().unwrap_or(Path::new(".")).to_path_buf(),
    }
}

fn root_above(path: &Path) -> Option<PathBuf> {
    path.ancestors().skip(1).find_map(|directory| {
        if directory.join("ludion.toml").is_file() {
            Some(directory.to_path_buf())
        } else if directory
            .file_name()
            .is_some_and(|name| name == GENERATION_DIR)
        {
            Some(directory.parent().unwrap_or(directory).to_path_buf())
        } else {
            None
        }
    })
}

/// `path` made absolute against the working directory and folded lexically; `""` reads as `.`.
/// Never `canonicalize`. The path as given when the working directory is unreadable.
fn absolute(path: &Path) -> PathBuf {
    let path = if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    };
    std::path::absolute(path).map_or_else(|_| path.to_path_buf(), |p| normalize(&p))
}

/// Folds `.` and `..` out of a path lexically, so a resolved path reads as one a human would write
/// — `generation/recipes/../workflows/x.json` becomes `generation/workflows/x.json`. Lexical rather
/// than `canonicalize`, which would make every recorded path absolute and machine-specific. Not
/// `ludion_core::paths::normalize`: this folds the OS components of an absolute path, keeping its
/// Windows prefix, root and native separators, which that text normalizer would respell.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                // Only a real directory name may be popped; a leading `..` has nothing above it.
                let pops = out
                    .file_name()
                    .is_some_and(|name| name != std::ffi::OsStr::new(".."));
                if pops {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `path` relative to `root` in forward-slash spelling — what `run.json` and a provenance block
/// record, so a report reads the same on both platforms. `None` when `path` is not under `root`, or
/// the remainder would climb out of it (`..`) or restart (a root or drive). Independent of how
/// either path is spelled (`.`, `./x`, relative or absolute).
pub fn relative_to(root: &Path, path: &Path) -> Option<String> {
    let relative = absolute(path)
        .strip_prefix(absolute(root))
        .ok()?
        .to_path_buf();
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) => parts.push(part.to_string_lossy().to_string()),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// The `L1162` for a `workflow` that resolves outside the project root: runs and accepted assets
/// record it project-relative, which a path above the root has no spelling for.
pub fn workflow_outside_root(workflow: &str) -> Diagnostic {
    Diagnostic::new(
        code::GENERATION_DATA,
        format!("the workflow `{workflow}` resolves outside the project root"),
    )
    .with_path("/workflow")
    .with_help(
        "runs and accepted assets record the workflow project-relative, so it belongs under the \
         project, e.g. `generation/workflows/`",
    )
}

/// A 16-hex content hash of some bytes — the one hash spelling this crate writes, shared with the
/// engine's asset hashing so a workflow file and a texture are hashed the same way.
pub fn content_hash(bytes: &[u8]) -> String {
    format!("{:016x}", ludion_assets::content_hash(bytes))
}

fn read_to_string(path: &Path) -> Result<String, Diagnostic> {
    std::fs::read_to_string(path).map_err(|error| unreadable(path, &error))
}

fn unreadable(path: &Path, error: &std::io::Error) -> Diagnostic {
    Diagnostic::new(
        code::GENERATION_DATA,
        format!("could not read `{}`: {error}", path.display()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_project_root_is_the_nearest_manifest_or_generation_folder() {
        let base = std::env::temp_dir().join(format!("ludion-gen-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let project = base.join("generation/proj");
        std::fs::create_dir_all(&project).expect("the project");
        let root_of = |recipe: &str| project_root(&project.join(recipe));

        // No manifest: the outer `generation` folder is all there is to go by.
        assert_eq!(root_of("art/x.gen.yaml"), base);
        assert_eq!(root_of("generation/recipes/x.gen.yaml"), project);

        std::fs::write(project.join("ludion.toml"), "").expect("the manifest");
        assert_eq!(root_of("art/x.gen.yaml"), project);
        assert_eq!(root_of("x.gen.yaml"), project);
        assert_eq!(root_of("generation/recipes/x.gen.yaml"), project);
        std::fs::remove_dir_all(&base).expect("the scratch folder");
    }

    #[test]
    fn pictures_are_told_by_their_first_bytes() {
        let bmp = b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0";
        for header in [
            &b"\x89PNG\r\n\x1a\n"[..],
            b"\xff\xd8\xff\xe0",
            b"RIFF\x1a\0\0\0WEBPVP8 ",
            b"GIF89a",
            b"II*\0",
            b"MM\0*",
            bmp,
        ] {
            assert!(is_picture(header), "{header:?}");
        }
        for header in [
            &b""[..],
            b"BMW_KEY=0123456789",
            b"RIFF\x1a\0\0\0WAVEfmt ",
            b"api_key = 1",
        ] {
            assert!(!is_picture(header), "{header:?}");
        }
    }

    #[test]
    fn relative_to_is_none_outside_the_root_or_above_it() {
        let root = Path::new("/work/proj");
        assert_eq!(
            relative_to(root, Path::new("/work/proj/generation/a.json")).as_deref(),
            Some("generation/a.json")
        );
        assert_eq!(relative_to(root, Path::new("/elsewhere/a.json")), None);
        assert_eq!(relative_to(root, Path::new("/work/proj/../x")), None);
        assert_eq!(relative_to(Path::new("a"), Path::new("a/../x")), None);
    }

    #[test]
    fn relative_to_is_spelling_independent() {
        for root in [".", ""] {
            assert_eq!(
                relative_to(Path::new(root), Path::new("generation/w.json")).as_deref(),
                Some("generation/w.json")
            );
        }
        assert_eq!(
            relative_to(Path::new("."), Path::new("./generation/w.json")).as_deref(),
            Some("generation/w.json")
        );
    }
}
