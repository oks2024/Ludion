//! Scene bases (`base:`): the format key, `flatten_base`'s header and entity rules, references,
//! chains in subdirectories, composition with prefab expansion, the diagnostics and `locate`.

mod common;

use std::collections::BTreeMap;

use ludion_core::codes::code;
use ludion_core::diagnostics::Diagnostic;
use ludion_ecs::Registry;
use ludion_scene::{
    BasedScene, SceneOverride, apply_overrides, check, derive_scene, emit, expand, flatten_base,
};

fn registry() -> Registry {
    let mut registry = common::registry();
    registry.register::<ludion_ecs::Parent>("Parent").unwrap();
    registry.mark_sim_only("Health").unwrap();
    registry
}

const LAMP: &str = "\
format: 1
kind: prefab
entities:
  - name: post
    components:
      Health: 3
  - name: bulb
    components:
      Parent:
        index: 0
        generation: 0
";

struct Files(BTreeMap<&'static str, &'static str>);

impl Files {
    fn flatten(&self, path: &str, source: &str) -> Result<BasedScene, Vec<Diagnostic>> {
        let registry = registry();
        let scene = check(source, &registry).unwrap();
        flatten_base(&scene, path, &registry, &mut |key| {
            self.0
                .get(key)
                .map(|text| (*text).to_owned())
                .ok_or_else(|| format!("no file `{key}`"))
        })
    }
}

fn files(entries: &[(&'static str, &'static str)]) -> Files {
    Files(entries.iter().copied().collect())
}

fn names(based: &BasedScene) -> Vec<String> {
    based
        .scene
        .entities
        .iter()
        .map(|entity| entity.name.clone().unwrap_or_default())
        .collect()
}

fn reference(based: &BasedScene, entity: usize, component: &str) -> u64 {
    let (_, value) = based.scene.entities[entity]
        .components
        .iter()
        .find(|(name, _)| name == component)
        .unwrap();
    value["index"].as_u64().unwrap()
}

const COMMON: &str = "\
format: 1
name: common
generated_from: common.map.yaml
seed: 7
physics:
  space: planar
  gravity:
    - 0.0
    - -9.8
    - 0.0
render_layers:
  - name: ui
preload:
  - lamp.prefab.yaml
entities:
  - name: floor
    components:
      Transform:
        x: 0.0
        y: 0.0
        z: 0.0
  - name: wall
    components:
      Parent:
        index: 0
        generation: 0
";

#[test]
fn base_round_trips_after_name_and_holds_only_own_entities() {
    let source = "format: 1\nname: level\nbase: common.yaml\nentities:\n  - name: rock\n    components: {}\n";
    let scene = check(source, &registry()).unwrap();
    assert_eq!(scene.base.as_deref(), Some("common.yaml"));
    assert_eq!(scene.entities.len(), 1);
    assert_eq!(emit(&scene, &registry()), source);
}

#[test]
fn a_base_that_is_not_a_string_is_a_type_mismatch() {
    let found = check("format: 1\nbase: 3\nentities: []\n", &registry()).unwrap_err();
    assert_eq!(found[0].code, code::SCENE_TYPE_MISMATCH);
    assert_eq!(found[0].path.as_deref(), Some("/base"));
}

#[test]
fn flatten_puts_base_entities_before_own_with_ranges() {
    let fs = files(&[("common.yaml", COMMON)]);
    let based = fs
        .flatten(
            "level.yaml",
            "format: 1\nbase: common.yaml\nentities:\n  - name: rock\n    components: {}\n",
        )
        .unwrap();
    assert_eq!(names(&based), ["floor", "wall", "rock"]);
    assert_eq!(based.own, 2..3);
    assert_eq!(based.layers.len(), 1);
    assert_eq!(based.layers[0].path, "common.yaml");
    assert_eq!(based.layers[0].entries, 0..2);
    assert!(based.scene.base.is_none());
}

#[test]
fn a_scene_without_a_base_flattens_to_itself() {
    let based = Files(BTreeMap::new())
        .flatten(
            "a.yaml",
            "format: 1\nentities:\n  - name: x\n    components: {}\n",
        )
        .unwrap();
    assert!(based.layers.is_empty());
    assert_eq!(based.own, 0..1);
}

