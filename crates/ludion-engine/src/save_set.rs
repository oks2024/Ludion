//! What a save writes when a reference the engine wrote names an entity that is gone: which
//! entities are saved, and each component's value under its [`DeadRef`] rule. A component without a
//! rule is left alone, so `remap_entity_refs` refuses its dead reference (`L1018`).
//!
//! The running world is only read.

use std::collections::{BTreeMap, BTreeSet};

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_core::ids::EntityId;
use ludion_ecs::{ComponentInfo, Registry, World};
use ludion_scene::{Scene, SceneEntity};
use serde_json::Value;

use crate::components::{Name, SkinBone};
use crate::prefab::{PrefabInstance, PrefabLibrary};
use crate::skin_ragdoll::SKIN_PART;

/// What a save does with a component's reference to an entity that is gone. A component with no
/// rule keeps it, and the save is refused (`L1018`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum DeadRef {
    /// The carrier is a note about that entity: the whole entity is not saved.
    DropEntity,
    /// The component means nothing without it and is not saved.
    DropComponent,
    /// The optional reference at `field` is written empty.
    Clear { field: &'static str },
    /// The dead elements of the list at `list` are left out.
    LeaveOut { list: &'static str },
    /// `field` only groups the carriers that agree on the `with` paths, and may name one of them:
    /// a saved member of the group stands in for it.
    GroupKey {
        field: &'static str,
        with: &'static [&'static str],
    },
}

/// Whether a scene switch that leaves such a reference behind warns (`L3043`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum LeftBehind {
    /// The engine wrote it for its own use.
    Quiet,
    /// The game may have asked for it.
    Reported,
}

/// The components whose dead references do not refuse a save.
static DEAD_REF_RULES: [(&str, DeadRef, LeftBehind); 9] = [
    ("StimulusRecord", DeadRef::DropEntity, LeftBehind::Quiet),
    ("SightSampleRecord", DeadRef::DropEntity, LeftBehind::Quiet),
    ("SkinBone", DeadRef::DropComponent, LeftBehind::Reported),
    (
        "CharacterMotorState",
        DeadRef::Clear { field: "/ground" },
        LeftBehind::Quiet,
    ),
    (
        "CoverHolder",
        DeadRef::LeaveOut { list: "/sources" },
        LeftBehind::Reported,
    ),
    (
        "IgnoreCollisions",
        DeadRef::LeaveOut { list: "/with" },
        LeftBehind::Reported,
    ),
    (
        "PairedAction",
        DeadRef::GroupKey {
            field: "/reference",
            with: &["/document", "/started"],
        },
        LeftBehind::Reported,
    ),
    // A binding or a hold on a removed entity is the player's own note.
    ("SequenceBinding", DeadRef::DropEntity, LeftBehind::Quiet),
    ("SequenceBound", DeadRef::DropComponent, LeftBehind::Quiet),
];

pub(crate) fn rule_of(name: &str) -> Option<(DeadRef, LeftBehind)> {
    DEAD_REF_RULES
        .iter()
        .find(|(known, ..)| *known == name)
        .map(|&(_, rule, left)| (rule, left))
}

/// The entities a save writes.
pub(crate) struct SaveSet {
    /// Sim entities, then presentation ones: the order that gives out saved positions.
    pub ids: Vec<EntityId>,
    /// Entities whose [`DeadRef::DropEntity`] component leaves them out.
    left_out: BTreeSet<EntityId>,
    /// Every saved carrier of each [`DeadRef::GroupKey`] component, with its value.
    groups: BTreeMap<String, Vec<(EntityId, Value)>>,
}

