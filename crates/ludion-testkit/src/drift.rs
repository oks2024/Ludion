//! [`assert_components_drift_safe`] — the drift-safety probe for snapshot migration.
//!
//! `engine.restore` fills a snapshot's added fields from serde defaults during migration (Phase 7
//! decision 3, `Plan/phase-7-designer-flow.md`): a `ludion dev` reload restarts the child on the
//! *new* code, so the snapshot it restores was taken against the *old* schema. That only works if a
//! component can deserialize with a field missing — a component with a field that has no
//! `#[serde(default)]` (and no hand-written `Deserialize` that supplies one) hard-fails the moment a
//! field is added to it, instead of migrating.
//!
//! This is a designed property, not an accident: [`assert_components_drift_safe`] probes every
//! component in a registry by building it from an empty JSON object `{}` — a stand-in for "every
//! field this component has today, plus one this version hasn't been written yet, absent." A
//! component that cannot build from `{}` cannot absorb a future field addition.
//!
//! # Identity/link components are exempt, by design
//!
//! Two built-ins are deliberately skipped outright: `Name` (a reserved, field-backed wrapper over a
//! bare `String` — not an object, so `{}` is a type mismatch, not a missing-field gap) and `Parent`
//! (a required [`EntityId`](ludion_core::ids::EntityId) reference). Both differ from an ordinary
//! value component in kind, not degree: they carry no data a scene author fills in incrementally,
//! only required identity. Giving `Parent`'s entity-reference field a default would not make it
//! drift-*safe* — it would make a corrupted or partial document silently resolve a link to entity
//! `(0, 0)`, a real entity, instead of failing loudly. That is exactly the "migration can bless
//! silent wrongness" risk this whole discipline exists to avoid, so it is excluded rather than
//! weakened.
//!
//! `Joint` carries the same two required `EntityId` references (`a`/`b`) plus a required `kind`, so
//! it cannot build from `{}` either — but unlike `Name`/`Parent` it also carries genuine value
//! fields (`anchor`, `collide`, each kind's `axis`/`limits`, `break_impulse`) that a future version
//! might extend, exactly the gap this probe exists to catch. Exempting it outright would blind the
//! probe to that; instead `probe_seed` gives it the smallest document that satisfies its required
//! fields, and everything past that must
//! still default. `JointMotor` is seeded the same way: its `target`, `stiffness` and `damping` are
//! required (there is no honest default drive), `max_force` and anything added later must default.
//! `JointPoses` and `PoseBlend` are seeded likewise: `stiffness`, `damping` and `poses`, and `pose` and
//! `weight`, are required (no honest default pose or weight), and anything added later must default.
//! `SkinBone` needs the same treatment: its `skin`/`bone` name a specific joint with no honest
//! default, so it is seeded rather than exempted, and anything added later must default.
//! `ParentJoint` is seeded for the same reason: its `joint` names a specific joint, and an empty
//! default name would load without error.
//! `SightTarget` is seeded likewise: its `class` names what the zones detect, with no honest default.
//! `StimulusRecord` is seeded too: its `perceiver`, `sense` and `last_position` are what every record
//! is written with, with no honest default. `NoiseZone`'s `shape` and `PendingNoise`'s noise fields
//! have no honest default either. `SightSampleRecord` needs its `perceiver` and `target`.
//! `PrefabInstance` is seeded the same way: its `source`, `part` and `root` are provenance
//! `spawn_prefab` always writes, with no honest default.
//! `Formation` is seeded too: its `layout` is the unit's shape, with no honest default.
//! `NavGroup` is seeded likewise: its `goal` is where the unit routes, with no honest default.
//! `Trail` needs its `tip` and `base` sockets: an entity pair with no honest default.
//! `UiDraggable`'s `payload` and `UiDropTarget`'s `accepts` name what is dragged and what is taken,
//! with no honest default. `UiValueStep`'s `target` names the value it steps.
//!
//! The same holds for every opt-in engine module (`formation`, `trail`, …): a test pins that a
//! registry with all of them registered passes, so a new module's component must be seeded here.

use serde_json::{Value, json};

use ludion_ecs::{Registry, World};

/// Registered names of components structurally exempt from the drift-safety probe (see the [module
/// docs](self)): identity/link types with no value fields at all, not value bags with fields a
/// future scene might add to.
const IDENTITY_EXEMPT: &[&str] = &["Name", "Parent"];