#[test]
fn omitted_header_keys_are_inherited_and_written_ones_replace_whole() {
    let fs = files(&[("common.yaml", COMMON)]);
    let inherited = fs
        .flatten("level.yaml", "format: 1\nbase: common.yaml\nentities: []\n")
        .unwrap();
    assert_eq!(inherited.scene.seed, Some(7));
    assert_eq!(
        inherited.scene.physics.as_ref().unwrap().gravity.unwrap()[1],
        -9.8
    );
    assert_eq!(inherited.scene.render_layers.len(), 1);
    assert_eq!(inherited.scene.preload, ["lamp.prefab.yaml"]);
    assert_eq!(inherited.scene.name, None);
    assert_eq!(inherited.scene.generated_from, None);

    let replaced = fs
        .flatten(
            "level.yaml",
            "format: 1\nname: level\nbase: common.yaml\nseed: 9\nphysics:\n  space: free\npreload:\n  - other.prefab.yaml\nentities: []\n",
        )
        .unwrap();
    assert_eq!(replaced.scene.seed, Some(9));
    let physics = replaced.scene.physics.as_ref().unwrap();
    assert_eq!(physics.gravity, None, "the whole block replaces");
    assert_eq!(
        replaced.scene.preload,
        ["lamp.prefab.yaml", "other.prefab.yaml"],
        "preload is the union"
    );
    assert_eq!(replaced.scene.render_layers.len(), 1, "still inherited");
    assert_eq!(replaced.scene.name.as_deref(), Some("level"));
}

#[test]
fn a_chained_base_in_a_subdirectory_resolves_paths_against_its_own_file() {
    let fs = files(&[
        (
            "shared/mid.yaml",
            "format: 1\nbase: ../common.yaml\nentities:\n  - name: crate\n    components:\n      Sprite:\n        texture: tex.png\n        layer: 0\n        visible: true\n",
        ),
        ("common.yaml", COMMON),
    ]);
    let based = fs
        .flatten(
            "levels/one.yaml",
            "format: 1\nbase: ../shared/mid.yaml\nentities:\n  - name: rock\n    components: {}\n",
        )
        .unwrap();
    assert_eq!(names(&based), ["floor", "wall", "crate", "rock"]);
    assert_eq!(based.own, 3..4);
    let paths: Vec<_> = based
        .layers
        .iter()
        .map(|l| (l.path.as_str(), l.entries.clone()))
        .collect();
    assert_eq!(paths, [("shared/mid.yaml", 2..3), ("common.yaml", 0..2)]);
    let sprite = &based.scene.entities[2].components[0].1;
    assert_eq!(sprite["texture"], "shared/tex.png");
    assert_eq!(based.scene.seed, Some(7), "inherited through the chain");
}

#[test]
fn own_references_shift_past_the_base_and_base_references_stay() {
    let fs = files(&[("common.yaml", COMMON)]);
    let source = "\
format: 1
base: common.yaml
entities:
  - name: a
    components: {}
  - name: b
    components:
      Parent:
        index: 0
        generation: 0
  - name: lamp-1
    prefab: lamp.prefab.yaml
    overrides:
      post:
        Parent:
          index: 1
          generation: 0
";
    let based = fs.flatten("level.yaml", source).unwrap();
    assert_eq!(
        reference(&based, 1, "Parent"),
        0,
        "a base reference is unchanged"
    );
    assert_eq!(reference(&based, 3, "Parent"), 2, "own 0 is combined 2");
    let instance = based.scene.entities[4].instance.as_deref().unwrap();
    let over = &instance.overrides["post"][0].1;
    assert_eq!(over["index"], 3, "an override reference shifts too");
}

#[test]
fn flatten_then_expand_expands_instances_of_the_base_and_the_derived_scene() {
    let fs = files(&[(
        "props/common.yaml",
        "format: 1\nentities:\n  - name: lamp-a\n    prefab: lamp.prefab.yaml\n",
    )]);
    let registry = registry();
    let based = fs
        .flatten(
            "levels/one.yaml",
            "format: 1\nbase: ../props/common.yaml\nentities:\n  - name: lamp-b\n    prefab: props/lamp.prefab.yaml\n",
        )
        .unwrap();
    // The base's `lamp.prefab.yaml` is rebased to content-root form.
    assert_eq!(
        based.scene.entities[0].instance.as_deref().unwrap().prefab,
        "props/lamp.prefab.yaml"
    );
    let expanded = expand(&based.scene, &registry, &mut |path| {
        assert_eq!(path, "props/lamp.prefab.yaml");
        Ok(LAMP.to_owned())
    })
    .unwrap();
    let flat: Vec<_> = expanded
        .scene
        .entities
        .iter()
        .map(|e| e.name.clone().unwrap())
        .collect();
    assert_eq!(
        flat,
        ["lamp-a/post", "lamp-a/bulb", "lamp-b/post", "lamp-b/bulb"]
    );
}