impl SaveSet {
    pub(crate) fn of(world: &World, registry: &Registry) -> Self {
        // The active locale is a player setting, not scene content: a scene saved under `fr` is
        // byte-identical to one saved under `en`.
        let mut set = SaveSet {
            ids: world
                .entities()
                .chain(world.presentation_entities())
                .filter(|&id| !world.has::<crate::localization::LocaleState>(id))
                .collect(),
            left_out: BTreeSet::new(),
            groups: BTreeMap::new(),
        };
        let droppers: Vec<&ComponentInfo> = registry
            .iter()
            .filter(|info| matches!(rule_of(info.name()), Some((DeadRef::DropEntity, _))))
            .collect();
        // Leaving one entity out can orphan another.
        loop {
            let before = set.left_out.len();
            for info in &droppers {
                for &id in &set.ids {
                    if !set.left_out.contains(&id)
                        && info.has(world, id)
                        && let Ok(Some(value)) = info.serialize(world, id)
                        && set.names_gone(world, info, &value)
                    {
                        set.left_out.insert(id);
                    }
                }
            }
            if set.left_out.len() == before {
                break;
            }
        }
        set.ids.retain(|id| !set.left_out.contains(id));
        for info in registry.iter() {
            if matches!(rule_of(info.name()), Some((DeadRef::GroupKey { .. }, _))) {
                let carriers = set
                    .ids
                    .iter()
                    .filter_map(|&id| Some((id, info.serialize(world, id).ok().flatten()?)))
                    .collect();
                set.groups.insert(info.name().to_owned(), carriers);
            }
        }
        set
    }

    /// Whether a reference to `id` has lost its target: despawned, or not saved because its own
    /// target was. An entity that is alive and merely not scene content is not gone.
    pub(crate) fn gone(&self, world: &World, id: EntityId) -> bool {
        !world.is_alive(id) || self.left_out.contains(&id)
    }

    /// Whether a required reference of `value` names a gone entity.
    fn names_gone(&self, world: &World, info: &ComponentInfo, value: &Value) -> bool {
        info.entity_ref_sites(value).iter().any(|field| {
            !field.nullable
                && crate::engine::ref_target(value, field)
                    .is_some_and(|target| self.gone(world, target))
        })
    }
}

/// `info` on `id` as a save writes it, references still live ids; `None` when the entity does not
/// hold it or the save leaves it out.
pub(crate) fn saved_value(
    world: &World,
    info: &ComponentInfo,
    id: EntityId,
    set: &SaveSet,
) -> Option<Value> {
    let mut value = info.serialize(world, id).ok().flatten()?;
    let Some((rule, _)) = rule_of(info.name()) else {
        return Some(value);
    };
    match rule {
        DeadRef::DropEntity => {}
        DeadRef::DropComponent => {
            if set.names_gone(world, info, &value) {
                return None;
            }
        }
        DeadRef::Clear { field } => {
            if entity_at(&value, field).is_some_and(|target| set.gone(world, target))
                && let Some(slot) = value.pointer_mut(field)
            {
                *slot = Value::Null;
                value = reserialized(info, value);
            }
        }
        DeadRef::LeaveOut { list } => {
            if let Some(elements) = value.pointer_mut(list).and_then(Value::as_array_mut) {
                let before = elements.len();
                elements.retain(|element| {
                    !entity_at(element, "").is_some_and(|target| set.gone(world, target))
                });
                if elements.len() != before {
                    value = reserialized(info, value);
                }
            }
        }
        DeadRef::GroupKey { field, .. } => {
            if let Some(stand_in) = group_stand_in(world, info, &value, set)
                && let Some(slot) = value.pointer_mut(field)
            {
                *slot = serde_json::to_value(stand_in).expect("an EntityId serializes");
            }
        }
    }
    Some(value)
}

