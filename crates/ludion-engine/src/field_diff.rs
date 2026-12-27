//! Shared object-key diffing, used by both migration reports the engine produces: a restored
//! entity's component drift ([`snapshot`](crate::snapshot)) and a loaded player profile's field drift
//! ([`player_profile`](crate::player_profile)). Both compare a snapshot/file value against its
//! reserialized-from-the-live-type form to report which fields serde filled from defaults (the type
//! grew) and which it dropped (the type shrank) — the same "compare before/after keys" technique, one
//! owner. Nested objects and list elements are walked and reported as paths (`inner.b`, `items[].b`).
//! Keys are counted over a list's elements, so a list may come back in another order. A loss that
//! only a comparison by position sees is reported too, unless every old element is shown to be still
//! there: what the count cannot see must not pass in silence. New keys that only that comparison
//! sees are reported where it sees no loss.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

/// How many element comparisons one [`diff_fields`] call may spend proving that lists lost nothing.
/// Pairing elements is quadratic on a reordered list, so it stops and the loss is reported.
const PAIRING_STEPS: usize = 1_000_000;

/// Diffs the object keys of `before` against `after` and returns `(filled, dropped)` as sorted
/// paths, each listed once however many list elements share it: a nested key is `inner.b`, a key of
/// a list element is `items[].b`, and the root itself is the empty path. A scalar root has no
/// fields.
///
/// `filled` (from serde defaults): a key that more elements hold afterwards, or one that a
/// comparison by position of lists of equal length sees, when that comparison sees no loss.
/// `dropped` (gone from the type): a key that fewer elements hold; a list that lost elements; a
/// non-empty object or list that came back as something else; and what a comparison by position
/// misses, unless the old elements are shown to be all still there.
///
/// Not seen: a key that moves to another element while the order changes so that each position
/// still holds the same keys, and a changed scalar ([`contains`] is there for that). Reported
/// without cause: a list that changed both order and values, or one too long to check, may show a
/// loss; a new element in an old one's place may show its extra key as filled.
pub(crate) fn diff_fields(before: &Value, after: &Value) -> (Vec<String>, Vec<String>) {
    let mut filled = BTreeSet::new();
    let mut dropped = BTreeSet::new();
    // Most components of a restore come back as they were.
    if before != after {
        collect(&[before], &[after], "", &mut filled, &mut dropped);
        let mut budget = PAIRING_STEPS;
        lost_in_lists(before, after, "", &mut budget, &mut filled, &mut dropped);
    }
    (filled.into_iter().collect(), dropped.into_iter().collect())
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

/// `before` and `after` are all the values that sit at `path` (empty at the root).
fn collect(
    before: &[&Value],
    after: &[&Value],
    path: &str,
    filled: &mut BTreeSet<String>,
    dropped: &mut BTreeSet<String>,
) {
    if other_kind(before, after) {
        dropped.insert(path.to_string());
    }

    let (b, a) = (lists(before), lists(after));
    if !b.is_empty() && !a.is_empty() {
        // Longest against longest, so the order of the lists does not matter.
        if lengths(&b).iter().zip(lengths(&a)).any(|(b, a)| a < *b) {
            dropped.insert(path.to_string());
        }
        let (b, a) = (elements(&b), elements(&a));
        collect(&b, &a, &format!("{path}[]"), filled, dropped);
    }

    let (b, a) = (objects(before), objects(after));
    if b.is_empty() || a.is_empty() {
        return;
    }
    let mut keys: BTreeMap<&str, (Vec<&Value>, Vec<&Value>)> = BTreeMap::new();
    for (key, value) in b.iter().copied().flatten() {
        keys.entry(key).or_default().0.push(value);
    }
    for (key, value) in a.iter().copied().flatten() {
        keys.entry(key).or_default().1.push(value);
    }
    for (key, (was, is)) in keys {
        let key_path = join(path, key);
        // More objects after: their extra keys are new elements, not new fields.
        if is.len() > was.len() && a.len() <= b.len() {
            filled.insert(key_path.clone());
        }
        // Fewer objects after: only a key that is gone everywhere is a lost field.
        if was.len() > is.len() && (a.len() >= b.len() || is.is_empty()) {
            dropped.insert(key_path.clone());
        }
        if !was.is_empty() && !is.is_empty() {
            collect(&was, &is, &key_path, filled, dropped);
        }
    }
}

/// A non-empty object or list: what is lost when it comes back as another kind.
fn is_filled(value: &Value) -> bool {
    match value {
        Value::Object(members) => !members.is_empty(),
        Value::Array(elements) => !elements.is_empty(),
        _ => false,
    }
}

/// Whether fewer objects, or lists, sit at a path afterwards than filled ones before. An `after`
/// with nothing in it is left to the loss reported one level up.
fn other_kind(before: &[&Value], after: &[&Value]) -> bool {
    [Value::is_object, Value::is_array].iter().any(|kind| {
        let was = before.iter().filter(|v| kind(v) && is_filled(v)).count();
        let is = after.iter().filter(|v| kind(v)).count();
        is < was && !after.is_empty() && (after.len() >= before.len() || is == 0)
    })
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

/// Adds to `dropped` what a comparison by position misses in the outermost lists, unless each old
/// element of a list is found again in the new one. Where that comparison sees no loss, adds its
/// new keys to `filled`.
fn lost_in_lists(
    before: &Value,
    after: &Value,
    path: &str,
    budget: &mut usize,
    filled: &mut BTreeSet<String>,
    dropped: &mut BTreeSet<String>,
) {
    match (before, after) {
        (Value::Object(before), Value::Object(after)) => {
            for (key, was) in before {
                if let Some(is) = after.get(key) {
                    lost_in_lists(was, is, &join(path, key), budget, filled, dropped);
                }
            }
        }
        (Value::Array(was), Value::Array(is)) => {
            let (mut losses, mut gained) = (BTreeSet::new(), BTreeSet::new());
            by_position(before, after, path, &mut losses, &mut gained);
            if losses.is_empty() {
                filled.extend(gained);
            } else if !losses.iter().all(|loss| dropped.contains(loss)) {
                // Equal ends are paired already, so an insertion costs no budget.
                let front = was.iter().zip(is).take_while(|(b, a)| b == a).count();
                let (was, is) = (&was[front..], &is[front..]);
                let back = was
                    .iter()
                    .rev()
                    .zip(is.iter().rev())
                    .take_while(|(b, a)| b == a)
                    .count();
                let (was, is) = (&was[..was.len() - back], &is[..is.len() - back]);
                let mut was = was.to_vec();
                sort_largest_first(&mut was);
                if !each_found(&was, is, budget) {
                    dropped.extend(losses);
                }
            }
        }
        _ => {}
    }
}

/// The keys gone and the lists shortened when lists are compared element by element, and the keys
/// only the new side holds where the lists have equal length.
fn by_position(
    before: &Value,
    after: &Value,
    path: &str,
    losses: &mut BTreeSet<String>,
    gained: &mut BTreeSet<String>,
) {
    match (before, after) {
        (Value::Object(before), Value::Object(after)) => {
            for (key, was) in before {
                match after.get(key) {
                    Some(is) => by_position(was, is, &join(path, key), losses, gained),
                    None => {
                        losses.insert(join(path, key));
                    }
                }
            }
            for key in after.keys().filter(|key| !before.contains_key(*key)) {
                gained.insert(join(path, key));
            }
        }
        (Value::Array(before), Value::Array(after)) => {
            if after.len() < before.len() {
                losses.insert(path.to_string());
                return;
            }
            let mut unused = BTreeSet::new();
            let gained = if after.len() > before.len() {
                &mut unused
            } else {
                gained
            };
            let elements = format!("{path}[]");
            for (was, is) in before.iter().zip(after) {
                by_position(was, is, &elements, losses, gained);
            }
        }
        // A changed kind is a loss: without it, a mere reorder of a mixed list would look like new
        // fields.
        _ => {
            if is_filled(before) {
                losses.insert(path.to_string());
            }
        }
    }
}

/// Sorts every list of `values`, at every depth, largest first, and returns their total size: each
/// value counts one, plus what is nested in it.
fn sort_largest_first(values: &mut Vec<Value>) -> usize {
    let mut sized: Vec<(usize, Value)> = std::mem::take(values)
        .into_iter()
        .map(|mut value| (sort_within(&mut value), value))
        .collect();
    sized.sort_by_key(|(size, _)| Reverse(*size));
    let total = sized.iter().map(|(size, _)| size).sum();
    values.extend(sized.into_iter().map(|(_, value)| value));
    total
}

fn sort_within(value: &mut Value) -> usize {
    1 + match value {
        Value::Array(elements) => sort_largest_first(elements),
        Value::Object(members) => members.values_mut().map(sort_within).sum(),
        _ => 0,
    }
}

/// Whether each element of `before` is [found](found_in) in an element of `after` of its own. Greedy,
/// so it can miss a pairing that exists. `before` must be [sorted largest first](sort_largest_first),
/// at every depth: an element without an optional part must not take the place of one with it.
fn each_found(before: &[Value], after: &[Value], budget: &mut usize) -> bool {
    if after.len() < before.len() {
        return false;
    }
    let mut used = vec![false; after.len()];
    // Starting after the last one taken keeps a shift linear.
    let mut next = 0;
    before.iter().all(|was| {
        for step in 0..after.len() {
            let i = (next + step) % after.len();
            if *budget == 0 {
                return false;
            }
            if used[i] {
                *budget -= 1;
            } else if found_in(was, &after[i], budget) {
                used[i] = true;
                next = i + 1;
                return true;
            }
        }
        false
    })
}

/// Whether `after` holds everything `before` does, lists in any order. `false` once `budget` is spent.
fn found_in(before: &Value, after: &Value, budget: &mut usize) -> bool {
    if *budget == 0 {
        return false;
    }
    *budget -= 1;
    match (before, after) {
        (Value::Object(before), Value::Object(after)) => before
            .iter()
            .all(|(key, was)| after.get(key).is_some_and(|is| found_in(was, is, budget))),
        (Value::Array(before), Value::Array(after)) => each_found(before, after, budget),
        _ => before == after,
    }
}

fn lists<'a>(values: &[&'a Value]) -> Vec<&'a Vec<Value>> {
    values.iter().filter_map(|value| value.as_array()).collect()
}

