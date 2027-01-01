//! The machine-readable protocol schema and its stable [`schema_hash`].
//!
//! Every wire type in this crate derives [`schemars::JsonSchema`]; [`protocol_schema`] assembles them
//! into one deterministic JSON document, and [`schema_hash`] is the XXH3-64 of its canonical bytes.
//! The hash is announced in the [handshake](crate::handshake::ServerHello) so a client generated from
//! a stale schema detects the drift at connect time, and CI regenerates the document to fail on any
//! uncommitted change (engine-architecture.md §6, risk register #4).
//!
//! Determinism: `serde_json`'s `preserve_order` feature keeps object keys in insertion order, but the
//! document is additionally **canonicalized** — every object's keys are sorted recursively (array
//! order, which is semantic in JSON Schema, is preserved) — so the exact bytes do not depend on the
//! order `schemars` happens to emit definitions in. [`schema_document`] is that canonical string, and
//! it is what [`schema_hash`] hashes and what the committed snapshot test compares against.

use schemars::JsonSchema;
use serde_json::{Map, Value};

use crate::WireHash;
use crate::command::Command;
use crate::envelope::{EventMessage, Request, Response};
use crate::handshake::{Hello, ServerHello};
use crate::response::ResponseBody;

/// Builds the full protocol schema as one canonical JSON value.
///
/// The document names the protocol version and the JSON Schema of every wire type: the request /
/// response / event envelopes, the [`Command`] / [`ResponseBody`] / [`Event`](crate::Event) bodies,
/// the handshake messages, and the binary frame header.
///
/// # Example
/// ```
/// let schema = ludion_protocol::schema::protocol_schema();
/// assert_eq!(schema["protocol_version"], serde_json::json!(1));
/// assert!(schema["command"].is_object());
/// ```
pub fn protocol_schema() -> Value {
    let mut root = Map::new();
    root.insert(
        "protocol_version".into(),
        Value::from(crate::PROTOCOL_VERSION),
    );
    root.insert("request".into(), schema_of::<Request>());
    root.insert("response".into(), schema_of::<Response>());
    root.insert("event".into(), schema_of::<EventMessage>());
    root.insert("command".into(), schema_of::<Command>());
    root.insert("response_body".into(), schema_of::<ResponseBody>());
    root.insert("hello".into(), schema_of::<Hello>());
    root.insert("server_hello".into(), schema_of::<ServerHello>());
    root.insert(
        "frame_header".into(),
        schema_of::<crate::frame::FrameHeader>(),
    );
    canonicalize(Value::Object(root))
}

/// The canonical protocol schema as a pretty-printed, newline-terminated string.
///
/// This exact byte string is what [`schema_hash`] hashes and what the committed snapshot test
/// asserts against, so the two can never disagree.
pub fn schema_document() -> String {
    let mut s = serde_json::to_string_pretty(&protocol_schema())
        .expect("the protocol schema always serializes");
    s.push('\n');
    s
}

/// The XXH3-64 of the canonical [`schema_document`] bytes, as a 16-hex [`WireHash`].
///
/// # Example
/// ```
/// let a = ludion_protocol::schema::schema_hash();
/// let b = ludion_protocol::schema::schema_hash();
/// assert_eq!(a, b); // stable across calls
/// assert_eq!(a.to_string().len(), 16);
/// ```
pub fn schema_hash() -> WireHash {
    WireHash::of_bytes(schema_document().as_bytes())
}

/// Schema keys that tell an editor how to show a field and say nothing about the data's shape, so no
/// replay or save hash reads them. A key that changes what a value may be does not belong here.
///
/// # Example
/// ```
/// use ludion_protocol::schema::{FIELD_INFO_KEYS, strip_inert};
///
/// let annotated = serde_json::json!({"type": "number", "x-unit": "m"});
/// assert!(FIELD_INFO_KEYS.contains(&"x-unit"));
/// assert_eq!(strip_inert(annotated), serde_json::json!({"type": "number"}));
/// ```
pub const FIELD_INFO_KEYS: [&str; 5] = [
    "x-unit",
    "x-asset-kind",
    "x-values",
    "x-group",
    "x-engine-written",
];