/// For a [`DeadRef::GroupKey`] component whose key is gone, the saved member that stands in for it,
/// the same for every member so that they stay one group.
fn group_stand_in(
    world: &World,
    info: &ComponentInfo,
    value: &Value,
    set: &SaveSet,
) -> Option<EntityId> {
    let Some((DeadRef::GroupKey { field, with }, _)) = rule_of(info.name()) else {
        return None;
    };
    let key = entity_at(value, field)?;
    if !set.gone(world, key) {
        return None;
    }
    let peers: Vec<&(EntityId, Value)> = set
        .groups
        .get(info.name())?
        .iter()
        .filter(|(_, other)| {
            with.iter()
                .all(|path| other.pointer(path) == value.pointer(path))
        })
        .collect();
    let members = || {
        peers
            .iter()
            .filter(|(_, other)| entity_at(other, field) == Some(key))
            .map(|member| member.0)
    };
    // Taking the key of a living group would merge the two.
    members()
        .filter(|&member| {
            !peers
                .iter()
                .any(|(_, other)| entity_at(other, field) == Some(member))
        })
        .min()
        .or_else(|| members().min())
}

fn entity_at(value: &Value, pointer: &str) -> Option<EntityId> {
    serde_json::from_value(value.pointer(pointer)?.clone()).ok()
}

/// `value` as the component writes it after reading it, so that a cleared reference is absent or
/// `null` exactly as the next save has it. A value the component refuses is kept.
pub(crate) fn reserialized(info: &ComponentInfo, value: Value) -> Value {
    let mut scratch = World::new();
    let id = scratch.spawn();
    if info.deserialize_insert(&value, &mut scratch, id).is_ok()
        && let Ok(Some(again)) = info.serialize(&scratch, id)
    {
        return again;
    }
    value
}

/// A component of the flat scene that holds a number that is not finite.
pub(crate) struct NumberFind {
    pub position: usize,
    pub id: EntityId,
    pub name: Option<String>,
    pub component: String,
    /// JSON Pointers inside the component to the numbers; empty when they cannot be told apart from
    /// values that are merely absent.
    pub fields: Vec<String>,
    /// Whether the load refuses the component, so the number is not quietly read as absent.
    pub refused: bool,
}

/// Per `(flat position, component)`: the entity, and why the value cannot be written as it is.
pub(crate) type Broken = BTreeMap<(usize, String), (EntityId, String)>;

/// What a flat scene holds that a load would not read back as it is.
#[derive(Default)]
pub(crate) struct Unsaveable {
    pub finds: Vec<NumberFind>,
    pub broken: Broken,
}

pub(crate) const NOT_FINITE: &str = "a number that is not finite";

/// The numbers that are not finite among `flat`, the flat entities of `ids`. A written one is `null`
/// by now, so a value without any is not looked at twice.
///
/// That does not hold where the component can hold a reference: clearing a destroyed one reads the
/// value back, which also drops the `null` of a lost number. Such a component is judged by its live
/// value.
fn non_finite(
    world: &World,
    registry: &Registry,
    flat: &[SceneEntity],
    ids: &[EntityId],
) -> Vec<NumberFind> {
    let mut finds = Vec::new();
    for (position, (entity, &id)) in flat.iter().zip(ids).enumerate() {
        for (component, value) in &entity.components {
            let Some(info) = registry.get(component) else {
                continue;
            };
            let live = match info.entity_refs() {
                [] => None,
                _ => info.serialize(world, id).ok().flatten(),
            };
            let value = live.as_ref().unwrap_or(value);
            let mut nulls = Vec::new();
            null_pointers(value, &mut String::new(), &mut nulls);
            if nulls.is_empty() {
                continue;
            }
            let count = info
                .serialize_erased(world, id)
                .ok()
                .flatten()
                .and_then(|value| ludion_sim::non_finite_count(value).ok())
                .unwrap_or(0);
            if count == 0 {
                continue;
            }
            if count != nulls.len() as u64 {
                // An absent field written as `null` comes back from a read; a lost number whose
                // field is skipped when absent does not.
                let again = reserialized(info, value.clone());
                nulls.retain(|at| again.pointer(at).is_none());
                if count != nulls.len() as u64 {
                    nulls.clear();
                }
            }
            finds.push(NumberFind {
                position,
                id,
                name: entity.name.clone(),
                component: component.clone(),
                fields: nulls,
                refused: false,
            });
        }
    }
    finds
}

