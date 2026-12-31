//! The font library: the content root's `fonts.yaml` (`kind: fonts`) resolved into loaded faces
//! (`Plan/font-assets.md` decisions 5, 8 and 10).
//!
//! [`FontLibrary::face`] maps a component's optional `font` name and the active locale to a
//! [`FontFace`]: `None` is the table's reserved `default` entry, an unknown or failed name falls
//! back to that entry too, and a `locales:` override replaces a name for one locale.
//! Without a loadable `default` the answer is the embedded 8×8 face. The whole table loads when the library is built — extract holds only `&World`,
//! and a table is a handful of small documents — so lookups never touch the disk. Like the other
//! libraries it is never hashed or snapshotted; faults are kept for `report_font_faults`, which
//! raises each once per session.

use std::sync::Arc;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_font::FontFace;
use ludion_scene::FontsDocument;

use crate::components::{Text, UiList, UiRadial, UiText};

/// The table's file name at the content root.
pub(crate) const FONTS_FILE: &str = "fonts.yaml";
/// The reserved table name for text that names no face.
const DEFAULT_NAME: &str = "default";

/// Whether a content root has a font table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TableState {
    Absent,
    Faulted,
    Loaded,
}

/// A face with the root-relative paths of its document and atlas image.
#[derive(Debug)]
struct Loaded {
    face: FontFace,
    doc_path: String,
    image_path: String,
}

/// A base name's chain under one locale: the primary face with its fallbacks attached, and the
/// root-relative `(document, image)` paths of every chain face, index-aligned with `face.chain()`.
#[derive(Debug)]
struct Chained {
    face: FontFace,
    paths: Vec<(String, String)>,
}

#[derive(Debug, Default)]
struct Inner {
    /// `None` when the root has no `fonts.yaml` — not a fault.
    table: Option<FontsDocument>,
    /// One entry per distinct path, sorted by path.
    faces: Vec<(String, Result<Loaded, Diagnostic>)>,
    /// A fault in the table itself.
    table_fault: Option<Diagnostic>,
    /// One entry per base name that has a `fallback` and per locale (`None` for the base table),
    /// sorted by `(locale, name)`.
    chains: Vec<((Option<String>, String), Chained)>,
    /// The content hash of the `fonts.yaml` this was built from; `None` when it was absent or
    /// unreadable.
    table_hash: Option<u64>,
    /// The content hash of each face document read, by path (`None` on a read error).
    face_hashes: Vec<(String, Option<u64>)>,
}

/// The loaded font table of a content root. Cloning is cheap, so a game system can clone it out of
/// the world before a query.
#[derive(Clone, Debug, Default)]
pub struct FontLibrary {
    inner: Arc<Inner>,
}

impl FontLibrary {
    /// Loads `fonts.yaml` and every face it lists under `root`. Never fails: a missing table is the
    /// empty library, and a bad table or face is kept as a fault with the embedded fallback.
    pub fn load(root: ludion_assets::AssetRoot<'_>) -> FontLibrary {
        let mut inner = Inner::default();
        let table_path = root.dir().join(FONTS_FILE);
        if !table_path.is_file() {
            return FontLibrary {
                inner: Arc::new(inner),
            };
        }
        let source = match ludion_assets::read(root.dir(), &table_path).map(|bytes| {
            inner.table_hash = Some(ludion_assets::content_hash(&bytes));
            String::from_utf8(bytes).map_err(std::io::Error::other)
        }) {
            Ok(Ok(source)) => source,
            Ok(Err(error)) | Err(error) => {
                let mut refused = fault(FONTS_FILE, &format!("cannot read: {error}"), Vec::new());
                let help = ludion_assets::link_help(&error, "");
                if !help.is_empty() {
                    refused = refused.with_help(help);
                }
                inner.table_fault = Some(refused);
                return FontLibrary {
                    inner: Arc::new(inner),
                };
            }
        };
        match ludion_scene::check_fonts(&source) {
            Ok(table) => {
                let mut paths: Vec<&str> = table
                    .fonts
                    .iter()
                    .chain(table.locales.iter().flat_map(|(_, faces)| faces))
                    .map(|(_, p)| p.as_str())
                    .collect();
                paths.sort_unstable();
                paths.dedup();
                for path in paths {
                    let (face, hash) = load_face(root, path);
                    inner.faces.push((path.to_string(), face));
                    inner.face_hashes.push((path.to_string(), hash));
                }
                inner.chains = build_chains(&table, &inner.faces);
                inner.table = Some(table);
            }
            Err(diagnostics) => {
                let mut first = diagnostics
                    .into_iter()
                    .next()
                    .expect("a failed check reports");
                first.message = format!("{FONTS_FILE}: {}", first.message);
                inner.table_fault = Some(first);
            }
        }
        FontLibrary {
            inner: Arc::new(inner),
        }
    }