/// Removes from a JSON Schema value, recursively, the keywords that say nothing about the data's
/// shape: the prose `description` and `title`, and [`FIELD_INFO_KEYS`]. An object holding nothing
/// but field information becomes `true`, the schema of free JSON that it annotates.
///
/// Only schema keywords go: under `properties`, `$defs`, `definitions`, `patternProperties` and
/// `dependentSchemas` the keys are *names* (a parameter called `description` survives), and the
/// instance data under `default`, `examples`, `const` and `enum` is never touched.
pub fn strip_inert(value: Value) -> Value {
    const NAME_MAPS: [&str; 5] = [
        "properties",
        "$defs",
        "definitions",
        "patternProperties",
        "dependentSchemas",
    ];
    const DATA: [&str; 4] = ["default", "examples", "const", "enum"];
    match value {
        Value::Object(map)
            if !map.is_empty() && map.keys().all(|k| FIELD_INFO_KEYS.contains(&k.as_str())) =>
        {
            Value::Bool(true)
        }
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(k, _)| {
                    k != "description" && k != "title" && !FIELD_INFO_KEYS.contains(&k.as_str())
                })
                .map(|(k, v)| {
                    let v = if DATA.contains(&k.as_str()) {
                        v
                    } else if NAME_MAPS.contains(&k.as_str()) {
                        match v {
                            Value::Object(names) => Value::Object(
                                names
                                    .into_iter()
                                    .map(|(n, s)| (n, strip_inert(s)))
                                    .collect(),
                            ),
                            other => other,
                        }
                    } else {
                        strip_inert(v)
                    };
                    (k, v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(strip_inert).collect()),
        other => other,
    }
}

/// The XXH3-64 of a value's canonical (key-sorted, compact) JSON bytes.
pub fn canonical_hash(value: &Value) -> WireHash {
    let bytes =
        serde_json::to_vec(&canonicalize(value.clone())).expect("a JSON value always serializes");
    WireHash::of_bytes(&bytes)
}

/// Narrows a schema holding [`Command`] (as its root, or as `$defs.Command`) to what a replay may
/// hold: the entries of [`Command::REPLAYED`] and the definitions still reachable from the root. An
/// entry with no readable method stays, so an unknown shape moves a hash instead of hiding from it.
///
/// # Example
/// ```
/// use ludion_protocol::Command;
/// use ludion_protocol::schema::{keep_replayed_commands, schema_of};
///
/// let narrow = keep_replayed_commands(schema_of::<Command>());
/// assert!(narrow["$defs"]["ComponentSetParams"].is_object());
/// assert!(narrow["$defs"]["QueryEntitiesParams"].is_null());
/// ```
pub fn keep_replayed_commands(mut schema: Value) -> Value {
    let command = if schema.pointer("/$defs/Command").is_some() {
        schema.pointer_mut("/$defs/Command")
    } else {
        Some(&mut schema)
    };
    if let Some(entries) = command
        .and_then(|c| c.get_mut("oneOf"))
        .and_then(Value::as_array_mut)
    {
        entries.retain(|entry| {
            entry
                .pointer("/properties/method/const")
                .and_then(Value::as_str)
                .is_none_or(|method| Command::REPLAYED.contains(&method))
        });
    }
    prune_defs(&mut schema);
    schema
}

/// Drops the root `$defs` that nothing outside them reaches.
fn prune_defs(schema: &mut Value) {
    fn collect<'a>(value: &'a Value, names: &mut Vec<&'a str>) {
        match value {
            Value::Object(map) => {
                for (key, v) in map {
                    match v.as_str().and_then(|r| r.strip_prefix("#/$defs/")) {
                        Some(name) if key == "$ref" => names.push(name),
                        _ => collect(v, names),
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|v| collect(v, names)),
            _ => {}
        }
    }
    let Some(root) = schema.as_object_mut() else {
        return;
    };
    let Some(Value::Object(mut defs)) = root.remove("$defs") else {
        return;
    };
    let mut pending = Vec::new();
    collect(schema, &mut pending);
    let mut pending: Vec<String> = pending.into_iter().map(String::from).collect();
    let mut kept = Map::new();
    while let Some(name) = pending.pop() {
        if let Some(def) = defs.remove(&name) {
            let mut names = Vec::new();
            collect(&def, &mut names);
            pending.extend(names.into_iter().map(String::from));
            kept.insert(name, def);
        }
    }
    schema["$defs"] = Value::Object(kept);
}

/// The hash of what a replay holds of the wire's commands: the schema of [`Command`] narrowed by
/// [`keep_replayed_commands`], with [`strip_inert`] applied. A new method, reply, event or parameter
/// of a command no replay holds does not move it; a change to a recorded command's parameters does.
/// What a replay header records (`schema_hash`).
///
/// # Example
/// ```
/// let a = ludion_protocol::schema::replay_schema_hash();
/// assert_eq!(a, ludion_protocol::schema::replay_schema_hash());
/// ```
pub fn replay_schema_hash() -> WireHash {
    replay_schema_hash_of(schema_of::<Command>())
}

/// [`replay_schema_hash`] over a given [`Command`] schema.
///
/// # Example
/// ```
/// use ludion_protocol::Command;
/// use ludion_protocol::schema::{replay_schema_hash, replay_schema_hash_of, schema_of};
///
/// assert_eq!(replay_schema_hash_of(schema_of::<Command>()), replay_schema_hash());
/// ```
pub fn replay_schema_hash_of(command_schema: Value) -> WireHash {
    canonical_hash(&strip_inert(keep_replayed_commands(command_schema)))
}

/// The canonical JSON Schema of a [`ReplayRecord`](crate::replay::ReplayRecord), its embedded
/// commands narrowed by [`keep_replayed_commands`]: the wire half of a replay's content.
pub fn replay_record_schema() -> Value {
    canonicalize(keep_replayed_commands(schema_of::<
        crate::replay::ReplayRecord,
    >()))
}

/// The JSON Schema of `T` as a value.
pub fn schema_of<T: JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T))
        .expect("a schemars JSON Schema always serializes to a JSON value")
}