fn null_pointers(value: &Value, at: &mut String, found: &mut Vec<String>) {
    let length = at.len();
    match value {
        Value::Null => found.push(at.clone()),
        Value::Array(elements) => {
            for (index, element) in elements.iter().enumerate() {
                at.push_str(&format!("/{index}"));
                null_pointers(element, at, found);
                at.truncate(length);
            }
        }
        Value::Object(map) => {
            for (key, element) in map {
                at.push('/');
                at.push_str(&key.replace('~', "~0").replace('/', "~1"));
                null_pointers(element, at, found);
                at.truncate(length);
            }
        }
        _ => {}
    }
}

/// The values of `scene`, the flat scene of `ids`, that its text would not read back: those a load
/// refuses, and numbers that are not finite, which it may read as absent. The load's checks run only
/// where the answer can matter.
pub(crate) fn unsaveable(
    world: &World,
    registry: &Registry,
    scene: &Scene,
    ids: &[EntityId],
    instances: bool,
) -> Unsaveable {
    let mut finds = non_finite(world, registry, &scene.entities, ids);
    if !instances && finds.is_empty() {
        return Unsaveable::default();
    }
    let mut broken = Broken::new();
    for fault in ludion_scene::validate(scene, registry) {
        if !fault.severity.is_error() {
            continue;
        }
        let mut tokens = fault.path.as_deref().unwrap_or("").split('/').skip(1);
        if tokens.next() == Some("entities")
            && let Some(position) = tokens.next().and_then(|t| t.parse::<usize>().ok())
            && tokens.next() == Some("components")
            && let Some(component) = tokens.next()
            && let Some(&id) = ids.get(position)
        {
            let component = component.replace("~1", "/").replace("~0", "~");
            broken
                .entry((position, component))
                .or_insert((id, fault.message));
        }
    }
    for find in &mut finds {
        find.refused = broken.contains_key(&(find.position, find.component.clone()));
        broken.insert(
            (find.position, find.component.clone()),
            (find.id, NOT_FINITE.to_owned()),
        );
    }
    Unsaveable { finds, broken }
}

/// The most warnings a save gives for numbers it wrote as absent.
const LOST_SHOWN: usize = 8;

/// One warning per entity and component whose number that is not finite `written`, the saved
/// scene, holds as absent.
pub(crate) fn lost_numbers(written: &Scene, finds: &[NumberFind]) -> Vec<Diagnostic> {
    let lost: Vec<&NumberFind> = finds.iter().filter(|find| !find.refused).collect();
    let more = lost.len().saturating_sub(LOST_SHOWN);
    let mut warnings: Vec<Diagnostic> = lost
        .into_iter()
        .take(LOST_SHOWN)
        .map(|find| lost_number(written, find))
        .collect();
    if more > 0
        && let Some(last) = warnings.last_mut()
    {
        last.message.push_str(&format!(" (and {more} more)"));
    }
    warnings
}

/// The JSON Pointers of `fields` as field names, joined.
pub(crate) fn field_names(fields: &[String]) -> String {
    let names: Vec<String> = fields
        .iter()
        .map(|at| format!("`{}`", at.trim_start_matches('/').replace('/', ".")))
        .collect();
    names.join(", ")
}

fn lost_number(written: &Scene, find: &NumberFind) -> Diagnostic {
    let who = find.name.clone().unwrap_or_else(|| find.id.to_string());
    let component = &find.component;
    let message = if find.fields.is_empty() {
        format!("`{who}`: `{component}` holds a number that is not finite, saved as absent")
    } else {
        format!(
            "`{who}`: `{component}` {} is not a finite number and was saved as absent",
            field_names(&find.fields)
        )
    };
    let mut warning = Diagnostic::new(code::SCENE_SAVE_NUMBER_LOST, message)
        .with_help("set a finite number and save again; the running world still holds the value");
    let mut named = written
        .entities
        .iter()
        .enumerate()
        .filter(|(_, entity)| find.name.is_some() && entity.name == find.name);
    if let (Some((position, _)), None, Some(field)) =
        (named.next(), named.next(), find.fields.first())
    {
        let component = component.replace('~', "~0").replace('/', "~1");
        warning = warning.with_path(format!(
            "/entities/{position}/components/{component}{field}"
        ));
    }
    warning
}