#[test]
fn a_loop_of_bases_is_l1852_with_its_chain() {
    let fs = files(&[
        ("a.yaml", "format: 1\nbase: b.yaml\nentities: []\n"),
        ("b.yaml", "format: 1\nbase: a.yaml\nentities: []\n"),
    ]);
    let found = fs
        .flatten("a.yaml", "format: 1\nbase: b.yaml\nentities: []\n")
        .unwrap_err();
    assert_eq!(found[0].code, code::SCENE_BASE_CYCLE);
    assert!(
        found[0].message.contains("a.yaml -> b.yaml -> a.yaml"),
        "{}",
        found[0].message
    );
    assert!(
        found[0].message.starts_with("in `b.yaml`"),
        "named by the level that read it"
    );

    let own = Files(BTreeMap::new())
        .flatten("self.yaml", "format: 1\nbase: self.yaml\nentities: []\n")
        .unwrap_err();
    assert_eq!(own[0].code, code::SCENE_BASE_CYCLE);
    assert!(own[0].message.contains("self.yaml -> self.yaml"));
}

#[test]
fn an_unreadable_base_is_l1853() {
    let missing = Files(BTreeMap::new())
        .flatten("a.yaml", "format: 1\nbase: gone.yaml\nentities: []\n")
        .unwrap_err();
    assert_eq!(missing[0].code, code::SCENE_BASE_UNRESOLVED);
    assert_eq!(missing[0].path.as_deref(), Some("/base"));
    assert!(missing[0].message.contains("no file `gone.yaml`"));
    for base in ["\"\"", "../outside.yaml"] {
        let source = format!("format: 1\nbase: {base}\nentities: []\n");
        let found = Files(BTreeMap::new())
            .flatten("a.yaml", &source)
            .unwrap_err();
        assert_eq!(found[0].code, code::SCENE_BASE_UNRESOLVED, "{base}");
    }
}

#[test]
fn a_base_that_is_not_a_scene_is_l1854_naming_its_kind() {
    let found = files(&[("lamp.prefab.yaml", LAMP)])
        .flatten(
            "a.yaml",
            "format: 1\nbase: lamp.prefab.yaml\nentities: []\n",
        )
        .unwrap_err();
    assert_eq!(found[0].code, code::SCENE_BASE_NOT_SCENE);
    assert!(found[0].message.contains("`prefab`"));
}

#[test]
fn a_broken_base_is_named_with_a_link_to_the_base_key() {
    let found = files(&[(
        "base.yaml",
        "format: 1\nentities:\n  - components:\n      Transform:\n        x: 1.0\n        yy: 2.0\n",
    )])
    .flatten("a.yaml", "format: 1\nbase: base.yaml\nentities: []\n")
    .unwrap_err();
    assert!(
        found[0].message.starts_with("in `base.yaml`: "),
        "{}",
        found[0].message
    );
    assert_eq!(
        found[0].path.as_deref(),
        Some("/entities/0/components/Transform")
    );
    assert_eq!(found[0].related.len(), 1);
    assert_eq!(found[0].related[0].path.as_deref(), Some("/base"));
}

#[test]
fn locate_maps_a_combined_pointer_into_the_file_that_wrote_it() {
    let fs = files(&[("common.yaml", COMMON)]);
    let based = fs
        .flatten(
            "level.yaml",
            "format: 1\nbase: common.yaml\nentities:\n  - name: rock\n    components: {}\n",
        )
        .unwrap();
    let own = based.locate(
        Diagnostic::new(code::SCENE_TYPE_MISMATCH, "boom").with_path("/entities/2/components/X"),
    );
    assert_eq!(own.path.as_deref(), Some("/entities/0/components/X"));
    assert_eq!(own.message, "boom");
    let inherited =
        based.locate(Diagnostic::new(code::SCENE_TYPE_MISMATCH, "boom").with_path("/entities/1"));
    assert_eq!(inherited.path.as_deref(), Some("/entities/1"));
    assert_eq!(inherited.message, "in `common.yaml`: boom");
    assert_eq!(inherited.related[0].path.as_deref(), Some("/base"));
    let header =
        based.locate(Diagnostic::new(code::SCENE_TYPE_MISMATCH, "boom").with_path("/seed"));
    assert_eq!(header.path.as_deref(), Some("/seed"));
}

