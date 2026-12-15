//! Scene bases: a scene naming a `base:` loads as the base's header and entities followed by its
//! own.
//!
//! [`flatten_base`] resolves each base through a caller-supplied resolver (this crate reads no
//! file) and recurses through the base's own `base:`, deepest base first. Entity references are
//! positions in the document that writes them, so a derived scene's references shift by the number
//! of base entries before them. Every path resolves against the file it is written in: a base is
//! rebased to content-root form when read, like a prefab. Run it before [`crate::expand`], which
//! then sees one document whose instance entries all carry content-root prefab paths.
//!
//! A diagnostic about a read base keeps its `/entities/{i}/…` pointer into that file, has its message
//! prefixed `` in `<base path>`: `` once (by the level that read the file) and carries one `related`
//! diagnostic per enclosing level, outermost last.

use std::ops::Range;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::Registry;

use crate::expand::remap_positions;
use crate::prefab::rebase_entities;
use crate::{Scene, SceneEntity, normalize_prefab_path};

/// A scene flattened through its bases.
#[derive(Clone, Debug)]
pub struct BasedScene {
    /// The combined scene: the merged header and the bases' entries followed by the scene's own. Its
    /// `name` and `generated_from` are the scene's own, and its `base` is `None`.
    pub scene: Scene,
    /// The base files, nearest first (`layers[0]` is the direct base); empty for a scene without a
    /// `base:`.
    pub layers: Vec<BaseLayer>,
    /// The scene's own entries in `scene.entities`.
    pub own: Range<usize>,
    /// The bases' merged header, with no entities and no `name`, `generated_from` or `base`; what
    /// the scene's own header keys replace. [`Scene::default`] without a base.
    pub header: Scene,
}

/// One base file of a chain.
#[derive(Clone, Debug)]
pub struct BaseLayer {
    /// The file's content-root path.
    pub path: String,
    /// The file's own entries in [`BasedScene::scene`]`.entities`.
    pub entries: Range<usize>,
}

/// A diagnostic and whether its message already names the file an inner level read.
type Located = (Diagnostic, bool);

struct Level {
    scene: Scene,
    layers: Vec<BaseLayer>,
    header: Scene,
}

fn header_of(scene: &Scene) -> Scene {
    Scene {
        seed: scene.seed,
        physics: scene.physics.clone(),
        nav: scene.nav.clone(),
        cover: scene.cover.clone(),
        render_layers: scene.render_layers.clone(),
        preload: scene.preload.clone(),
        ..Scene::default()
    }
}