/// What a load's words for the written text do not say: that `component`, on the live entity named
/// `name`, named an entity that no longer exists, which the save wrote as absent.
pub(crate) fn lost_reference(
    world: &World,
    registry: &Registry,
    component: &str,
    name: Option<&str>,
) -> Option<String> {
    // Without a name the entity cannot be told from another unnamed one.
    let name = name?;
    let info = registry.get(component)?;
    let set = SaveSet::of(world, registry);
    set.ids
        .iter()
        .filter(|&&id| {
            let held = world.get::<Name>(id).ok().flatten();
            held.map(|held| held.0.as_str()) == Some(name)
        })
        .find_map(|&id| {
            let value = info.serialize(world, id).ok().flatten()?;
            let field = info.entity_ref_sites(&value).into_iter().find(|field| {
                field.nullable
                    && crate::engine::ref_target(&value, field)
                        .is_some_and(|target| set.gone(world, target))
            })?;
            let field = field.suffix.trim_start_matches('/').replace('/', ".");
            Some(format!(
                "its `{field}` named an entity that no longer exists"
            ))
        })
}

/// One warning per instance a save writes as plain entities because an entry cannot hold a value of
/// one of its parts.
pub(crate) fn unsaveable_instances(world: &World, broken: &Broken) -> Vec<Diagnostic> {
    // In the order the flat scene has them: the first find names the warning.
    let mut instances: Vec<(&PrefabInstance, EntityId, &str, &str, usize)> = Vec::new();
    for ((_, component), (id, why)) in broken {
        let Ok(Some(held)) = world.get::<PrefabInstance>(*id) else {
            continue;
        };
        match instances.iter_mut().find(|(at, ..)| at.root == held.root) {
            Some((.., more)) => *more += 1,
            None => instances.push((held, *id, component, why, 0)),
        }
    }
    instances
        .into_iter()
        .map(|(held, id, component, why, more)| {
            let fault = if why == NOT_FINITE {
                format!("holds {why}")
            } else {
                format!("will not load: {why}")
            };
            let more = match more {
                0 => String::new(),
                n => format!(" (and {n} more)"),
            };
            Diagnostic::new(
                code::PREFAB_SAVED_UNPACKED,
                format!(
                    "`{}` was saved as plain entities, without its link to `{}`: `{component}` of \
                     its part `{}` {fault}{more}",
                    instance_name(world, id, Some(held)),
                    held.source,
                    held.part
                ),
            )
            .with_help(
                "repair the value and save again: the running world keeps the link, so that save \
                 writes the instance entry again",
            )
        })
        .collect()
}

/// The name of the instance `held`, from that of its part `id`; the part's own without one.
fn instance_name(world: &World, id: EntityId, held: Option<&PrefabInstance>) -> String {
    match world.get::<Name>(id) {
        Ok(Some(name)) => held
            .and_then(|held| name.0.strip_suffix(held.part.as_str())?.strip_suffix('/'))
            .unwrap_or(&name.0)
            .to_owned(),
        _ => id.to_string(),
    }
}

/// Whether `id` is a `SkinBone` part whose skin is gone.
pub(crate) fn lost_its_skin(world: &World, id: EntityId) -> bool {
    world
        .get::<SkinBone>(id)
        .ok()
        .flatten()
        .is_some_and(|bone| !world.is_alive(bone.skin))
}

