//! Which entities of a loaded scene came from its `base:` files, kept so a save can write the
//! derived scene alone.
//!
//! A scene with a `base:` loads as one flattened world; the record names the inherited entities by
//! id (the first slots of the fresh world, in order) and their state at load. It lives outside the
//! world, the snapshot and every recording: nothing here reaches a `WorldHash`.

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::{Registry, World};
use ludion_scene::{BasedScene, ExpandedScene, Scene, SceneEntity};
use serde_json::Value;

use crate::save_set::{Broken, NOT_FINITE};

/// One entity a base file wrote, as it was at load.
#[derive(Clone)]
pub(crate) struct Inherited {
    pub(crate) id: EntityId,
    /// Index into [`BaseProvenance::layers`].
    pub(crate) layer: usize,
    /// The entry's position in its own file.
    pub(crate) entry: usize,
    name: Option<String>,
    components: Vec<(String, Value)>,
}

#[derive(Clone)]
pub(crate) struct BaseProvenance {
    /// The derived scene's content-root path.
    pub(crate) key: String,
    /// `content_hash` of the session's flattened scene text, to tell a stale record from a live one.
    pub(crate) document_hash: u64,
    /// The derived file's `base:` as written.
    pub(crate) base: String,
    /// The base files' content-root paths, nearest first.
    pub(crate) layers: Vec<String>,
    /// The base entries that spawn sim and presentation entities.
    base_entries: (usize, usize),
    /// The derived file as written, entities cleared.
    pub(crate) own_header: Scene,
    /// The bases' merged header.
    pub(crate) base_header: Scene,
    inherited: Vec<Inherited>,
    /// A world-editing command touched an own entity since load or save; a save clears it.
    pub(crate) own_edited: bool,
}

fn presentation(entry: &SceneEntity) -> bool {
    entry.presentation || entry.instance.as_deref().is_some_and(|i| i.presentation)
}

/// What a save cannot write as it is on `id`, in the words of an `L1856`.
fn unsaveable_value(id: EntityId, broken: &Broken) -> Option<String> {
    broken
        .iter()
        .find(|(_, (owner, _))| *owner == id)
        .map(|((_, component), (_, why))| {
            if why == NOT_FINITE {
                format!("holds {NOT_FINITE} in `{component}`")
            } else {
                format!("has a `{component}` that a load would refuse")
            }
        })
}

/// The registry components of `id` a save compares, by name.
fn components_of(world: &World, registry: &Registry, id: EntityId) -> Vec<(String, Value)> {
    registry
        .iter()
        .filter(|info| !info.reserved())
        .filter_map(|info| match info.serialize(world, id) {
            Ok(Some(value)) => Some((info.name().to_owned(), value)),
            _ => None,
        })
        .collect()
}

fn name_of(world: &World, id: EntityId) -> Option<String> {
    world
        .get::<crate::components::Name>(id)
        .ok()
        .flatten()
        .map(|name| name.0.clone())
}

