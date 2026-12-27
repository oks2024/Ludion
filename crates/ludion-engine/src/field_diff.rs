//! Shared object-key diffing, used by both migration reports the engine produces: a restored
//! entity's component drift ([`snapshot`](crate::snapshot)) and a loaded player profile's field drift
//! ([`player_profile`](crate::player_profile)). Both compare a snapshot/file value against its
//! reserialized-from-the-live-type form to report which fields serde filled from defaults (the type
//! grew) and which it dropped (the type shrank) — the same "compare before/after keys" technique, one
//! owner. Nested objects and list elements are walked and reported as paths (`inner.b`, `items[].b`).

use serde_json::Value;

/// Diffs the object keys of `before` against `after` and returns `(filled, dropped)` as paths —
/// present only in `after` (filled from serde defaults) and present only in `before` (dropped from
/// the type). A nested key is `inner.b`; a key of a list element is `items[].b`, listed once however
/// many elements have it. Lists of one length are compared element by element; a list that lost
/// elements is itself dropped, and one that gained some is not reported. Both sorted. A list at the
/// root is walked the same way (`[].b`); a scalar root has no fields, so both lists come back empty.
pub(crate) fn diff_fields(before: &Value, after: &Value) -> (Vec<String>, Vec<String>) {
    let mut filled = Vec::new();
    let mut dropped = Vec::new();
    if before.is_object() || before.is_array() {
        collect(before, after, "", &mut filled, &mut dropped);
    }
    for paths in [&mut filled, &mut dropped] {
        paths.sort();
        paths.dedup();
    }
    (filled, dropped)
}

/// Whether `after` still holds everything `before` does: extra object keys are allowed at any depth,
/// arrays must have the same length and hold each element, and scalars must be equal.
pub(crate) fn contains(after: &Value, before: &Value) -> bool {
    holds(after, before, false)
}

/// [`contains`], except that `after` may also leave out an object member that is `null` in
/// `before`: a residue capture writes a cleared reference as `null` into a field whose serializer
/// may omit it.
pub(crate) fn contains_cleared(after: &Value, before: &Value) -> bool {
    holds(after, before, true)
}

fn holds(after: &Value, before: &Value, null_may_go: bool) -> bool {
    match (before, after) {
        (Value::Object(before), Value::Object(after)) => {
            before.iter().all(|(key, before)| match after.get(key) {
                Some(after) => holds(after, before, null_may_go),
                None => null_may_go && before.is_null(),
            })
        }
        (Value::Array(before), Value::Array(after)) => {
            before.len() == after.len()
                && before
                    .iter()
                    .zip(after)
                    .all(|(before, after)| holds(after, before, null_may_go))
        }
        _ => before == after,
    }
}

/// `path` is where `before` and `after` sit, empty at the root.
fn collect(
    before: &Value,
    after: &Value,
    path: &str,
    filled: &mut Vec<String>,
    dropped: &mut Vec<String>,
) {
    let (before, after) = match (before, after) {
        (Value::Object(before), Value::Object(after)) => (before, after),
        (Value::Array(before), Value::Array(after)) => {
            if before.len() == after.len() {
                let elements = format!("{path}[]");
                for (before, after) in before.iter().zip(after) {
                    collect(before, after, &elements, filled, dropped);
                }
            } else if after.len() < before.len() {
                dropped.push(path.to_string());
            }
            return;
        }
        _ => return,
    };
    let key_path = |key: &str| {
        if path.is_empty() {
            key.to_string()
        } else {
            format!("{path}.{key}")
        }
    };
    for (key, after_value) in after {
        match before.get(key) {
            None => filled.push(key_path(key)),
            Some(before_value) => {
                collect(before_value, after_value, &key_path(key), filled, dropped);
            }
        }
    }
    for key in before.keys().filter(|key| !after.contains_key(*key)) {
        dropped.push(key_path(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn diff(before: Value, after: Value) -> (Vec<String>, Vec<String>) {
        diff_fields(&before, &after)
    }

    #[test]
    fn top_level_fill_and_drop() {
        let (filled, dropped) = diff(json!({"a": 1, "old": 2}), json!({"a": 1, "new": 3}));
        assert_eq!(filled, ["new"]);
        assert_eq!(dropped, ["old"]);
    }

    #[test]
    fn nested_fill_and_drop_report_dotted_paths() {
        let (filled, dropped) = diff(
            json!({"inner": {"a": 1, "legacy": 2}}),
            json!({"inner": {"a": 1, "b": 3}}),
        );
        assert_eq!(filled, ["inner.b"]);
        assert_eq!(dropped, ["inner.legacy"]);
    }

    #[test]
    fn two_levels_deep() {
        let (filled, dropped) = diff(
            json!({"a": {"b": {"c": 1}}}),
            json!({"a": {"b": {"c": 1, "d": 2}}}),
        );
        assert_eq!(filled, ["a.b.d"]);
        assert!(dropped.is_empty());
    }

    #[test]
    fn lists_of_equal_length_are_compared_element_by_element_and_report_once() {
        let (filled, dropped) = diff(
            json!({"v": [{"x": 1, "old": 2}, {"x": 3, "old": 4}], "n": [[{"a": 1}]]}),
            json!({"v": [{"x": 1, "y": 2}, {"x": 3, "y": 2}], "n": [[{"a": 1, "b": 2}]]}),
        );
        assert_eq!(filled, ["n[][].b", "v[].y"]);
        assert_eq!(dropped, ["v[].old"]);
    }

    #[test]
    fn a_shorter_list_is_dropped_and_a_longer_one_is_not_reported() {
        let short = json!({"v": [{"x": 1}]});
        let long = json!({"v": [{"x": 1}, {"x": 2}]});
        assert_eq!(
            diff(long.clone(), short.clone()),
            (vec![], vec!["v".to_string()])
        );
        assert_eq!(diff(short, long), (vec![], vec![]));
    }

    #[test]
    fn identical_nested_is_empty() {
        let value = json!({"a": {"b": 1}, "c": 2});
        let (filled, dropped) = diff(value.clone(), value);
        assert!(filled.is_empty() && dropped.is_empty());
    }

    #[test]
    fn containment_allows_added_keys_alone() {
        let before = json!({"a": {"b": 1}, "list": [{"x": 1}]});
        let grown = json!({"a": {"b": 1, "c": 2}, "list": [{"x": 1, "y": 2}], "d": 3});
        assert!(contains(&grown, &before));
        assert!(!contains(&before, &grown));
        for changed in [
            json!({"a": {"b": 2}, "list": [{"x": 1}]}),
            json!({"a": {"b": 1}, "list": []}),
            json!({"a": {"b": 1}, "list": [{"x": 1}, {"x": 1}]}),
            json!({"a": {"b": 1}, "list": [{}]}),
        ] {
            assert!(!contains(&changed, &before), "{changed}");
        }
    }

    #[test]
    fn scalar_root_is_empty() {
        let (filled, dropped) = diff(json!(1), json!(2));
        assert!(filled.is_empty() && dropped.is_empty());
    }

    #[test]
    fn a_list_root_reports_what_its_elements_gained() {
        let (filled, dropped) = diff(json!([{"a": 1}]), json!([{"a": 1, "b": 2}]));
        assert_eq!(filled, ["[].b"]);
        assert!(dropped.is_empty());
    }
}