/// The roots of the instances among `ids` that a save writes as plain entities, since an instance
/// entry cannot say what they hold: a part that lost its skin is saved without `SkinBone`, and a
/// switched ragdoll's parts follow a skin outside the instance.
pub(crate) fn unpacked_roots(world: &World, ids: &[EntityId]) -> BTreeSet<EntityId> {
    let mut roots: BTreeSet<EntityId> = ids
        .iter()
        .filter(|&&id| lost_its_skin(world, id))
        .filter_map(|&id| world.get::<PrefabInstance>(id).ok().flatten())
        .map(|held| held.root)
        .collect();
    roots.extend(switched_roots(world, ids));
    roots
}

/// The roots of the ragdolls a switch bound to a live skin: no member is the `$skin` part their
/// prefab ends on, and a part's `SkinBone.skin` is a live entity outside the instance. One with no
/// part named `<instance>/<part>` is left out: it collapses to plain entities that keep their
/// provenance.
fn switched_roots(world: &World, ids: &[EntityId]) -> BTreeSet<EntityId> {
    let held = |id: EntityId| world.get::<PrefabInstance>(id).ok().flatten();
    let mut bound: BTreeMap<EntityId, &str> = BTreeMap::new();
    for &id in ids {
        let Some(part) = held(id) else {
            continue;
        };
        let outside = world
            .get::<SkinBone>(id)
            .ok()
            .flatten()
            .is_some_and(|bone| {
                world.is_alive(bone.skin)
                    && held(bone.skin).is_none_or(|skin| skin.root != part.root)
            });
        if outside {
            bound.insert(part.root, &part.source);
        }
    }
    for &id in ids {
        if let Some(part) = held(id)
            && part.part == SKIN_PART
        {
            bound.remove(&part.root);
        }
    }
    let named: BTreeSet<EntityId> = ids
        .iter()
        .filter_map(|&id| {
            let part = held(id)?;
            let name = world.get::<Name>(id).ok().flatten()?;
            crate::collapse::instance_name(Some(&name.0), &part.part)?;
            Some(part.root)
        })
        .collect();
    bound.retain(|root, _| named.contains(root));
    let Some(library) = world.resource::<PrefabLibrary>() else {
        return BTreeSet::new();
    };
    bound
        .into_iter()
        .filter(|&(root, source)| library.last_part_is(root, source, SKIN_PART))
        .map(|(root, _)| root)
        .collect()
}

/// What a save of `world` loses with skins: one warning per instance it unpacks, for a removed
/// skin or a switched ragdoll's live one, and one per removed skin for the parts of no instance.
/// An instance [`unsaveable_instances`] already names for `broken` gets no live-skin warning.
pub(crate) fn lost_skins(world: &World, broken: &Broken) -> Vec<Diagnostic> {
    let ids: Vec<EntityId> = world
        .entities()
        .chain(world.presentation_entities())
        .collect();
    let unpacked = unpacked_roots(world, &ids);
    // Keyed by the instance's root, or else by the removed skin; in live order.
    let mut groups: Vec<((bool, EntityId), Vec<EntityId>)> = Vec::new();
    for &id in &ids {
        if !lost_its_skin(world, id) {
            continue;
        }
        let held = world.get::<PrefabInstance>(id).ok().flatten();
        let key = match held {
            Some(held) if unpacked.contains(&held.root) => (true, held.root),
            _ => match world.get::<SkinBone>(id) {
                Ok(Some(bone)) => (false, bone.skin),
                _ => continue,
            },
        };
        match groups.iter_mut().find(|(other, _)| *other == key) {
            Some((_, parts)) => parts.push(id),
            None => groups.push((key, vec![id])),
        }
    }
    let mut switched = switched_roots(world, &ids);
    for (id, _) in broken.values() {
        if let Ok(Some(held)) = world.get::<PrefabInstance>(*id) {
            switched.remove(&held.root);
        }
    }
    // An instance that also lost a part's skin has said so above.
    for ((instance, root), _) in &groups {
        if *instance {
            switched.remove(root);
        }
    }
    let live = switched
        .into_iter()
        .map(|root| live_skin_warning(world, &ids, root));
    groups
        .into_iter()
        .map(|((instance, _), parts)| lost_skin_warning(world, instance, &parts))
        .chain(live)
        .collect()
}