pub(crate) fn flatten_base(
    scene: &Scene,
    path: &str,
    registry: &Registry,
    resolve: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<BasedScene, Vec<Diagnostic>> {
    let key = normalize_prefab_path(path);
    let level = flatten_level(scene, &key, &mut vec![key.clone()], registry, resolve)
        .map_err(|found| found.into_iter().map(|(d, _)| d).collect::<Vec<_>>())?;
    let own_start = level.layers.first().map_or(0, |layer| layer.entries.end);
    let based = BasedScene {
        own: own_start..level.scene.entities.len(),
        scene: level.scene,
        layers: level.layers,
        header: level.header,
    };
    let mut diagnostics = Vec::new();
    let entries: Vec<(usize, &SceneEntity)> = based.scene.entities.iter().enumerate().collect();
    crate::instance::check_duplicate_names(&entries, &mut diagnostics);
    if diagnostics.is_empty() {
        Ok(based)
    } else {
        Err(diagnostics.into_iter().map(|d| based.locate(d)).collect())
    }
}

impl BasedScene {
    /// Maps a diagnostic of the combined scene onto the file that wrote the entity: an own entry's
    /// pointer becomes its position in the scene, a base entry's its position in its base file with
    /// the message naming that file and one `related` link to `/base`. Other pointers stay.
    ///
    /// # Example
    /// ```
    /// use ludion_core::diagnostics::Diagnostic;
    /// use ludion_ecs::Registry;
    ///
    /// let registry = Registry::new();
    /// let common = "format: 1\nentities:\n  - name: sun\n    components: {}\n";
    /// let source = "format: 1\nbase: common.yaml\nentities:\n  - name: rock\n    components: {}\n";
    /// let scene = ludion_scene::check(source, &registry).unwrap();
    /// let based = ludion_scene::flatten_base(&scene, "level.yaml", &registry, &mut |_| {
    ///     Ok(common.to_owned())
    /// })
    /// .unwrap();
    /// let at = |index: usize| {
    ///     based.locate(Diagnostic::new(ludion_core::codes::code::SCENE_BASE_SINGLETON, "x")
    ///         .with_path(format!("/entities/{index}/components/Transform")))
    /// };
    /// assert_eq!(at(1).path.as_deref(), Some("/entities/0/components/Transform"));
    /// assert_eq!(at(1).message, "x", "an own entry keeps its message");
    /// let base = at(0);
    /// assert_eq!(base.message, "in `common.yaml`: x");
    /// assert_eq!(base.related[0].path.as_deref(), Some("/base"));
    /// ```
    pub fn locate(&self, mut diagnostic: Diagnostic) -> Diagnostic {
        let Some(pointer) = diagnostic.path.as_deref() else {
            return diagnostic;
        };
        let Some(after) = pointer.strip_prefix("/entities/") else {
            return diagnostic;
        };
        let (number, rest) = after.split_at(after.find('/').unwrap_or(after.len()));
        let Ok(index) = number.parse::<usize>() else {
            return diagnostic;
        };
        if self.own.contains(&index) {
            diagnostic.path = Some(format!("/entities/{}{rest}", index - self.own.start));
        } else if let Some(layer) = self.layers.iter().find(|l| l.entries.contains(&index)) {
            diagnostic.path = Some(format!("/entities/{}{rest}", index - layer.entries.start));
            diagnostic.message = format!("in `{}`: {}", layer.path, diagnostic.message);
            let related = inherited(&diagnostic);
            diagnostic.related.push(related);
        }
        diagnostic
    }
}

fn inherited(diagnostic: &Diagnostic) -> Diagnostic {
    Diagnostic::new(diagnostic.code, "inherited through `base:`").with_path("/base")
}

fn flatten_level(
    scene: &Scene,
    key: &str,
    stack: &mut Vec<String>,
    registry: &Registry,
    resolve: &mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<Level, Vec<Located>> {
    let Some(base) = scene.base.as_deref() else {
        return Ok(Level {
            scene: scene.clone(),
            layers: Vec::new(),
            header: Scene::default(),
        });
    };
    let base_key = ludion_core::paths::sibling(key, base);
    let unresolved = |reason: &str| {
        vec![(
            Diagnostic::new(
                code::SCENE_BASE_UNRESOLVED,
                format!("cannot read base scene `{base}`: {reason}"),
            )
            .with_path("/base")
            .with_help(
                "point `base:` at a scene file inside the content root, relative to this file",
            ),
            false,
        )]
    };
    if base.trim().is_empty()
        || base_key.is_empty()
        || base_key == ".."
        || base_key.starts_with("../")
    {
        return Err(unresolved("the path is empty or leaves the content root"));
    }
    if let Some(at) = stack.iter().position(|held| *held == base_key) {
        let mut chain: Vec<&str> = stack[at..].iter().map(String::as_str).collect();
        chain.push(&base_key);
        return Err(vec![(
            Diagnostic::new(
                code::SCENE_BASE_CYCLE,
                format!("scene bases form a loop: {}", chain.join(" -> ")),
            )
            .with_path("/base")
            .with_help(
                "a scene cannot be its own base, directly or through another; remove or re-point \
                 one `base:`",
            ),
            false,
        )]);
    }
    let text = resolve(&base_key).map_err(|reason| unresolved(&reason))?;
    let plain = |errors: Vec<Diagnostic>| {
        attribute(&base_key, errors.into_iter().map(|d| (d, false)).collect())
    };
    match crate::peek_kind_checked(&text) {
        Err(diagnostic) => return Err(plain(vec![diagnostic])),
        Ok(Some(kind)) => {
            return Err(vec![(
                Diagnostic::new(
                    code::SCENE_BASE_NOT_SCENE,
                    format!("base `{base_key}` is a `{kind}` document, not a scene"),
                )
                .with_path("/base")
                .with_help("name a scene file (one with no `kind:` key) as the base"),
                false,
            )]);
        }
        Ok(None) => {}
    }
    let mut doc = crate::parse(&text).map_err(plain)?;
    let errors = crate::validate(&doc, registry);
    if !errors.is_empty() {
        return Err(plain(errors));
    }
    rebase_entities(&mut doc.entities, &base_key, registry);
    for entry in &mut doc.preload {
        *entry = ludion_core::paths::sibling(&base_key, entry);
    }
    stack.push(base_key.clone());
    let inner = flatten_level(&doc, &base_key, stack, registry, resolve);
    stack.pop();
    let inner = inner.map_err(|errors| attribute(&base_key, errors))?;

    let offset = inner.scene.entities.len();
    let mut layers = vec![BaseLayer {
        path: base_key,
        entries: offset - doc.entities.len()..offset,
    }];
    layers.extend(inner.layers);
    let header = header_of(&inner.scene);
    let mut combined = inner.scene;
    for mut entity in scene.entities.iter().cloned() {
        shift_references(&mut entity, offset, registry);
        combined.entities.push(entity);
    }
    combined.name.clone_from(&scene.name);
    combined.generated_from.clone_from(&scene.generated_from);
    combined.base = None;
    if scene.seed.is_some() {
        combined.seed = scene.seed;
    }
    if scene.physics.is_some() {
        combined.physics.clone_from(&scene.physics);
    }
    if scene.nav.is_some() {
        combined.nav.clone_from(&scene.nav);
    }
    if scene.cover.is_some() {
        combined.cover.clone_from(&scene.cover);
    }
    if !scene.render_layers.is_empty() {
        combined.render_layers.clone_from(&scene.render_layers);
    }
    for entry in &scene.preload {
        if !combined.preload.contains(entry) {
            combined.preload.push(entry.clone());
        }
    }
    Ok(Level {
        scene: combined,
        layers,
        header,
    })
}

/// Names the file on the diagnostics not yet attributed and adds the `related` link to the `base:`
/// that pulled the file in.
fn attribute(source: &str, inner: Vec<Located>) -> Vec<Located> {
    inner
        .into_iter()
        .map(|(mut diagnostic, attributed)| {
            if !attributed {
                diagnostic.message = format!("in `{source}`: {}", diagnostic.message);
            }
            let related = inherited(&diagnostic);
            diagnostic.related.push(related);
            (diagnostic, true)
        })
        .collect()
}

fn shift_references(entity: &mut SceneEntity, offset: usize, registry: &Registry) {
    let shift = |p: usize| Some(p + offset);
    for (name, value) in &mut entity.components {
        remap_positions(registry, name, value, &shift);
    }
    if let Some(instance) = entity.instance.as_deref_mut() {
        for components in instance.overrides.values_mut() {
            for (name, value) in components {
                remap_positions(registry, name, value, &shift);
            }
        }
    }
}

/// Builds the derived file a save writes from a combined scene. See [`crate::derive_scene`].
pub(crate) fn derive_scene(
    combined: &Scene,
    inherited: &[bool],
    own_header: &Scene,
    base_header: &Scene,
    base: &str,
    registry: &Registry,
) -> Result<Scene, Vec<Diagnostic>> {
    debug_assert_eq!(inherited.len(), combined.entities.len());
    let mut new_pos = Vec::with_capacity(combined.entities.len());
    let mut kept = 0usize;
    for flag in inherited {
        new_pos.push(kept);
        kept += usize::from(!flag);
    }
    let is_inherited = |position: usize| inherited.get(position).copied().unwrap_or(false);
    let remap = |position: usize| (!is_inherited(position)).then(|| new_pos[position]);
    let mut diagnostics = Vec::new();
    let mut entities = Vec::with_capacity(kept);
    for (position, entity) in combined.entities.iter().enumerate() {
        if inherited.get(position).copied().unwrap_or(false) {
            continue;
        }
        let local = entities.len();
        let mut entity = entity.clone();
        let mut check = |name: &str, value: &mut serde_json::Value, pointer: String| {
            let hit = std::cell::Cell::new(false);
            let map = |p: usize| {
                if is_inherited(p) {
                    hit.set(true);
                    None
                } else {
                    remap(p)
                }
            };
            remap_positions(registry, name, value, &map);
            if hit.get() {
                diagnostics.push(
                    Diagnostic::new(
                        code::SCENE_BASE_INHERITED_REFERENCE,
                        format!("`{name}` references an entity inherited from a base scene"),
                    )
                    .with_path(pointer)
                    .with_help(
                        "scene references cannot cross files: drop the reference, or author both \
                         entities in the base",
                    ),
                );
            }
        };
        for (name, value) in &mut entity.components {
            let pointer = format!("/entities/{local}/components/{name}");
            check(name, value, pointer);
        }
        if let Some(instance) = entity.instance.as_deref_mut() {
            for (part, components) in &mut instance.overrides {
                for (name, value) in components {
                    let pointer = format!("/entities/{local}/overrides/{part}/{name}");
                    check(name, value, pointer);
                }
            }
        }
        entities.push(entity);
    }
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    // A key is written when the derived file wrote it or the session moved it off the bases' value.
    fn pick<T: Clone + PartialEq>(
        live: &Option<T>,
        own: &Option<T>,
        base: &Option<T>,
    ) -> Option<T> {
        if own.is_some() || live != base {
            live.clone()
        } else {
            None
        }
    }
    fn pick_vec<T: Clone + PartialEq>(live: &[T], own: &[T], base: &[T]) -> Vec<T> {
        if !own.is_empty() || live != base {
            live.to_vec()
        } else {
            Vec::new()
        }
    }
    Ok(Scene {
        name: combined.name.clone(),
        base: Some(base.to_owned()),
        generated_from: combined.generated_from.clone(),
        seed: pick(&combined.seed, &own_header.seed, &base_header.seed),
        physics: pick(&combined.physics, &own_header.physics, &base_header.physics),
        nav: pick(&combined.nav, &own_header.nav, &base_header.nav),
        cover: pick(&combined.cover, &own_header.cover, &base_header.cover),
        render_layers: pick_vec(
            &combined.render_layers,
            &own_header.render_layers,
            &base_header.render_layers,
        ),
        preload: combined
            .preload
            .iter()
            .filter(|entry| !base_header.preload.contains(entry))
            .cloned()
            .collect(),
        entities,
    })
}
