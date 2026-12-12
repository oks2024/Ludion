//! Localization: string tables, the shipped locale list, the active locale and keyed text
//! (`ludion docs localization`).
//!
//! A game opts in with [`EngineBuilder::localization`](crate::EngineBuilder::localization) (which
//! [`EngineBuilder::dialogue`](crate::EngineBuilder::dialogue) implies). `kind: strings` holds one
//! locale's key → text map, `kind: locales` names the default. The active locale is the hashed
//! [`LocaleState`] component on one lazily spawned entity, so it rides snapshots and checkpoints;
//! [`set_locale`] changes it. A [`UiText`], [`Text`], [`UiList`], [`UiRadial`] or [`UiTooltip`] with
//! a key shows the key's string through the engine's `localize_text` system, which writes the
//! runtime-only resolved fields and **never** the authored strings — a scene saved under any locale
//! is byte-identical. A key in no locale shows itself, except on a tooltip, which shows nothing.

mod docs;
mod strings;

use std::collections::BTreeMap;

use ludion_components::{Text, UiList, UiRadial, UiText, UiTooltip};
use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::{SystemCtx, World};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use docs::{LocaleInfo, LocalesDoc, StringsDoc};
pub use strings::{format_text, text};

pub(crate) use docs::{
    LOCALES_KIND, STRINGS_KIND, install_content_docs, key_tables, string_in,
    validate_localization_docs,
};
pub(crate) use strings::{StringIndex, literals, render, render_known};

#[cfg(test)]
#[path = "content_tests.rs"]
mod content_tests;

/// The locale a game without a `kind: locales` doc uses.
const FALLBACK_LOCALE: &str = "en";

/// Marks an engine that opted in with `.localization()`; an unhashed resource.
#[derive(Debug, Default)]
pub(crate) struct LocalizationEnabled;

/// The active locale, one lazily spawned entity (like the dialogue control): hashed and snapshotted.
///
/// ```
/// use ludion_engine::localization::LocaleState;
///
/// let state: LocaleState = serde_json::from_value(serde_json::json!({})).unwrap();
/// assert_eq!(state.locale, None);
/// ```
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq, Default)]
pub struct LocaleState {
    /// The active locale tag; none means the default locale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
}

/// The default locale: the `default` of the `kind: locales` doc, else `en`.
///
/// ```
/// use ludion_ecs::World;
/// use ludion_engine::localization;
///
/// assert_eq!(localization::default_locale(&World::new()), "en");
/// ```
#[must_use]
pub fn default_locale(world: &World) -> String {
    world
        .resource::<crate::DocStore<LocalesDoc>>()
        .and_then(|store| store.iter().next().map(|(_, doc)| doc.default.clone()))
        .filter(|default| !default.trim().is_empty())
        .unwrap_or_else(|| FALLBACK_LOCALE.to_owned())
}

fn state_entity(world: &mut World) -> EntityId {
    if let Some(id) = world.query_ids::<(&LocaleState,)>().map(|(id, _)| id).min() {
        return id;
    }
    let id = world.spawn();
    let _ = world.insert(id, LocaleState::default());
    id
}

/// Sets the active locale; keyed text and live subtitles re-resolve on the next tick. A locale with
/// no `kind: strings` table still applies (every key falls back to the default locale) and warns
/// `L5140` once per tag. A no-op without `.localization()`.
///
/// # Example
/// ```
/// use ludion_engine::{Engine, localization};
///
/// let mut engine = Engine::builder().localization().build().unwrap();
/// assert_eq!(localization::locale(engine.world_mut()), "en");
/// localization::set_locale(engine.world_mut(), "fr");
/// assert_eq!(localization::locale(engine.world_mut()), "fr");
/// ```
pub fn set_locale(world: &mut World, locale: &str) {
    if world.resource::<LocalizationEnabled>().is_none() {
        return;
    }
    let known = key_tables(world).contains_key(locale);
    if !known {
        crate::diagnostics::report_full(
            world,
            format!("locale_without_strings:{locale}"),
            Diagnostic::new(
                code::LOCALE_WITHOUT_STRINGS,
                format!(
                    "the locale `{locale}` was set, but no `kind: strings` doc is written in it"
                ),
            )
            .with_help("add a `kind: strings` doc for the locale; keys fall back to the default"),
        );
    }
    let id = state_entity(world);
    if let Ok(Some(state)) = world.get_mut::<LocaleState>(id) {
        let next = Some(locale.to_owned());
        if state.locale != next {
            state.locale = next;
        }
    }
}