/// The JSON every component is probed from: `{}` for everything but the components with required
/// fields and no honest default, which get the smallest valid document (see the [module
/// docs](self)).
fn probe_seed(name: &str) -> Value {
    match name {
        "Joint" => json!({
            "a": { "index": 0, "generation": 0 },
            "b": { "index": 1, "generation": 0 },
            "kind": { "fixed": {} },
        }),
        "JointMotor" => json!({ "target": [0.0], "stiffness": 0.0, "damping": 0.0 }),
        "JointPoses" => json!({ "stiffness": 0.0, "damping": 0.0, "poses": {} }),
        "PoseBlend" => json!({ "pose": "p", "weight": 0.0 }),
        "SkinBone" => json!({ "skin": { "index": 0, "generation": 0 }, "bone": "b" }),
        "ParentJoint" => json!({ "joint": "j" }),
        "UiWorldAnchor" => json!({ "target": { "index": 0, "generation": 0 } }),
        "UiValueStep" => json!({ "target": { "index": 0, "generation": 0 } }),
        "SightTarget" => json!({ "class": "c" }),
        "RenderView" => json!({ "name": "v" }),
        "PostProfile" => json!({ "name": "p" }),
        "RenderLayers" => json!({ "layers": ["l"] }),
        "IgnoreCollisions" => json!({ "with": [{ "index": 0, "generation": 0 }] }),
        "StimulusRecord" => json!({
            "perceiver": { "index": 0, "generation": 0 },
            "sense": "sight",
            "last_position": [0.0, 0.0, 0.0],
        }),
        "SightSampleRecord" => json!({
            "perceiver": { "index": 0, "generation": 0 },
            "target": { "index": 0, "generation": 0 },
        }),
        "NoiseZone" => json!({ "shape": { "sphere": { "radius": 1.0 } } }),
        "AudioZone" => json!({ "shape": { "sphere": { "radius": 1.0 } } }),
        "MeleeSwing" => json!({
            "shape": { "sphere": { "radius": 1.0 } },
            "pose": { "arc": { "from_deg": 0.0, "to_deg": 0.0, "ticks": 1 } },
        }),
        "PairedAction" => json!({
            "document": "d", "action": "a", "role": "r",
            "reference": { "index": 0, "generation": 0 }, "started": 0,
        }),
        "PendingNoise" => json!({
            "id": 0,
            "at": [0.0, 0.0, 0.0],
            "radius": 1.0,
            "loudness": 1.0,
            "kind": "k",
        }),
        "PrefabInstance" => json!({
            "source": "p.prefab.yaml",
            "part": "a",
            "root": { "index": 0, "generation": 0 },
        }),
        "Formation" => json!({ "layout": { "block": { "files": 1 } } }),
        "NavGroup" => json!({ "goal": { "at": [0.0, 0.0, 0.0] } }),
        "Trail" => json!({
            "tip": { "index": 0, "generation": 0 },
            "base": { "index": 1, "generation": 0 },
        }),
        "UiDraggable" => json!({ "payload": "p" }),
        "UiDropTarget" => json!({ "accepts": ["p"] }),
        _ => json!({}),
    }
}

/// Asserts that every component in `registry` can be built from an empty JSON object `{}` — the
/// drift-safety property snapshot migration depends on (see the [module docs](self)).
///
/// Call this once per registry, typically in its own `#[test]` fn, so a new component that forgets
/// `#[serde(default)]` on a field fails fast and by name, instead of surfacing later as an opaque
/// `L3016` during a `ludion dev` reload.
///
/// # Example
///
/// ```
/// use ludion_engine::builtin_registry;
/// use ludion_testkit::assert_components_drift_safe;
///
/// assert_components_drift_safe(&builtin_registry());
/// ```
///
/// A component missing the discipline panics, naming the field to fix:
///
/// ```should_panic
/// use ludion_ecs::Registry;
/// use ludion_testkit::assert_components_drift_safe;
/// use schemars::JsonSchema;
/// use serde::{Deserialize, Serialize};
///
/// #[derive(Serialize, Deserialize, JsonSchema, Clone)]
/// struct Health {
///     hp: u32, // no `#[serde(default)]` — cannot build from `{}`
/// }
///
/// let mut registry = Registry::new();
/// registry.register::<Health>("Health").unwrap();
/// assert_components_drift_safe(&registry); // panics: `Health` is not drift-safe
/// ```
///
/// # Panics
/// If any component fails to deserialize from its `probe_seed` (`{}` unless the module docs name a
/// seed). The panic message names every offending component (with its serde error) and states the
/// fix: give every field past the seed `#[serde(default)]` (or a `Default` impl backing a
/// hand-written `Deserialize`).
pub fn assert_components_drift_safe(registry: &Registry) {
    let mut failures: Vec<String> = Vec::new();
    for info in registry.iter() {
        if IDENTITY_EXEMPT.contains(&info.name()) {
            continue;
        }
        let mut world = World::new();
        let entity = world.spawn();
        if let Err(err) = info.deserialize_insert(&probe_seed(info.name()), &mut world, entity) {
            failures.push(format!("  - `{}`: {err}", info.name()));
        }
    }
    if !failures.is_empty() {
        panic!(
            "the following components cannot be built from their drift-safety probe seed, so they \
             cannot absorb a future added field during snapshot restore migration:\n{}\n\nfix: give \
             every field past the seed `#[serde(default)]` (or back the component with a `Default` \
             impl and a matching `Deserialize`), so a snapshot taken before the field existed still \
             restores.",
            failures.join("\n")
        );
    }
}