    /// Whether the sources this library was built from are byte-identical under `root` now: the
    /// table and every face document it read. Re-reads and hashes; parses nothing.
    pub(crate) fn is_current(&self, root: ludion_assets::AssetRoot<'_>) -> bool {
        let table_path = root.dir().join(FONTS_FILE);
        let table_now = if table_path.is_file() {
            ludion_assets::read(root.dir(), &table_path)
                .ok()
                .map(|bytes| ludion_assets::content_hash(&bytes))
        } else {
            None
        };
        table_now == self.inner.table_hash
            && self.inner.face_hashes.iter().all(|(path, hash)| {
                ludion_assets::load_bytes(root, path)
                    .ok()
                    .map(|asset| asset.hash)
                    == *hash
            })
    }

    /// Whether both handles are the same load.
    #[cfg(test)]
    pub(crate) fn same_load(&self, other: &FontLibrary) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// The face for `name` under `locale`; `None` is the table's `default` entry. Resolution order:
    /// the locale's override of `name`, the base `name`, the locale's override of `default`, the
    /// base `default`, then the embedded face. A face that failed to load counts as absent at each
    /// stage.
    ///
    /// ```
    /// use ludion_engine::FontLibrary;
    ///
    /// let library = FontLibrary::default();
    /// // With no table every name and locale resolves to the embedded face.
    /// let face = library.face(Some("body"), Some("fr"));
    /// assert!(std::ptr::eq(face, library.face(None, None)));
    /// ```
    pub fn face(&self, name: Option<&str>, locale: Option<&str>) -> &FontFace {
        self.table_face(name, locale)
            .unwrap_or_else(|| FontFace::embedded())
    }

    /// The loaded table face `name` resolves to under `locale`, `None` where
    /// [`face`](FontLibrary::face) would fall back to the embedded one.
    ///
    /// A name with a `fallback` chain answers the primary face with its fallbacks attached.
    pub(crate) fn table_face(&self, name: Option<&str>, locale: Option<&str>) -> Option<&FontFace> {
        let (used, loaded) = self.resolved_entry(name, locale)?;
        Some(
            self.chain_of(used, locale)
                .map_or(&loaded.face, |chained| &chained.face),
        )
    }

    /// The root-relative paths of the document and atlas image `name` resolves to under `locale`.
    pub(crate) fn paths(&self, name: Option<&str>, locale: Option<&str>) -> Option<(&str, &str)> {
        self.resolved(name, locale)
            .map(|loaded| (loaded.doc_path.as_str(), loaded.image_path.as_str()))
    }

    /// The `(document, image)` paths of every face `name` draws with under `locale`, index-aligned
    /// with `face(name, locale).chain()`; empty where [`face`](FontLibrary::face) is the embedded one.
    pub(crate) fn chain_paths(
        &self,
        name: Option<&str>,
        locale: Option<&str>,
    ) -> Vec<(&str, &str)> {
        let Some((used, loaded)) = self.resolved_entry(name, locale) else {
            return Vec::new();
        };
        match self.chain_of(used, locale) {
            Some(chained) => chained
                .paths
                .iter()
                .map(|(d, i)| (d.as_str(), i.as_str()))
                .collect(),
            None => vec![(loaded.doc_path.as_str(), loaded.image_path.as_str())],
        }
    }

    /// The chain built for the base name `used` (`None` is `default`) under `locale`; a locale the
    /// table does not list uses the base table's.
    fn chain_of(&self, used: Option<&str>, locale: Option<&str>) -> Option<&Chained> {
        if self.inner.chains.is_empty() {
            return None;
        }
        let table = self.inner.table.as_ref()?;
        let tag = locale.filter(|l| table.locales.iter().any(|(t, _)| t == l));
        let key = (tag, used.unwrap_or(DEFAULT_NAME));
        let i = self
            .inner
            .chains
            .binary_search_by(|((l, n), _)| (l.as_deref(), n.as_str()).cmp(&key))
            .ok()?;
        Some(&self.inner.chains[i].1)
    }

    /// Whether any locale overrides a face, so a lookup needs the active locale at all.
    pub fn has_locale_overrides(&self) -> bool {
        self.inner
            .table
            .as_ref()
            .is_some_and(|table| table.locales.iter().any(|(_, faces)| !faces.is_empty()))
    }

    /// Whether the content root has no table, a malformed one, or a usable one.
    pub(crate) fn table_state(&self) -> TableState {
        if self.inner.table_fault.is_some() {
            TableState::Faulted
        } else if self.inner.table.is_some() {
            TableState::Loaded
        } else {
            TableState::Absent
        }
    }