fn objects<'a>(values: &[&'a Value]) -> Vec<&'a Map<String, Value>> {
    values
        .iter()
        .filter_map(|value| value.as_object())
        .collect()
}

fn elements<'a>(lists: &[&'a Vec<Value>]) -> Vec<&'a Value> {
    lists.iter().copied().flatten().collect()
}

/// The lengths of `lists`, longest first.
fn lengths(lists: &[&Vec<Value>]) -> Vec<usize> {
    let mut lengths: Vec<usize> = lists.iter().map(|list| list.len()).collect();
    lengths.sort_unstable_by(|a, b| b.cmp(a));
    lengths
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

    #[test]
    fn a_reordered_list_reports_nothing() {
        let flat = diff(
            json!({"w": [{"n": "b"}, {"n": "a", "l": 1}]}),
            json!({"w": [{"n": "a", "l": 1}, {"n": "b"}]}),
        );
        assert_eq!(flat, (vec![], vec![]));
        let nested = diff(
            json!({"w": [{"i": [1, 2]}, {"i": [1]}]}),
            json!({"w": [{"i": [1]}, {"i": [1, 2]}]}),
        );
        assert_eq!(nested, (vec![], vec![]));
    }

    #[test]
    fn a_reordered_list_still_reports_a_new_field() {
        let (filled, dropped) = diff(
            json!({"w": [{"n": "b"}, {"n": "a", "l": 1}]}),
            json!({"w": [{"n": "a", "l": 1, "c": 0}, {"n": "b", "c": 0}]}),
        );
        assert_eq!(filled, ["w[].c"]);
        assert!(dropped.is_empty(), "{dropped:?}");
    }

    #[test]
    fn a_longer_list_reports_a_lost_field() {
        let (filled, dropped) = diff(
            json!({"w": [{"n": "b", "old": 1}]}),
            json!({"w": [{"n": "b"}, {"n": "z"}]}),
        );
        assert!(filled.is_empty(), "{filled:?}");
        assert_eq!(dropped, ["w[].old"]);
    }

    #[test]
    fn one_list_shorter_beside_a_longer_one_is_reported() {
        let (filled, dropped) = diff(
            json!({"w": [{"i": [1, 2, 3]}, {"i": [1]}]}),
            json!({"w": [{"i": [1, 2]}, {"i": [1, 2]}]}),
        );
        assert!(filled.is_empty(), "{filled:?}");
        assert_eq!(dropped, ["w[].i"]);
    }

    #[test]
    fn a_key_that_moved_to_another_element_is_dropped() {
        let (filled, dropped) = diff(
            json!({"w": [{"n": "a", "l": 1}, {"n": "b"}]}),
            json!({"w": [{"n": "a"}, {"n": "b", "l": 1}]}),
        );
        assert!(filled.is_empty(), "{filled:?}");
        assert_eq!(dropped, ["w[].l"]);
    }

    #[test]
    fn a_moved_key_in_a_longer_list_is_dropped() {
        let (filled, dropped) = diff(
            json!({"w": [{"n": "a", "l": 1}, {"n": "b"}]}),
            json!({"w": [{"n": "a"}, {"n": "b", "l": 1}, {"n": "z"}]}),
        );
        assert!(filled.is_empty(), "{filled:?}");
        assert_eq!(dropped, ["w[].l"]);
    }

    #[test]
    fn an_element_with_an_empty_map_does_not_take_the_place_of_a_full_one() {
        let slots = diff(
            json!({"slots": [{"mods": {}}, {"mods": {"scope": 1}}]}),
            json!({"slots": [{"mods": {"scope": 1}}, {"mods": {}}]}),
        );
        assert_eq!(slots, (vec![], vec![]));
    }

    #[test]
    fn lists_of_lists_are_paired_by_their_whole_size() {
        let nested = diff(json!({"w": [[[]], [[1]]]}), json!({"w": [[[1]], [[]]]}));
        assert_eq!(nested, (vec![], vec![]));
    }

    #[test]
    fn a_list_inside_an_element_may_change_its_order() {
        let small_first = json!({"w": [[[], [1]]]});
        let large_first = json!({"w": [[[1], []]]});
        for (case, before, after) in [
            ("large moves first", &small_first, &large_first),
            ("small moves first", &large_first, &small_first),
        ] {
            let nested = diff(before.clone(), after.clone());
            assert_eq!(nested, (vec![], vec![]), "{case}");
        }
    }

    #[test]
    fn a_new_element_with_its_own_key_in_a_longer_list_is_no_new_field() {
        let longer = diff(
            json!({"w": [{"n": "b"}]}),
            json!({"w": [{"n": "a", "l": 1}, {"n": "b"}]}),
        );
        assert_eq!(longer, (vec![], vec![]));
    }

    #[test]
    fn an_element_put_in_front_of_a_long_list_is_no_loss() {
        // Many sizes: pairing largest first would pass over the list once for each.
        let mut elements: Vec<Value> = (0..20_000)
            .map(|n| {
                let i: Vec<usize> = (0..n % 64).collect();
                if n % 2 == 1 {
                    json!({"i": i, "l": 1})
                } else {
                    json!({"i": i})
                }
            })
            .collect();
        let before = json!({"w": elements});
        elements.insert(0, json!({"i": [9]}));
        assert_eq!(diff(before, json!({"w": elements})), (vec![], vec![]));
    }

    #[test]
    fn a_field_gained_beside_a_list_that_grew_is_filled() {
        for (before, after) in [
            (
                json!({"w": [{"i": [{"x": 1}]}, {"i": []}]}),
                json!({"w": [{"i": [{"x": 1, "y": 0}]}, {"i": [{"x": 2}]}]}),
            ),
            (
                json!({"w": [{"i": [{"x": 1}]}, {"i": [{"x": 2, "y": 0}]}]}),
                json!({"w": [{"i": [{"x": 1, "y": 0}]}, {"i": [{"x": 2, "y": 0}, {"x": 3}]}]}),
            ),
        ] {
            let (filled, dropped) = diff(before, after);
            assert_eq!(filled, ["w[].i[].y"]);
            assert!(dropped.is_empty(), "{dropped:?}");
        }
    }

    #[test]
    fn a_reordered_mixed_list_shows_no_new_field() {
        let mixed = diff(
            json!({"w": [0, {}, {"s": 1}]}),
            json!({"w": [{}, {"s": 1}, 0]}),
        );
        assert_eq!(mixed, (vec![], vec![]));
    }

    #[test]
    fn an_empty_element_does_not_take_the_place_of_a_full_one() {
        let slots = diff(
            json!({"slots": [{"items": []}, {"items": [1]}]}),
            json!({"slots": [{"items": [1]}, {"items": []}]}),
        );
        assert_eq!(slots, (vec![], vec![]));
    }

    #[test]
    fn the_size_of_an_element_counts_what_is_nested_in_it() {
        let nested = diff(
            json!({"s": [{"a": {"i": []}}, {"a": {"i": [1]}}]}),
            json!({"s": [{"a": {"i": [1]}}, {"a": {"i": []}}]}),
        );
        assert_eq!(nested, (vec![], vec![]));
    }

    #[test]
    fn a_loss_in_a_list_below_an_object_is_dropped() {
        let (filled, dropped) = diff(
            json!({"inventory": {"weapons": [{"n": "a", "l": 1}, {"n": "b"}]}}),
            json!({"inventory": {"weapons": [{"n": "a"}, {"n": "b", "l": 1}]}}),
        );
        assert!(filled.is_empty(), "{filled:?}");
        assert_eq!(dropped, ["inventory.weapons[].l"]);
    }

    #[test]
    fn one_new_element_does_not_stand_for_two_old_ones() {
        // No element is equal at either end, so both old ones reach the pairing.
        let (filled, dropped) = diff(
            json!({"w": [{"n": "a", "l": 1}, {"n": "a", "l": 1}, {"n": "b"}]}),
            json!({"w": [{"n": "a", "l": 1, "c": 0}, {"n": "a"}, {"n": "b", "l": 1}]}),
        );
        assert_eq!(filled, ["w[].c"]);
        assert_eq!(dropped, ["w[].l"]);
    }

    #[test]
    fn an_object_or_list_that_comes_back_as_something_else_is_dropped() {
        for (before, after) in [
            (json!({"a": {"q": 1}}), json!({"a": null})),
            (json!({"a": {"q": 1}}), json!({"a": 5})),
            (json!({"a": [1]}), json!({"a": null})),
        ] {
            let (_, dropped) = diff(before.clone(), after.clone());
            assert_eq!(dropped, ["a"], "{before} -> {after}");
        }
    }

    #[test]
    fn an_object_in_a_list_element_that_moved_to_another_is_dropped() {
        let (filled, dropped) = diff(
            json!({"w": [{"n": "a", "g": {"q": 1}}, {"n": "b", "g": null}]}),
            json!({"w": [{"n": "a", "g": null}, {"n": "b", "g": {"q": 1}}]}),
        );
        assert!(filled.is_empty(), "{filled:?}");
        assert_eq!(dropped, ["w[].g"]);
    }

    #[test]
    fn an_empty_or_scalar_value_that_goes_is_no_loss() {
        for before in [json!({"a": {}}), json!({"a": []}), json!({"a": 1})] {
            let none = diff(before.clone(), json!({"a": null}));
            assert_eq!(none, (vec![], vec![]), "{before}");
        }
        let reordered = diff(
            json!({"w": ["fist", {"sword": {"l": 1}}]}),
            json!({"w": [{"sword": {"l": 1}}, "fist"]}),
        );
        assert_eq!(reordered, (vec![], vec![]));
    }

    #[test]
    fn a_list_that_comes_back_empty_is_reported_once() {
        let emptied = diff(json!({"v": [{"x": 1}, {"x": 2}]}), json!({"v": []}));
        assert_eq!(emptied, (vec![], vec!["v".to_string()]));
    }

    #[test]
    fn the_root_that_comes_back_as_something_else_is_the_empty_path() {
        let (_, dropped) = diff(json!({"Walk": {"t": 1}}), json!("Idle"));
        assert_eq!(dropped, [""]);
    }

    #[test]
    fn a_reordered_list_too_long_to_check_is_reported() {
        let mut elements: Vec<Value> = (0..20_000)
            .map(|n| {
                if n % 2 == 1 {
                    json!({"n": n, "l": 1})
                } else {
                    json!({"n": n})
                }
            })
            .collect();
        let before = json!({"w": elements});
        elements.reverse();
        let (filled, dropped) = diff(before, json!({"w": elements}));
        assert!(filled.is_empty(), "{filled:?}");
        assert_eq!(dropped, ["w[].l"]);
    }

    #[test]
    fn an_element_put_in_front_is_no_loss() {
        let put = diff(
            json!({"w": [{"n": "a", "l": 1}, {"n": "b"}]}),
            json!({"w": [{"n": "z"}, {"n": "a", "l": 1}, {"n": "b"}]}),
        );
        assert_eq!(put, (vec![], vec![]));
    }

    #[test]
    fn equal_names_with_and_without_a_key_are_paired() {
        let (filled, dropped) = diff(
            json!({"w": [{"n": "a"}, {"n": "a", "l": 1}]}),
            json!({"w": [{"n": "a", "l": 1, "c": 0}, {"n": "a", "c": 0}]}),
        );
        assert_eq!(filled, ["w[].c"]);
        assert!(dropped.is_empty(), "{dropped:?}");
    }
}