/// Recursively sorts every object's keys (arrays keep their order). This makes the serialized bytes
/// independent of the order `schemars` emits keys/definitions in, so the hash and snapshot are stable.
fn canonicalize(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> =
                map.into_iter().map(|(k, v)| (k, canonicalize(v))).collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize).collect()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_is_canonical_and_stable() {
        let a = schema_document();
        let b = schema_document();
        assert_eq!(a, b);

        // Every object's keys are sorted (canonical form).
        fn keys_sorted(v: &Value) -> bool {
            match v {
                Value::Object(map) => {
                    let keys: Vec<&String> = map.keys().collect();
                    let mut sorted = keys.clone();
                    sorted.sort();
                    keys == sorted && map.values().all(keys_sorted)
                }
                Value::Array(items) => items.iter().all(keys_sorted),
                _ => true,
            }
        }
        assert!(keys_sorted(&protocol_schema()));
    }

    #[test]
    fn hash_matches_the_document_bytes() {
        assert_eq!(
            schema_hash(),
            WireHash::of_bytes(schema_document().as_bytes())
        );
    }

    #[test]
    fn document_names_every_section() {
        let schema = protocol_schema();
        for section in [
            "protocol_version",
            "request",
            "response",
            "event",
            "command",
            "response_body",
            "hello",
            "server_hello",
            "frame_header",
        ] {
            assert!(schema.get(section).is_some(), "missing section {section}");
        }
    }

    #[test]
    fn strip_inert_keeps_names_and_data() {
        let schema = serde_json::json!({
            "title": "T", "description": "doc",
            "properties": {
                "description": {"description": "a param named description", "type": "string"},
                "title": {"type": "string", "default": {"description": "kept"}}
            }
        });
        let stripped = strip_inert(schema);
        assert_eq!(
            stripped,
            serde_json::json!({
                "properties": {
                    "description": {"type": "string"},
                    "title": {"type": "string", "default": {"description": "kept"}}
                }
            })
        );
    }

    #[test]
    fn doc_only_difference_hashes_equal_and_new_property_differs() {
        let a = serde_json::json!({"properties": {"x": {"type": "u32", "description": "one"}}});
        let b = serde_json::json!({"properties": {"x": {"type": "u32", "description": "two"}}});
        let c = serde_json::json!({"properties": {"x": {"type": "u32"}, "y": {"type": "u32"}}});
        let h = |v: &Value| canonical_hash(&strip_inert(v.clone()));
        assert_eq!(h(&a), h(&b));
        assert_ne!(h(&a), h(&c));
    }

    #[test]
    fn full_hash_still_sees_descriptions() {
        assert!(schema_document().contains("\"description\""));
        assert_eq!(replay_schema_hash(), replay_schema_hash());
    }

    #[test]
    fn every_params_type_denies_unknown_fields() {
        let schema = schema_of::<Command>();
        let defs = schema["$defs"]
            .as_object()
            .expect("command schema has $defs");
        let strict = |def: &Value| def["additionalProperties"] == Value::Bool(false);
        let mut checked = 0;
        for (name, def) in defs {
            if name == "SubscribeMode" {
                let members = def["oneOf"].as_array().expect("SubscribeMode is a oneOf");
                assert!(
                    members.iter().all(strict),
                    "SubscribeMode member accepts unknown fields"
                );
            } else if name.ends_with("Params") || name == "Placement" || name == "ViewPose" {
                assert!(
                    strict(def),
                    "{name} must carry #[serde(deny_unknown_fields)]"
                );
            } else {
                continue;
            }
            checked += 1;
        }
        assert!(checked >= 33, "expected every params type, saw {checked}");
    }

    /// The `Command` node of a `Command` or a `ReplayRecord` schema.
    fn command_node(schema: &mut Value) -> &mut Value {
        if schema.pointer("/$defs/Command").is_some() {
            &mut schema["$defs"]["Command"]
        } else {
            schema
        }
    }

    fn entries(schema: &mut Value) -> &mut Vec<Value> {
        command_node(schema)["oneOf"]
            .as_array_mut()
            .expect("Command is a oneOf")
    }

    fn method(entry: &Value) -> &str {
        entry["properties"]["method"]["const"]
            .as_str()
            .expect("an entry names its method")
    }

    fn command_and_record() -> [Value; 2] {
        [
            schema_of::<Command>(),
            schema_of::<crate::replay::ReplayRecord>(),
        ]
    }

    fn narrow_hash(schema: &Value) -> WireHash {
        replay_schema_hash_of(schema.clone())
    }

    fn whole_hash(schema: &Value) -> WireHash {
        canonical_hash(&strip_inert(schema.clone()))
    }

    fn add_property(schema: &mut Value, def: &str) {
        let properties = schema["$defs"][def]["properties"]
            .as_object_mut()
            .unwrap_or_else(|| panic!("{def} has properties"));
        properties.insert("added".into(), serde_json::json!({"type": "boolean"}));
    }

    #[test]
    fn unrelated_additions_do_not_move_the_replay_hash() {
        let new_method = |schema: &mut Value| {
            schema["$defs"]["AssetListParams"] = serde_json::json!({"type": "object"});
            entries(schema).push(serde_json::json!({
                "type": "object",
                "properties": {
                    "method": {"type": "string", "const": "asset.list"},
                    "params": {"$ref": "#/$defs/AssetListParams"}
                }
            }));
        };
        let query = |schema: &mut Value| add_property(schema, "QueryEntitiesParams");
        let view = |schema: &mut Value| add_property(schema, "ViewPose");
        let edits: [&dyn Fn(&mut Value); 3] = [&new_method, &query, &view];
        for base in command_and_record() {
            for edit in edits {
                let mut edited = base.clone();
                edit(&mut edited);
                assert_ne!(
                    whole_hash(&edited),
                    whole_hash(&base),
                    "the edit did nothing"
                );
                assert_eq!(narrow_hash(&edited), narrow_hash(&base));
            }
        }
    }

    #[test]
    fn recorded_changes_move_the_replay_hash() {
        let set = |schema: &mut Value| add_property(schema, "ComponentSetParams");
        let placement = |schema: &mut Value| add_property(schema, "Placement");
        let retyped = |schema: &mut Value| {
            let ticks = &mut schema["$defs"]["SimStepParams"]["properties"]["ticks"];
            assert!(ticks.is_object(), "SimStepParams.ticks");
            ticks["type"] = "string".into();
        };
        let removed = |schema: &mut Value| entries(schema).retain(|e| method(e) != "sim.pause");
        let unnamed = |schema: &mut Value| {
            entries(schema).push(serde_json::json!({"type": "object"}));
        };
        let edits: [&dyn Fn(&mut Value); 5] = [&set, &placement, &retyped, &removed, &unnamed];
        for base in command_and_record() {
            for edit in edits {
                let mut edited = base.clone();
                edit(&mut edited);
                assert_ne!(narrow_hash(&edited), narrow_hash(&base));
            }
        }
    }

    #[test]
    fn every_replayed_method_is_a_method_with_a_narrowed_entry() {
        for base in command_and_record() {
            let mut narrow = keep_replayed_commands(base);
            let kept: Vec<String> = entries(&mut narrow)
                .iter()
                .map(|e| method(e).to_string())
                .collect();
            assert_eq!(kept, Command::REPLAYED);
        }
        for name in Command::REPLAYED {
            assert!(Command::METHODS.contains(name), "{name}");
        }
    }

    #[test]
    fn strip_inert_drops_field_information_at_every_depth() {
        let info = |mut node: Value| {
            for key in FIELD_INFO_KEYS {
                node[key] = serde_json::json!("info");
            }
            node
        };
        let kept = serde_json::json!({
            "type": "string", "x-ui-range": [0, 1], "x-asset-path": true, "x-entity-ref": true
        });
        let annotated = info(serde_json::json!({
            "properties": {
                "x-group": info(kept.clone()),
                "free": info(serde_json::json!({})),
                "list": {"items": info(serde_json::json!({"$ref": "#/$defs/A"}))}
            },
            "$defs": {"A": info(serde_json::json!({
                "oneOf": [info(serde_json::json!({"type": "null"}))]
            }))}
        }));
        assert_eq!(
            strip_inert(annotated),
            serde_json::json!({
                "properties": {
                    "x-group": kept,
                    "free": true,
                    "list": {"items": {"$ref": "#/$defs/A"}}
                },
                "$defs": {"A": {"oneOf": [{"type": "null"}]}}
            })
        );
        assert_eq!(strip_inert(serde_json::json!({"x-values": ["a"]})), true);
        assert_eq!(strip_inert(serde_json::json!({})), serde_json::json!({}));
    }
}