#[test]
fn instances_named_alike_across_files_are_l1231_located() {
    let fs = files(&[(
        "common.yaml",
        "format: 1\nentities:\n  - name: lamp\n    prefab: lamp.prefab.yaml\n",
    )]);
    let found = fs
        .flatten(
            "level.yaml",
            "format: 1\nbase: common.yaml\nentities:\n  - name: pad\n    components: {}\n  - name: lamp\n    prefab: lamp.prefab.yaml\n",
        )
        .unwrap_err();
    assert_eq!(found[0].code, code::PREFAB_INSTANCE_STRUCTURE);
    assert_eq!(found[0].path.as_deref(), Some("/entities/1/name"));
}

#[test]
fn a_prefab_with_a_base_and_a_render_override_of_it_are_refused() {
    let found = ludion_scene::parse_prefab("format: 1\nkind: prefab\nbase: x.yaml\nentities: []\n");
    assert!(found.is_err(), "a prefab cannot carry `base:`");

    let mut scene = check("format: 1\nbase: a.yaml\nentities: []\n", &registry()).unwrap();
    let over = SceneOverride::parse("/base=b.yaml").unwrap();
    let refused = apply_overrides(&mut scene, &[over]).unwrap_err();
    assert!(
        refused[0].message.contains("overrides cannot write"),
        "{}",
        refused[0].message
    );
}

#[test]
fn a_base_preload_is_rebased_like_its_instances_prefab_paths() {
    let found = files(&[(
        "sub/base.yaml",
        "format: 1\npreload:\n  - x.prefab.yaml\nentities:\n  - name: x-1\n    prefab: x.prefab.yaml\n",
    )])
    .flatten("level.yaml", "format: 1\nbase: sub/base.yaml\nentities: []\n")
    .unwrap();
    assert_eq!(found.scene.preload, ["sub/x.prefab.yaml"]);
    let instance = found.scene.entities[0].instance.as_deref().unwrap();
    assert_eq!(instance.prefab, found.scene.preload[0]);
}

/// The mask a save would use: the base entries of `based` are inherited.
fn mask(based: &BasedScene) -> Vec<bool> {
    (0..based.scene.entities.len())
        .map(|i| i < based.own.start)
        .collect()
}

fn derive(
    based: &BasedScene,
    own: &ludion_scene::Scene,
) -> Result<ludion_scene::Scene, Vec<Diagnostic>> {
    let mut own_header = own.clone();
    own_header.entities.clear();
    derive_scene(
        &based.scene,
        &mask(based),
        &own_header,
        &based.header,
        "common.yaml",
        &registry(),
    )
}

#[test]
fn deriving_a_flattened_scene_reproduces_the_derived_file() {
    let fs = files(&[("common.yaml", COMMON)]);
    let source = "\
format: 1
base: common.yaml
entities:
  - name: a
    components:
      Parent:
        index: 1
        generation: 0
  - name: b
    components: {}
  - name: lamp-1
    prefab: lamp.prefab.yaml
    overrides:
      post:
        Parent:
          index: 0
          generation: 0
";
    let own = check(source, &registry()).unwrap();
    let based = fs.flatten("level.yaml", source).unwrap();
    assert_eq!(reference(&based, 2, "Parent"), 3, "shifted past the base");
    let derived = derive(&based, &own).unwrap();
    assert_eq!(derived, own);
    assert_eq!(emit(&derived, &registry()), source);
}