/// The warning for the switched ragdoll rooted at `root`, whose skin is alive.
fn live_skin_warning(world: &World, ids: &[EntityId], root: EntityId) -> Diagnostic {
    let parts: Vec<(EntityId, &PrefabInstance)> = ids
        .iter()
        .filter_map(|&id| Some((id, world.get::<PrefabInstance>(id).ok().flatten()?)))
        .filter(|(_, held)| held.root == root)
        .collect();
    let (first, held) = parts[0];
    let saved = match parts.len() {
        1 => "1 part was saved as a plain entity, without its".to_owned(),
        n => format!("{n} parts were saved as plain entities, without their"),
    };
    Diagnostic::new(
        code::PREFAB_SAVED_UNPACKED,
        format!(
            "the skin of `{}` is alive; {saved} link to \
             `{}`; joint limits without a `zero` are measured from the saved pose after a load",
            instance_name(world, first, Some(held)),
            held.source
        ),
    )
    .with_help(
        "this does not stop the file from loading; to keep the running ragdoll exactly, save it \
         with `engine.snapshot` and bring it back with `engine.restore`",
    )
}

fn lost_skin_warning(world: &World, instance: bool, parts: &[EntityId]) -> Diagnostic {
    let first = parts[0];
    let held = world.get::<PrefabInstance>(first).ok().flatten();
    let held = held.filter(|_| instance);
    let name = instance_name(world, first, held);
    let saved = match parts.len() {
        1 => "1 part was".to_owned(),
        n => format!("{n} parts were"),
    };
    let mut message = format!("the skin of `{name}` was removed: {saved} saved without `SkinBone`");
    if let Some(held) = held {
        let plain = match parts.len() {
            1 => "as a plain entity, without its",
            _ => "as plain entities, without their",
        };
        message.push_str(&format!(" {plain} link to `{}`", held.source));
    }
    Diagnostic::new(code::PREFAB_SAVED_UNPACKED, message).with_help(
        "this does not stop the file from loading; to save without this warning, remove the \
         parts together with the skin",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every rule names a component and fields of the kind it needs; the list grows on purpose.
    #[test]
    fn the_dead_reference_rules_fit_their_components() {
        let mut registry = crate::builtin_registry();
        crate::sequences::register(&mut registry).unwrap();
        for (name, rule, _) in &DEAD_REF_RULES {
            let info = registry.get(name).unwrap_or_else(|| panic!("no `{name}`"));
            let field = |suffix: &str| {
                info.entity_refs()
                    .iter()
                    .find(|field| field.suffix == suffix)
                    .unwrap_or_else(|| panic!("`{name}` has no reference at `{suffix}`"))
            };
            match *rule {
                DeadRef::DropEntity | DeadRef::DropComponent => {
                    assert!(info.entity_refs().iter().any(|f| !f.nullable), "{name}");
                }
                DeadRef::Clear { field: at } => assert!(field(at).nullable, "{name}"),
                DeadRef::LeaveOut { list } => {
                    field(&format!("{list}/*"));
                }
                DeadRef::GroupKey { field: at, with } => {
                    let key = field(at);
                    assert!(!key.nullable && !key.optional && key.allow_self, "{name}");
                    for path in with {
                        let property = path.trim_start_matches('/');
                        assert!(
                            info.schema()["properties"].get(property).is_some(),
                            "{name} {path}"
                        );
                    }
                }
            }
        }
        let mut names: Vec<&str> = DEAD_REF_RULES.iter().map(|(name, ..)| *name).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "CharacterMotorState",
                "CoverHolder",
                "IgnoreCollisions",
                "PairedAction",
                "SequenceBinding",
                "SequenceBound",
                "SightSampleRecord",
                "SkinBone",
                "StimulusRecord",
            ]
        );
    }
}