    /// What `name` resolves to under `locale`: the locale's override, the base entry, then the same
    /// two for `default`, else `None` (the embedded face).
    fn resolved(&self, name: Option<&str>, locale: Option<&str>) -> Option<&Loaded> {
        self.resolved_entry(name, locale).map(|(_, loaded)| loaded)
    }

    /// [`resolved`](FontLibrary::resolved) with the base name that answered (`None` is `default`).
    fn resolved_entry<'n>(
        &self,
        name: Option<&'n str>,
        locale: Option<&str>,
    ) -> Option<(Option<&'n str>, &Loaded)> {
        let over = |n: Option<&str>| locale.and_then(|l| self.overridden(l, n));
        over(name)
            .or_else(|| self.loaded(name))
            .map(|loaded| (name, loaded))
            .or_else(|| {
                over(None)
                    .or_else(|| self.loaded(None))
                    .map(|loaded| (None, loaded))
            })
    }

    /// Whether `key` (a normalized content-root-relative path) is the table or one of its faces,
    /// loaded or not.
    pub(crate) fn holds(&self, key: &str) -> bool {
        key == FONTS_FILE
            || self
                .inner
                .faces
                .binary_search_by(|(p, _)| p.as_str().cmp(key))
                .is_ok()
    }

    fn loaded(&self, name: Option<&str>) -> Option<&Loaded> {
        let table = self.inner.table.as_ref()?;
        let name = name.unwrap_or(DEFAULT_NAME);
        let i = table
            .fonts
            .binary_search_by(|(n, _)| n.as_str().cmp(name))
            .ok()?;
        self.at_path(table.fonts[i].1.as_str())
    }

    fn overridden(&self, locale: &str, name: Option<&str>) -> Option<&Loaded> {
        let table = self.inner.table.as_ref()?;
        let name = name.unwrap_or(DEFAULT_NAME);
        let (_, faces) = table.locales.iter().find(|(tag, _)| tag == locale)?;
        let i = faces.binary_search_by(|(n, _)| n.as_str().cmp(name)).ok()?;
        self.at_path(faces[i].1.as_str())
    }

    fn at_path(&self, path: &str) -> Option<&Loaded> {
        let j = self
            .inner
            .faces
            .binary_search_by(|(p, _)| p.as_str().cmp(path))
            .ok()?;
        self.inner.faces[j].1.as_ref().ok()
    }

    /// Whether the table defines `name`, whether or not its face loaded.
    pub fn contains(&self, name: &str) -> bool {
        self.inner.table.as_ref().is_some_and(|table| {
            table
                .fonts
                .binary_search_by(|(n, _)| n.as_str().cmp(name))
                .is_ok()
        })
    }

    /// The table's names, sorted.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.inner
            .table
            .iter()
            .flat_map(|table| table.fonts.iter().map(|(name, _)| name.as_str()))
    }

    /// Every load fault, keyed by the path that failed.
    pub(crate) fn faults(&self) -> impl Iterator<Item = (&str, &Diagnostic)> {
        let table = self.inner.table_fault.iter().map(|d| (FONTS_FILE, d));
        let faces = self
            .inner
            .faces
            .iter()
            .filter_map(|(path, loaded)| loaded.as_ref().err().map(|d| (path.as_str(), d)));
        table.chain(faces)
    }
}

/// The chain of every base name with a `fallback`, for the base table and each `locales:` tag.
fn build_chains(
    table: &FontsDocument,
    faces: &[(String, Result<Loaded, Diagnostic>)],
) -> Vec<((Option<String>, String), Chained)> {
    let at_path = |path: &str| {
        faces
            .binary_search_by(|(p, _)| p.as_str().cmp(path))
            .ok()
            .and_then(|j| faces[j].1.as_ref().ok())
    };
    // The face `name` is under `tag`: the locale's override, else the base entry.
    let face_of = |tag: Option<&str>, name: &str| -> Option<&Loaded> {
        let over = tag.and_then(|tag| {
            let (_, overrides) = table.locales.iter().find(|(t, _)| t == tag)?;
            let i = overrides
                .binary_search_by(|(n, _)| n.as_str().cmp(name))
                .ok()?;
            at_path(&overrides[i].1)
        });
        over.or_else(|| {
            let i = table
                .fonts
                .binary_search_by(|(n, _)| n.as_str().cmp(name))
                .ok()?;
            at_path(&table.fonts[i].1)
        })
    };
    fn flatten<'t>(table: &'t FontsDocument, name: &str, out: &mut Vec<&'t str>) {
        if let Some((_, list)) = table.fallbacks.iter().find(|(n, _)| n == name) {
            for target in list {
                out.push(target);
                flatten(table, target, out);
            }
        }
    }
    let tags = std::iter::once(None).chain(table.locales.iter().map(|(t, _)| Some(t.as_str())));
    let mut chains = Vec::new();
    for tag in tags {
        for (name, _) in &table.fallbacks {
            let Some(primary) = face_of(tag, name) else {
                continue;
            };
            let mut names = Vec::new();
            flatten(table, name, &mut names);
            let mut paths = vec![(primary.doc_path.clone(), primary.image_path.clone())];
            let mut fallbacks = Vec::new();
            for target in names {
                let Some(loaded) = face_of(tag, target) else {
                    continue;
                };
                if paths.iter().any(|(d, _)| *d == loaded.doc_path) {
                    continue;
                }
                paths.push((loaded.doc_path.clone(), loaded.image_path.clone()));
                fallbacks.push(loaded.face.clone());
            }
            if fallbacks.is_empty() {
                continue;
            }
            chains.push((
                (tag.map(str::to_string), name.clone()),
                Chained {
                    face: primary.face.clone().with_fallbacks(fallbacks),
                    paths,
                },
            ));
        }
    }
    chains.sort_by(|a, b| a.0.cmp(&b.0));
    chains
}