#[test]
fn a_reference_into_the_base_is_l1857_at_the_component() {
    let fs = files(&[("common.yaml", COMMON)]);
    let source = "format: 1\nbase: common.yaml\nentities:\n  - name: a\n    components: {}\n  - name: b\n    components: {}\n";
    let own = check(source, &registry()).unwrap();
    let mut based = fs.flatten("level.yaml", source).unwrap();
    // `b` (combined 3) is parented to the inherited `floor`, and an instance override to `wall`.
    based.scene.entities[3].components.push((
        "Parent".into(),
        serde_json::json!({"index": 0, "generation": 0}),
    ));
    let found = derive(&based, &own).unwrap_err();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].code, code::SCENE_BASE_INHERITED_REFERENCE);
    assert_eq!(
        found[0].path.as_deref(),
        Some("/entities/1/components/Parent")
    );

    let source = "format: 1\nbase: common.yaml\nentities:\n  - name: lamp-1\n    prefab: lamp.prefab.yaml\n    overrides:\n      post:\n        Parent:\n          index: 0\n          generation: 0\n";
    let own = check(source, &registry()).unwrap();
    let mut based = fs.flatten("level.yaml", source).unwrap();
    // The shifted override now names combined entry 2; point it at the inherited `wall` (1).
    let instance = based.scene.entities[2].instance.as_deref_mut().unwrap();
    instance.overrides.get_mut("post").unwrap()[0].1 =
        serde_json::json!({"index": 1, "generation": 0});
    let found = derive(&based, &own).unwrap_err();
    assert_eq!(
        found[0].path.as_deref(),
        Some("/entities/0/overrides/post/Parent")
    );
}

#[test]
fn header_keys_are_omitted_unless_written_or_changed() {
    let fs = files(&[("common.yaml", COMMON)]);
    let source =
        "format: 1\nbase: common.yaml\nseed: 7\nentities:\n  - name: a\n    components: {}\n";
    let own = check(source, &registry()).unwrap();
    let mut based = fs.flatten("level.yaml", source).unwrap();
    let derived = derive(&based, &own).unwrap();
    assert_eq!(
        derived.seed,
        Some(7),
        "an own-written seed stays though equal"
    );
    assert!(
        derived.physics.is_none(),
        "physics equal to the base's is omitted"
    );
    assert!(derived.render_layers.is_empty() && derived.preload.is_empty());

    based.scene.preload = vec!["extra.prefab.yaml".to_owned()];
    based.scene.physics.as_mut().unwrap().gravity = [0.0, -1.0, 0.0].into();
    let derived = derive(&based, &own).unwrap();
    assert_eq!(
        derived.preload,
        ["extra.prefab.yaml"],
        "a changed preload is written"
    );
    assert!(derived.physics.is_some(), "changed physics is written");
    assert_eq!(derived.base.as_deref(), Some("common.yaml"));
}

#[test]
fn preload_is_the_union_of_the_chain_deepest_first_without_duplicates() {
    let fs = files(&[
        (
            "a/root.yaml",
            "format: 1\npreload:\n  - one.prefab.yaml\n  - two.prefab.yaml\nentities: []\n",
        ),
        (
            "a/mid.yaml",
            "format: 1\nbase: root.yaml\npreload:\n  - three.prefab.yaml\n  - one.prefab.yaml\nentities: []\n",
        ),
    ]);
    let based = fs
        .flatten(
            "a/leaf.yaml",
            "format: 1\nbase: mid.yaml\npreload:\n  - two.prefab.yaml\n  - four.prefab.yaml\nentities: []\n",
        )
        .unwrap();
    assert_eq!(
        based.scene.preload,
        [
            "a/one.prefab.yaml",
            "a/two.prefab.yaml",
            "a/three.prefab.yaml",
            "two.prefab.yaml",
            "four.prefab.yaml"
        ],
        "bases are rebased to the content root; the started scene's own entries are as written"
    );
}

#[test]
fn saving_writes_only_own_preload_entries_and_round_trips() {
    let fs = files(&[(
        "common.yaml",
        "format: 1\npreload:\n  - lamp.prefab.yaml\nentities: []\n",
    )]);
    let source = "format: 1\nbase: common.yaml\npreload:\n  - mine.prefab.yaml\n  - lamp.prefab.yaml\n  - last.prefab.yaml\nentities: []\n";
    let own = check(source, &registry()).unwrap();
    let based = fs.flatten("level.yaml", source).unwrap();
    assert_eq!(
        based.scene.preload,
        ["lamp.prefab.yaml", "mine.prefab.yaml", "last.prefab.yaml"]
    );
    let derived = derive(&based, &own).unwrap();
    assert_eq!(
        derived.preload,
        ["mine.prefab.yaml", "last.prefab.yaml"],
        "an own entry the base already lists is dropped, the rest keep their order"
    );
    let again = fs
        .flatten("level.yaml", &ludion_scene::emit(&derived, &registry()))
        .unwrap();
    assert_eq!(again.scene.preload, based.scene.preload);
}