/// The active locale: the one [`set_locale`] set, else the default locale.
pub fn locale(world: &mut World) -> String {
    active_locale(world)
}

/// [`locale`] for a read-only world: extract and hit tests hold `&World`.
///
/// ```
/// use ludion_ecs::World;
/// use ludion_engine::localization;
///
/// assert_eq!(localization::active_locale(&World::new()), "en");
/// ```
#[must_use]
pub fn active_locale(world: &World) -> String {
    world
        .entity_indices_with(std::any::TypeId::of::<LocaleState>())
        .find_map(|slot| world.live_id_at(slot))
        .and_then(|id| world.get::<LocaleState>(id).ok().flatten())
        .and_then(|state| state.locale.clone())
        .unwrap_or_else(|| default_locale(world))
}

/// Sets the `{name}` placeholder values of `entity`'s keyed [`UiText`], [`Text`] and [`UiTooltip`].
/// Returns whether the entity has any of them. Each takes the whole map, replacing its own, so on a
/// label that also has a tooltip pass the names of both; a name a string does not use is ignored.
///
/// # Example
/// ```
/// use ludion_components::UiText;
/// use ludion_engine::{Engine, localization};
///
/// let mut engine = Engine::builder().localization().build().unwrap();
/// let world = engine.world_mut();
/// let label = world.spawn();
/// world.insert(label, UiText { key: Some("hud.ammo".into()), ..Default::default() }).unwrap();
/// assert!(localization::set_text_args(world, label, &[("count", "12")]));
/// ```
pub fn set_text_args(world: &mut World, entity: EntityId, args: &[(&str, &str)]) -> bool {
    let next: std::collections::BTreeMap<String, String> = args
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    let mut found = false;
    if let Ok(Some(ui)) = world.get_mut::<UiText>(entity) {
        found = true;
        if ui.args != next {
            ui.args.clone_from(&next);
        }
    }
    if let Ok(Some(text)) = world.get_mut::<Text>(entity) {
        found = true;
        if text.args != next {
            text.args.clone_from(&next);
        }
    }
    if let Ok(Some(tooltip)) = world.get_mut::<UiTooltip>(entity) {
        found = true;
        if tooltip.args != next {
            tooltip.args = next;
        }
    }
    found
}

/// One keyable string: its key, the arguments that fill it, and what it currently resolves to.
struct Line {
    key: Option<String>,
    args: BTreeMap<String, String>,
    resolved: Option<String>,
}

impl Line {
    fn new(key: &Option<String>, args: &BTreeMap<String, String>, now: &Option<String>) -> Self {
        Line {
            key: key.clone(),
            args: args.clone(),
            resolved: now.clone(),
        }
    }
}

/// What one keyed (or formerly keyed) `UiText`, `Text` or `UiTooltip` needs resolved.
struct Job {
    id: EntityId,
    line: Line,
}

/// A keyed (or formerly keyed) `UiList`: the title and one line per item.
struct ListJob {
    id: EntityId,
    title: Line,
    items: Vec<Line>,
}

/// A keyed (or formerly keyed) `UiRadial`: each item's label and second line.
struct RadialJob {
    id: EntityId,
    items: Vec<(Line, Line)>,
}

/// The string `key` shows under the active locale with `args` filled in; none without a key.
fn resolve(
    world: &mut World,
    key: Option<&str>,
    args: &BTreeMap<String, String>,
) -> Option<String> {
    let key = key?;
    Some(render(world, key, &borrowed(args)))
}

fn borrowed(args: &BTreeMap<String, String>) -> Vec<(&str, &str)> {
    args.iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect()
}