/// Asserts that every entity-reference field of every component in `registry` carries the
/// `EntityRefSchema` / `EntityRefSelfSchema` marker (both are in `ludion::prelude`).
///
/// An `EntityId` field borrows a proxy schema through `#[schemars(with = …)]`; one that is left as
/// a plain `{index, generation}` struct (or sits in a list or map) is invisible to `scene.check`'s
/// range check and to `scene.save`'s remap, and nothing else reports it. This compares each
/// component's `{index, generation}` shapes ([`ludion_ecs::entity_ref_shapes`]) with the fields the
/// registry derived from the marker ([`ComponentInfo::entity_refs`](ludion_ecs::ComponentInfo::entity_refs)).
///
/// # Example
///
/// ```
/// use ludion_engine::builtin_registry;
/// use ludion_testkit::assert_entity_refs_marked;
///
/// assert_entity_refs_marked(&builtin_registry());
/// ```
///
/// A hand-written reference shape panics, naming the component and the suffix to mark:
///
/// ```should_panic
/// use ludion_ecs::Registry;
/// use ludion_testkit::assert_entity_refs_marked;
/// use schemars::JsonSchema;
/// use serde::{Deserialize, Serialize};
///
/// #[derive(Serialize, Deserialize, JsonSchema, Clone)]
/// struct Id {
///     index: u32,
///     generation: u32,
/// }
///
/// #[derive(Serialize, Deserialize, JsonSchema, Clone)]
/// struct Leash {
///     holder: Id, // not `#[schemars(with = "EntityRefSchema")]`
/// }
///
/// let mut registry = Registry::new();
/// registry.register::<Leash>("Leash").unwrap();
/// assert_entity_refs_marked(&registry); // panics: `Leash` holds an unmarked reference at `/holder`
/// ```
///
/// # Panics
/// If any component holds an entity-reference shape its registry entry does not mark. The message
/// names each component and the unmarked suffixes, and states the fix.
pub fn assert_entity_refs_marked(registry: &Registry) {
    let mut failures: Vec<String> = Vec::new();
    for info in registry.iter() {
        let marked: std::collections::BTreeSet<&str> = info
            .entity_refs()
            .iter()
            .map(|field| field.suffix.as_str())
            .collect();
        let unmarked: Vec<String> = ludion_ecs::entity_ref_shapes(info.schema())
            .into_iter()
            .filter(|suffix| !marked.contains(suffix.as_str()))
            .collect();
        if !unmarked.is_empty() {
            failures.push(format!(
                "  - `{}` holds an entity reference at {} that is not marked",
                info.name(),
                unmarked.join(", ")
            ));
        }
    }
    if !failures.is_empty() {
        panic!(
            "these components hold entity references the engine cannot see, so scene.check's range \
             check and scene.save's remap skip them:\n{}\n\nfix: mark each field with \
             `#[schemars(with = \"EntityRefSchema\")]` (or `EntityRefSelfSchema`, or \
             `Option<…>` of either), both in `ludion::prelude`. A list, map or tuple of references \
             is not supported: hold each in its own field.",
            failures.join("\n")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct DriftSafe {
        #[serde(default)]
        #[allow(dead_code)]
        hp: u32,
    }

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct DriftUnsafe {
        #[allow(dead_code)]
        hp: u32,
    }

    #[test]
    fn passes_for_an_all_defaulted_registry() {
        let mut registry = Registry::new();
        registry.register::<DriftSafe>("DriftSafe").unwrap();
        assert_components_drift_safe(&registry);
    }

    #[test]
    #[should_panic(expected = "`DriftUnsafe`")]
    fn panics_naming_the_offending_component() {
        let mut registry = Registry::new();
        registry.register::<DriftUnsafe>("DriftUnsafe").unwrap();
        assert_components_drift_safe(&registry);
    }

    #[test]
    fn builtin_registry_is_drift_safe() {
        assert_components_drift_safe(&ludion_engine::builtin_registry());
    }

    type RegisterFn = fn(&mut Registry) -> Result<(), ludion_core::diagnostics::Diagnostic>;

    /// Every opt-in engine module a game can register on top of `builtin_registry()`.
    const OPT_IN_MODULES: &[(&str, RegisterFn)] = &[
        ("ai_levels", ludion_engine::ai_levels::register),
        ("attack_places", ludion_engine::attack_places::register),
        ("formation", ludion_engine::formation::register),
        ("surface_ribbon", ludion_engine::surface_ribbon::register),
        ("target_assist", ludion_engine::target_assist::register),
        ("trail", ludion_engine::trail::register),
    ];

    fn every_module_registry() -> Registry {
        let mut registry = ludion_engine::builtin_registry();
        for (name, register) in OPT_IN_MODULES {
            register(&mut registry).unwrap_or_else(|err| panic!("registering `{name}`: {err:?}"));
        }
        registry
    }

    /// A new opt-in module in `ludion-engine` must join [`OPT_IN_MODULES`], or its components
    /// escape the probe.
    #[test]
    fn every_engine_register_fn_is_in_the_opt_in_list() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ludion-engine/src");
        let mut missing = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            if !source.contains("pub fn register(registry: &mut Registry)") {
                continue;
            }
            let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
            if !OPT_IN_MODULES.iter().any(|(name, _)| *name == stem) {
                missing.push(stem);
            }
        }
        assert!(
            missing.is_empty(),
            "ludion-engine modules with `pub fn register` missing from OPT_IN_MODULES in \
             ludion-testkit/src/drift.rs: {missing:?} — add them there so the drift probe covers \
             their components"
        );
    }

    #[test]
    fn every_engine_module_registry_is_drift_safe() {
        let registry = every_module_registry();
        assert_components_drift_safe(&registry);
        assert_entity_refs_marked(&registry);
    }

    #[test]
    fn builtin_registry_marks_every_entity_reference() {
        assert_entity_refs_marked(&ludion_engine::builtin_registry());
    }

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Id {
        index: u32,
        generation: u32,
    }

    fn unmarked_panics<T: ludion_ecs::Component + Clone>() -> String {
        let mut registry = Registry::new();
        registry.register::<T>("Holder").unwrap();
        let caught = std::panic::catch_unwind(|| assert_entity_refs_marked(&registry))
            .expect_err("an unmarked reference must panic");
        caught
            .downcast_ref::<String>()
            .cloned()
            .expect("a formatted message")
    }

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct InField {
        holder: Id,
    }
    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct InVec {
        holders: Vec<Id>,
    }
    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct InMap {
        holders: std::collections::BTreeMap<String, Id>,
    }
    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct InTuple {
        pair: (u32, Id),
    }

    #[test]
    fn an_unmarked_proxy_panics_in_a_field_a_list_a_map_and_a_tuple() {
        assert!(
            unmarked_panics::<InField>().contains("`Holder` holds an entity reference at /holder")
        );
        assert!(unmarked_panics::<InVec>().contains("/holders/*"));
        assert!(unmarked_panics::<InMap>().contains("/holders/*"));
        assert!(unmarked_panics::<InTuple>().contains("/pair/1"));
    }

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Marked {
        #[schemars(with = "ludion_ecs::EntityRefSchema")]
        holder: ludion_core::ids::EntityId,
        #[schemars(with = "Option<ludion_ecs::EntityRefSelfSchema>")]
        maybe: Option<ludion_core::ids::EntityId>,
    }

    #[test]
    fn marked_fields_pass() {
        let mut registry = Registry::new();
        registry.register::<Marked>("Marked").unwrap();
        assert_entity_refs_marked(&registry);
    }

    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Slot {
        #[schemars(with = "Option<ludion_ecs::EntityRefSchema>")]
        who: Option<ludion_core::ids::EntityId>,
    }
    #[derive(Serialize, Deserialize, JsonSchema, Clone)]
    struct Roster {
        #[schemars(with = "ludion_ecs::EntityRefCollection<Vec<Slot>>")]
        slots: Vec<Slot>,
    }

    /// The shape walk records `/*` under a list, which the pattern suffix of a sanctioned
    /// collection matches, so a marked collection is not reported as unmarked.
    #[test]
    fn a_sanctioned_collection_pattern_matches_the_shape_suffix() {
        let mut registry = Registry::new();
        registry.register::<Roster>("Roster").unwrap();
        assert_eq!(
            ludion_ecs::entity_ref_shapes(registry.get("Roster").unwrap().schema()),
            ["/slots/*/who"]
        );
        assert_entity_refs_marked(&registry);
    }
}