impl BaseProvenance {
    /// The record of a freshly instantiated based scene, `None` without a base. `ids` is each flat
    /// entity's id, in order.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build(
        based: &BasedScene,
        checked: &Scene,
        expanded: &ExpandedScene,
        ids: &[EntityId],
        world: &World,
        registry: &Registry,
        key: &str,
        document: &str,
    ) -> Option<Self> {
        if based.layers.is_empty() {
            return None;
        }
        let inherited = ids
            .iter()
            .enumerate()
            .filter_map(|(flat, &id)| {
                let entry = *expanded.entry_of.get(flat)?;
                if entry >= based.own.start {
                    return None;
                }
                let layer = based
                    .layers
                    .iter()
                    .position(|l| l.entries.contains(&entry))?;
                Some(Inherited {
                    id,
                    layer,
                    entry: entry - based.layers[layer].entries.start,
                    name: name_of(world, id),
                    components: components_of(world, registry, id),
                })
            })
            .collect();
        let sim = based.scene.entities[..based.own.start]
            .iter()
            .filter(|entry| !presentation(entry))
            .count();
        let mut own_header = checked.clone();
        own_header.entities.clear();
        Some(Self {
            key: key.to_owned(),
            document_hash: ludion_assets::content_hash(document.as_bytes()),
            base: checked.base.clone().unwrap_or_default(),
            layers: based.layers.iter().map(|l| l.path.clone()).collect(),
            base_entries: (sim, based.own.start - sim),
            own_header,
            base_header: based.header.clone(),
            inherited,
            own_edited: false,
        })
    }

    pub(crate) fn inherits(&self, id: EntityId) -> bool {
        self.inherited.iter().any(|item| item.id == id)
    }

    /// One `L1856` per inherited entity destroyed or changed since load. A value in `broken` is a
    /// change too: the text cannot show it (an infinity is written as the `null` of an absent
    /// field), yet it would unpack an inherited instance.
    pub(crate) fn changed(
        &self,
        world: &World,
        registry: &Registry,
        broken: &Broken,
    ) -> Vec<Diagnostic> {
        let mut found: Vec<Diagnostic> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for item in &self.inherited {
            let what = self
                .what_changed(item, world, registry)
                .or_else(|| unsaveable_value(item.id, broken));
            let Some(what) = what else {
                continue;
            };
            if !seen.insert((item.layer, item.entry)) {
                continue;
            }
            let layer = &self.layers[item.layer];
            let diagnostic = Diagnostic::new(
                code::SCENE_BASE_INHERITED_CHANGED,
                format!(
                    "in `{layer}`: an inherited entity {what}; a derived scene has no overrides"
                ),
            )
            .with_path(format!("/entities/{}", item.entry))
            .with_help(
                "make the change in the base file and `asset.reload` it, or undo it in the session",
            );
            let related =
                Diagnostic::new(diagnostic.code, "inherited through `base:`").with_path("/base");
            found.push(diagnostic.with_related(related));
        }
        found
    }

    fn what_changed(&self, item: &Inherited, world: &World, registry: &Registry) -> Option<String> {
        if !world.is_alive(item.id) {
            return Some("was destroyed".to_owned());
        }
        if name_of(world, item.id) != item.name {
            return Some("was renamed".to_owned());
        }
        let now = components_of(world, registry, item.id);
        for (name, value) in &now {
            match item.components.iter().find(|(held, _)| held == name) {
                Some((_, before)) if ludion_scene::identical(before, value) => {}
                Some(_) => return Some(format!("has a changed `{name}`")),
                None => return Some(format!("gained `{name}`")),
            }
        }
        item.components
            .iter()
            .find(|(name, _)| !now.iter().any(|(held, _)| held == name))
            .map(|(name, _)| format!("lost `{name}`"))
    }

    /// Which entries of a saved combined scene are inherited: the first sim entries and the first
    /// presentation entries, as many as the bases wrote. It counts entries, so an inherited instance
    /// must never be saved unpacked: [`Self::changed`] refuses first.
    pub(crate) fn inherited_mask(&self, combined: &Scene) -> Vec<bool> {
        let (mut sim, mut present) = self.base_entries;
        combined
            .entities
            .iter()
            .map(|entry| {
                let left = if presentation(entry) {
                    &mut present
                } else {
                    &mut sim
                };
                let take = *left > 0;
                *left = left.saturating_sub(1);
                take
            })
            .collect()
    }

    /// The `scene_base` section of `engine.describe`.
    pub(crate) fn describe(&self, world: &World) -> Value {
        let inherited: Vec<Value> = self
            .inherited
            .iter()
            .filter(|item| world.is_alive(item.id))
            .map(|item| {
                serde_json::json!({
                    "entity": {"index": item.id.index(), "generation": item.id.generation()},
                    "layer": item.layer,
                })
            })
            .collect();
        serde_json::json!({
            "scene": self.key,
            "base": self.base,
            "layers": self.layers,
            "inherited": inherited,
        })
    }
}