/// An `L1255` for `file`. A document that fails its checks keeps the first diagnostic's message
/// and JSON Pointer, and the rest as `related`; an unreadable file has no pointer.
fn fault(file: &str, why: &str, checked: Vec<Diagnostic>) -> Diagnostic {
    let mut checked = checked.into_iter();
    let first = checked.next();
    let why = first.as_ref().map_or(why, |d| d.message.as_str());
    let mut diagnostic = Diagnostic::new(
        code::FONT_LOAD,
        format!(
            "the font `{file}` cannot load: {why}; text using it is drawn with the default face"
        ),
    )
    .with_help(
        "check the path in `fonts.yaml`, or regenerate the face with `ludion generate-atlas`",
    );
    if let Some(pointer) = first.and_then(|d| d.path) {
        diagnostic = diagnostic.with_path(pointer);
    }
    for rest in checked {
        diagnostic = diagnostic.with_related(rest);
    }
    diagnostic
}

/// The face at `path` and the content hash of its document (`None` when it could not be read).
fn load_face(
    root: ludion_assets::AssetRoot<'_>,
    path: &str,
) -> (Result<Loaded, Diagnostic>, Option<u64>) {
    let asset = match ludion_assets::load_bytes(root, path) {
        Ok(asset) => asset,
        Err(d) => return (Err(fault(path, &d.message, Vec::new())), None),
    };
    let hash = Some(asset.hash);
    let parsed = String::from_utf8(asset.bytes)
        .map_err(|error| fault(path, &format!("cannot read: {error}"), Vec::new()))
        .and_then(|source| {
            let doc = ludion_scene::check_font(&source).map_err(|d| fault(path, "", d))?;
            let image_path = ludion_core::paths::sibling(path, &doc.image);
            let face = FontFace::new(doc).map_err(|d| fault(path, "", d))?;
            Ok(Loaded {
                face,
                doc_path: path.to_string(),
                image_path,
            })
        });
    (parsed, hash)
}

/// Reports each library fault (`L1255`, or `L1253` for a malformed table) and each `font` name a component uses that the table lacks
/// (`L1254`), once per path or name through the diagnostics latch.
pub(crate) fn report_font_faults(world: &mut ludion_ecs::World) {
    let Some(library) = world.resource::<FontLibrary>().cloned() else {
        return;
    };
    for (path, diagnostic) in library.faults() {
        if crate::diagnostics::is_latched(world, diagnostic.code, path) {
            continue;
        }
        crate::diagnostics::report_full(world, path, diagnostic.clone());
    }
    let unknown = |name: &&String| !library.contains(name);
    let mut names: Vec<String> = Vec::new();
    names.extend(
        world
            .query_ids::<(&Text,)>()
            .filter_map(|(_, (c,))| c.font.as_ref().filter(unknown).cloned()),
    );
    names.extend(
        world
            .query_ids::<(&UiText,)>()
            .filter_map(|(_, (c,))| c.font.as_ref().filter(unknown).cloned()),
    );
    names.extend(
        world
            .query_ids::<(&UiList,)>()
            .filter_map(|(_, (c,))| c.font.as_ref().filter(unknown).cloned()),
    );
    names.extend(
        world
            .query_ids::<(&UiRadial,)>()
            .filter_map(|(_, (c,))| c.font.as_ref().filter(unknown).cloned()),
    );
    for name in names {
        if crate::diagnostics::is_latched(world, code::FONT_NAME_UNKNOWN, &name) {
            continue;
        }
        crate::diagnostics::report(
            world,
            code::FONT_NAME_UNKNOWN,
            name.clone(),
            format!(
                "a component names the font `{name}`, which `fonts.yaml` does not define; its \
                 text is drawn and measured with the default face"
            ),
        );
    }
}

#[cfg(test)]
#[path = "fonts_tests.rs"]
mod tests;
