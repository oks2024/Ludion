//! What an export ships, listed from the project before anything is written: each file to open and
//! its path below `content/`.
//!
//! A link is followed only to something inside the project, and never to a folder that holds a
//! folder the walk is already in, so the walk ends.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ludion_core::codes::code::SCENE_IO;
use ludion_core::diagnostics::Diagnostic;

use super::export_failed;

/// One file of the export.
pub(super) struct ContentFile {
    /// The file to open.
    pub source: PathBuf,
    /// Its path below `content/`.
    pub dest: PathBuf,
}

/// The export's content, keyed by the `/`-separated path below `content/`.
#[derive(Default)]
pub(super) struct Content {
    pub files: BTreeMap<String, ContentFile>,
    pub dirs: BTreeSet<PathBuf>,
}

impl Content {
    pub fn add(&mut self, source: PathBuf, dest: PathBuf) {
        let key = ludion_core::paths::slash(&dest);
        self.files.insert(key, ContentFile { source, dest });
    }
}

/// Walks the project's folders into a [`Content`], collecting every link it will not follow.
pub(super) struct Walk<'a> {
    project: &'a Path,
    content: Content,
    refused: Vec<String>,
    /// The real paths of the folders being walked, outermost first.
    stack: Vec<PathBuf>,
}

impl<'a> Walk<'a> {
    pub fn new(project: &'a Path) -> Self {
        Self {
            project,
            content: Content::default(),
            refused: Vec::new(),
            stack: Vec::new(),
        }
    }

    /// Lists the folder at the project-relative `rel`, leaving out dot entries and a folder named
    /// `leave_out` directly under it.
    pub fn tree(&mut self, rel: &Path, leave_out: Option<&str>) -> Result<(), Diagnostic> {
        self.stack = vec![real(self.project)?];
        let mut shown = PathBuf::new();
        for part in rel.components() {
            shown.push(part);
            let path = self.project.join(&shown);
            let entry = std::fs::symlink_metadata(&path).map_err(|err| unreadable(&path, &err))?;
            let next = if entry.is_symlink() {
                match self.follow(&path, &shown)? {
                    Some(target) => target,
                    None => return Ok(()),
                }
            } else {
                real(&path)?
            };
            self.stack.push(next);
        }
        let dir = self.stack.last().expect("holds the project").clone();
        self.content.dirs.insert(shown.clone());
        self.dir(&dir, &shown, leave_out)
    }

    /// Lists the one file at the project-relative `rel`.
    pub fn file(&mut self, rel: &str) -> Result<(), Diagnostic> {
        self.stack = vec![real(self.project)?];
        let path = self.project.join(rel);
        let entry = std::fs::symlink_metadata(&path).map_err(|err| unreadable(&path, &err))?;
        let source = if entry.is_symlink() {
            self.follow(&path, Path::new(rel))?
        } else {
            Some(path)
        };
        if let Some(source) = source {
            self.content.add(source, PathBuf::from(rel));
        }
        Ok(())
    }

    /// The listing, or one diagnostic naming every refused link.
    pub fn finish(self) -> Result<Content, Diagnostic> {
        if self.refused.is_empty() {
            return Ok(self.content);
        }
        Err(export_failed(
            format!(
                "the export will not follow these links:\n  {}",
                self.refused.join("\n  ")
            ),
            "replace each link with a copy of what it leads to inside the project, or remove it",
        ))
    }

    fn dir(&mut self, dir: &Path, shown: &Path, leave_out: Option<&str>) -> Result<(), Diagnostic> {
        let mut entries = std::fs::read_dir(dir)
            .and_then(Iterator::collect::<std::io::Result<Vec<_>>>)
            .map_err(|err| unreadable(&self.project.join(shown), &err))?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let (path, shown) = (entry.path(), shown.join(&name));
            let kind = entry.file_type().map_err(|err| unreadable(&path, &err))?;
            // A folder left out is never followed: it may be a link to anywhere.
            let left_out = leave_out.is_some_and(|left| name.eq_ignore_ascii_case(left));
            if left_out && !path.is_file() {
                continue;
            }
            let (source, is_dir) = if kind.is_symlink() {
                let Some(target) = self.follow(&path, &shown)? else {
                    continue;
                };
                let is_dir = target.is_dir();
                (target, is_dir)
            } else {
                (path, kind.is_dir())
            };
            if !is_dir {
                self.content.add(source, shown);
            } else {
                self.content.dirs.insert(shown.clone());
                self.stack.push(source.clone());
                self.dir(&source, &shown, None)?;
                self.stack.pop();
            }
        }
        Ok(())
    }

    /// Where the link at `path` leads, or `None` after recording why it is not followed.
    fn follow(&mut self, path: &Path, shown: &Path) -> Result<Option<PathBuf>, Diagnostic> {
        let shown = ludion_core::paths::slash(shown);
        let target = ludion_assets::real_path_within(self.project, path)
            .map_err(|err| unreadable(path, &err))?;
        let why = match target {
            None => "leads outside the project, or to nothing",
            Some(target)
                if target.is_dir() && self.stack.iter().any(|held| held.starts_with(&target)) =>
            {
                "leads back to a folder that holds it, so copying it would never end"
            }
            Some(target) => return Ok(Some(target)),
        };
        self.refused.push(format!("`{shown}` {why}"));
        Ok(None)
    }
}

fn real(path: &Path) -> Result<PathBuf, Diagnostic> {
    path.canonicalize().map_err(|err| unreadable(path, &err))
}

fn unreadable(path: &Path, err: &std::io::Error) -> Diagnostic {
    Diagnostic::new(
        SCENE_IO,
        format!("could not read `{}`: {err}", path.display()),
    )
    .with_help("check the folder's permissions")
}