fn resolve_line(world: &mut World, line: &Line) -> Option<String> {
    resolve(world, line.key.as_deref(), &line.args)
}

/// Resolves every keyed `UiText`, `UiTooltip`, `Text`, `UiList` and `UiRadial` into its
/// runtime-only resolved fields, in that order and in `EntityId` order within each, and clears a
/// resolved field where the key is gone. A tooltip whose key is in no locale resolves to the empty
/// string. The authored strings are never written. A no-op without `.localization()`.
pub fn localize_text(world: &mut World, _ctx: &SystemCtx) {
    resolve_pass(world);
}

/// One resolve pass; also run after every world rebuild or restore so the first extract shows the
/// resolved text.
pub(crate) fn resolve_pass(world: &mut World) {
    if world.resource::<LocalizationEnabled>().is_none() {
        return;
    }
    let mut ui: Vec<Job> = world
        .query_ids::<(&UiText,)>()
        .filter(|(_, (t,))| t.key.is_some() || t.resolved.is_some())
        .map(|(id, (t,))| Job {
            id,
            line: Line::new(&t.key, &t.args, &t.resolved),
        })
        .collect();
    ui.sort_by_key(|job| job.id);
    for job in ui {
        let next = resolve_line(world, &job.line);
        if next != job.line.resolved
            && let Ok(Some(t)) = world.get_mut::<UiText>(job.id)
        {
            t.resolved = next;
        }
    }
    resolve_tooltips(world);
    let mut texts: Vec<Job> = world
        .query_ids::<(&Text,)>()
        .filter(|(_, (t,))| t.key.is_some() || t.resolved.is_some())
        .map(|(id, (t,))| Job {
            id,
            line: Line::new(&t.key, &t.args, &t.resolved),
        })
        .collect();
    texts.sort_by_key(|job| job.id);
    for job in texts {
        let next = resolve_line(world, &job.line);
        if next != job.line.resolved
            && let Ok(Some(t)) = world.get_mut::<Text>(job.id)
        {
            t.resolved = next;
        }
    }
    resolve_lists(world);
    resolve_radials(world);
}

fn resolve_tooltips(world: &mut World) {
    let mut tooltips: Vec<Job> = world
        .query_ids::<(&UiTooltip,)>()
        .filter(|(_, (t,))| t.key.is_some() || t.resolved.is_some())
        .map(|(id, (t,))| Job {
            id,
            line: Line::new(&t.key, &t.args, &t.resolved),
        })
        .collect();
    tooltips.sort_by_key(|job| job.id);
    for job in tooltips {
        write_tooltip(world, job.id, &job.line);
    }
}

/// Resolves the one tooltip on `id`, which `ui_tooltip_step` does for the tooltip it is on: that
/// covers a component replaced after `localize_text` ran, and a presentation element, which the
/// sim system never sees. A no-op without `.localization()`.
pub(crate) fn resolve_tooltip(world: &mut World, id: EntityId) {
    if world.resource::<LocalizationEnabled>().is_none() {
        return;
    }
    let Some(line) = world
        .get::<UiTooltip>(id)
        .ok()
        .flatten()
        .filter(|t| t.key.is_some() || t.resolved.is_some())
        .map(|t| Line::new(&t.key, &t.args, &t.resolved))
    else {
        return;
    };
    write_tooltip(world, id, &line);
}

/// Writes what `line` resolves to, only when it differs.
fn write_tooltip(world: &mut World, id: EntityId, line: &Line) {
    let next = line
        .key
        .as_deref()
        .map(|key| render_known(world, key, &borrowed(&line.args)).unwrap_or_default());
    if next != line.resolved
        && let Ok(Some(t)) = world.get_mut::<UiTooltip>(id)
    {
        t.resolved = next;
    }
}

fn resolve_lists(world: &mut World) {
    let no_args = BTreeMap::new();
    let mut lists: Vec<ListJob> = world
        .query_ids::<(&UiList,)>()
        .filter(|(_, (l,))| {
            l.title_key.is_some()
                || l.title_resolved.is_some()
                || l.items
                    .iter()
                    .any(|item| item.key.is_some() || item.resolved.is_some())
        })
        .map(|(id, (l,))| ListJob {
            id,
            title: Line::new(&l.title_key, &no_args, &l.title_resolved),
            items: l
                .items
                .iter()
                .map(|item| Line::new(&item.key, &item.args, &item.resolved))
                .collect(),
        })
        .collect();
    lists.sort_by_key(|job| job.id);
    for job in lists {
        let title = resolve_line(world, &job.title);
        let items: Vec<Option<String>> = job
            .items
            .iter()
            .map(|line| resolve_line(world, line))
            .collect();
        let changed = title != job.title.resolved
            || items
                .iter()
                .zip(&job.items)
                .any(|(next, line)| *next != line.resolved);
        if changed && let Ok(Some(list)) = world.get_mut::<UiList>(job.id) {
            list.title_resolved = title;
            for (item, next) in list.items.iter_mut().zip(items) {
                item.resolved = next;
            }
        }
    }
}

fn resolve_radials(world: &mut World) {
    let mut radials: Vec<RadialJob> = world
        .query_ids::<(&UiRadial,)>()
        .filter(|(_, (r,))| {
            r.items.iter().any(|item| {
                item.key.is_some()
                    || item.detail_key.is_some()
                    || item.resolved.is_some()
                    || item.detail_resolved.is_some()
            })
        })
        .map(|(id, (r,))| RadialJob {
            id,
            items: r
                .items
                .iter()
                .map(|item| {
                    (
                        Line::new(&item.key, &item.args, &item.resolved),
                        Line::new(&item.detail_key, &item.args, &item.detail_resolved),
                    )
                })
                .collect(),
        })
        .collect();
    radials.sort_by_key(|job| job.id);
    for job in radials {
        let items: Vec<(Option<String>, Option<String>)> = job
            .items
            .iter()
            .map(|(label, detail)| (resolve_line(world, label), resolve_line(world, detail)))
            .collect();
        let changed = items
            .iter()
            .zip(&job.items)
            .any(|((a, b), (label, detail))| *a != label.resolved || *b != detail.resolved);
        if changed && let Ok(Some(radial)) = world.get_mut::<UiRadial>(job.id) {
            for (item, (label, detail)) in radial.items.iter_mut().zip(items) {
                item.resolved = label;
                item.detail_resolved = detail;
            }
        }
    }
}

fn any_component<T: ludion_ecs::Component>(world: &World, test: impl Fn(&T) -> bool) -> bool {
    world
        .entity_indices_with(std::any::TypeId::of::<T>())
        .filter_map(|slot| world.live_id_at(slot))
        .any(|id| world.get::<T>(id).ok().flatten().is_some_and(&test))
}

/// Whether any text component carries a localization key.
pub(crate) fn has_keys(world: &World) -> bool {
    any_component::<UiText>(world, |t| t.key.is_some())
        || any_component::<Text>(world, |t| t.key.is_some())
        || any_component::<UiTooltip>(world, |t| t.key.is_some())
        || any_component::<UiList>(world, |l| {
            l.title_key.is_some() || l.items.iter().any(|item| item.key.is_some())
        })
        || any_component::<UiRadial>(world, |r| {
            r.items
                .iter()
                .any(|item| item.key.is_some() || item.detail_key.is_some())
        })
}

/// `L5139` once per engine when a keyed text component exists but the engine did not opt in to
/// localization, so the authored strings are what draw.
pub(crate) fn report_unopted_keys(world: &mut World) {
    if world.resource::<LocalizationEnabled>().is_some() {
        return;
    }
    if has_keys(world) {
        crate::diagnostics::report_full(
            world,
            "localization_not_enabled",
            Diagnostic::new(
                code::LOCALIZATION_NOT_ENABLED,
                "a text component (`UiText`, `Text`, `UiList`, `UiRadial`, `UiTooltip`) has a string key, but the engine did not opt in to localization; its authored text is drawn",
            )
            .with_help("add `.localization()` to the engine builder; see `ludion docs localization`"),
        );
    }
}
