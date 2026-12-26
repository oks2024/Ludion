//! The inputs of the deterministic runs: seeded mutations of the committed corpus, the same on every
//! machine for the same seed. `mutation_driver` and the unit tests draw from here.

use std::path::Path;

use serde_json::{Value, json};

/// Targets whose seeds are JSON: every second input is changed inside the parsed document, since a
/// byte mutation seldom leaves one that parses.
const JSON_TARGETS: &[&str] = &[
    "restore_snapshot",
    "gltf_import",
    "commands",
    "run_save",
    "checkpoint_file",
];

/// Targets whose seeds are read line by line: every second input has lines changed, under the first.
const LINE_TARGETS: &[&str] = &["player_files"];

/// What a changed line may state.
const LINE_VALUES: &[&str] = &[
    "0",
    "-1",
    "-0.0",
    "1e39",
    "4294967296",
    ".nan",
    ".inf",
    "null",
    "true",
    "\"\"",
    "[]",
    "{}",
    "zz",
];

/// Seeds their reader refuses, on purpose or for want of a feature. A change elsewhere in one leaves
/// it refused, so structured changes go to the other seeds; byte mutations still take all.
pub(crate) const REFUSED_SEEDS: &[&str] = &[
    "node-clips-missing-node.gltf",
    "node-clips-misspelled-path.gltf",
    "node-diamond.gltf",
    "node-self-loop.gltf",
    "node-two-cycle.gltf",
    // It holds a camera.
    "scene.gltf",
];

/// The longest string a structured change writes: a reader may copy a string many times.
const MAX_STRING: usize = 4096;
/// The longest document a structured change writes: a doubled entry doubles its readers' work.
const MAX_DOCUMENT: usize = 256 * 1024;
/// Large enough to overflow a count or a length, as JSON numbers.
const LARGE: [f64; 5] = [1e9, -1e9, 4_294_967_295.0, 9.2e18, 1e308];

/// A small, dependency-free deterministic PRNG (xorshift64*). Determinism matters here for the
/// same reason it does in the sim: a finding must reproduce from the same seed.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }
}

/// The inputs of one target, in order.
pub struct Inputs {
    seeds: Vec<(String, Vec<u8>)>,
    rng: Rng,
    structured: bool,
    lines: bool,
    index: usize,
}

impl Inputs {
    /// The inputs of `target` from the seeds in `corpus/<target>/`, less those named in `without`.
    pub fn new(target: &str, without: &[&str]) -> Inputs {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("corpus")
            .join(target);
        let mut seeds = Vec::new();
        for entry in std::fs::read_dir(corpus).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_file()
                && !without.contains(&name.as_str())
                && let Ok(bytes) = std::fs::read(entry.path())
            {
                seeds.push((name, bytes));
            }
        }
        // The disk's order differs between file systems.
        seeds.sort();
        if seeds.is_empty() {
            seeds.push((String::new(), Vec::new()));
        }
        Inputs {
            seeds,
            rng: Rng(0x9E3779B97F4A7C15 ^ target.len() as u64),
            structured: JSON_TARGETS.contains(&target),
            lines: LINE_TARGETS.contains(&target),
            index: 0,
        }
    }

    /// Writes the next input into `out`.
    pub fn next_into(&mut self, out: &mut Vec<u8>) {
        let (name, seed) = &self.seeds[self.index % self.seeds.len()];
        // By the round over the seeds, so that each seed gets both kinds.
        let round = self.index / self.seeds.len();
        self.index += 1;
        if self.structured && round % 2 == 1 {
            let document = if REFUSED_SEEDS.contains(&name.as_str()) {
                let taken = || {
                    let all = self.seeds.iter();
                    all.filter(|(name, _)| !REFUSED_SEEDS.contains(&name.as_str()))
                };
                let nth = self.index % taken().count().max(1);
                taken().nth(nth).map_or(seed, |(_, taken)| taken)
            } else {
                seed
            };
            if change_document(document, &mut self.rng, out) {
                return;
            }
        }
        if self.lines && round % 2 == 1 {
            change_lines(seed, &mut self.rng, out);
            return;
        }
        mutate(seed, &mut self.rng, out);
    }
}

/// Drops, doubles or swaps one to three lines under the first, or gives one another value.
fn change_lines(seed: &[u8], rng: &mut Rng, out: &mut Vec<u8>) {
    let mut lines: Vec<Vec<u8>> = seed
        .split_inclusive(|&byte| byte == b'\n')
        .map(<[u8]>::to_vec)
        .collect();
    for _ in 0..1 + rng.below(3) {
        if lines.len() < 2 {
            break;
        }
        let at = 1 + rng.below(lines.len() - 1);
        match rng.below(6) {
            0 => {
                lines.remove(at);
            }
            1 => lines.insert(at, lines[at].clone()),
            2 => {
                let other = 1 + rng.below(lines.len() - 1);
                lines.swap(at, other);
            }
            _ => {
                let end = lines[at].windows(2).position(|pair| pair == b": ");
                if let Some(end) = end {
                    lines[at].truncate(end + 2);
                    let value = LINE_VALUES[rng.below(LINE_VALUES.len())];
                    lines[at].extend_from_slice(value.as_bytes());
                    lines[at].push(b'\n');
                }
            }
        }
    }
    out.clear();
    out.extend(lines.concat());
}

/// Mutates `seed` into `out` with a handful of byte-level operations (flip, insert, delete,
/// splice, truncate). Deliberately structure-blind — the point is to reach code paths the
/// hand-written tests do not.
fn mutate(seed: &[u8], rng: &mut Rng, out: &mut Vec<u8>) {
    out.clear();
    out.extend_from_slice(seed);
    let rounds = 1 + rng.below(16);
    for _ in 0..rounds {
        if out.is_empty() {
            out.push(rng.next_u64() as u8);
            continue;
        }
        match rng.below(6) {
            0 => {
                // flip a byte
                let i = rng.below(out.len());
                out[i] ^= 1u8 << rng.below(8);
            }
            1 => {
                // set a random byte
                let i = rng.below(out.len());
                out[i] = rng.next_u64() as u8;
            }
            2 => {
                // insert a byte
                let i = rng.below(out.len() + 1);
                out.insert(i, rng.next_u64() as u8);
            }
            3 => {
                // delete a byte
                let i = rng.below(out.len());
                out.remove(i);
            }
            4 => {
                // truncate
                let n = rng.below(out.len());
                out.truncate(n);
            }
            _ => {
                // duplicate a span (grow toward interesting lengths)
                let len = out.len();
                let a = rng.below(len);
                let b = a + rng.below(len - a) + 1;
                let span: Vec<u8> = out[a..b].to_vec();
                let at = rng.below(out.len() + 1);
                out.splice(at..at, span);
            }
        }
    }
}

/// Changes one value of `seed`, a JSON document or one per line, or (half the time) two to four,
/// and writes it again.
/// `false` when `seed` is neither, or the result is over [`MAX_DOCUMENT`].
fn change_document(seed: &[u8], rng: &mut Rng, out: &mut Vec<u8>) -> bool {
    let parsed = |text: &[u8]| serde_json::from_slice::<Value>(text).ok();
    let mut documents = match parsed(seed) {
        Some(document) => vec![document],
        None => seed.split(|&b| b == b'\n').filter_map(parsed).collect(),
    };
    if documents.is_empty() {
        return false;
    }
    let changes = if rng.below(2) == 0 {
        1
    } else {
        2 + rng.below(3)
    };
    for _ in 0..changes {
        let at = rng.below(documents.len());
        change_once(&mut documents[at], rng);
    }
    out.clear();
    for document in &documents {
        out.extend_from_slice(document.to_string().as_bytes());
        out.push(b'\n');
    }
    out.len() <= MAX_DOCUMENT
}

/// The numbers and strings of a document, for a change to draw from.
#[derive(Default)]
struct Pool {
    whole: Vec<Value>,
    real: Vec<Value>,
    text: Vec<Value>,
}

impl Pool {
    fn collect(&mut self, value: &Value) {
        match value {
            Value::Number(n) if n.is_f64() => self.real.push(value.clone()),
            Value::Number(_) => self.whole.push(value.clone()),
            Value::String(_) => self.text.push(value.clone()),
            Value::Array(items) => items.iter().for_each(|item| self.collect(item)),
            Value::Object(entries) => entries.values().for_each(|entry| self.collect(entry)),
            _ => {}
        }
    }
}

/// Changes one value of `document`, mostly a leaf: a container that loses an entry seldom keeps
/// the fields its reader requires. Tries again when nothing came of it.
fn change_once(document: &mut Value, rng: &mut Rng) {
    let mut pool = Pool::default();
    pool.collect(document);
    let before = document.to_string();
    for _ in 0..8 {
        let leaves_only = rng.below(8) != 0;
        let count = nodes(document, leaves_only);
        if count > 0 {
            let mut node = rng.below(count);
            change_node(document, &mut node, leaves_only, &pool, rng);
        }
        let after = document.to_string();
        if after != before {
            return;
        }
    }
}

fn is_leaf(value: &Value) -> bool {
    !matches!(value, Value::Array(_) | Value::Object(_))
}

fn nodes(value: &Value, leaves_only: bool) -> usize {
    usize::from(!leaves_only || is_leaf(value))
        + match value {
            Value::Array(items) => items.iter().map(|item| nodes(item, leaves_only)).sum(),
            Value::Object(entries) => entries
                .values()
                .map(|entry| nodes(entry, leaves_only))
                .sum(),
            _ => 0,
        }
}

/// Changes the value `left` places further on among those [`nodes`] counts, in document order.
fn change_node(
    value: &mut Value,
    left: &mut usize,
    leaves_only: bool,
    pool: &Pool,
    rng: &mut Rng,
) -> bool {
    if !leaves_only || is_leaf(value) {
        if *left == 0 {
            replace(value, pool, rng);
            return true;
        }
        *left -= 1;
    }
    match value {
        Value::Array(items) => items
            .iter_mut()
            .any(|item| change_node(item, left, leaves_only, pool, rng)),
        Value::Object(entries) => entries
            .values_mut()
            .any(|entry| change_node(entry, left, leaves_only, pool, rng)),
        _ => false,
    }
}

/// Mostly a change that keeps the type, so that the document still reads; one in eight does not.
fn replace(value: &mut Value, pool: &Pool, rng: &mut Rng) {
    if rng.below(8) == 0 {
        hostile(value, rng);
        return;
    }
    keep_type(value, pool, rng);
}

/// Another value of the same type; a whole number stays whole, and one that is not negative stays
/// so, as most are read as unsigned.
fn keep_type(value: &mut Value, pool: &Pool, rng: &mut Rng) {
    let other = |from: &[Value], rng: &mut Rng| from.get(rng.below(from.len())).cloned();
    let new = match value {
        Value::Number(n) if n.is_f64() => {
            let n = n.as_f64().unwrap_or_default();
            match rng.below(8) {
                0 => Some(json!(0.0)),
                1 => Some(json!(-0.0)),
                2 => Some(json!(-n)),
                3 => Some(json!(n / 2.0)),
                4 => Some(json!(n * 2.0)).filter(Value::is_number),
                5 => Some(json!(n + 1.0)),
                6 => Some(json!(n - 1.0)),
                _ => other(&pool.real, rng),
            }
        }
        Value::Number(n) => {
            let n = n
                .as_i64()
                .map(i128::from)
                .or_else(|| n.as_u64().map(i128::from))
                .unwrap_or_default();
            let whole = |n: i128| {
                i64::try_from(n)
                    .map(Value::from)
                    .or_else(|_| u64::try_from(n).map(Value::from))
                    .ok()
            };
            match rng.below(6) {
                0 => whole(0),
                1 => whole(n / 2),
                2 => whole(n * 2),
                3 => whole(n + 1),
                4 => whole(if n == 0 { 1 } else { n - 1 }),
                _ => other(&pool.whole, rng),
            }
        }
        Value::String(_) => other(&pool.text, rng),
        Value::Bool(flag) => Some(Value::Bool(!*flag)),
        Value::Array(items) if !items.is_empty() => {
            let at = rng.below(items.len());
            if rng.below(2) == 0 {
                items.remove(at);
            } else {
                items.insert(at, items[at].clone());
            }
            None
        }
        // An object cannot hold a key twice, so it only loses one.
        Value::Object(entries) if !entries.is_empty() => {
            let at = rng.below(entries.len());
            if let Some(key) = entries.keys().nth(at).cloned() {
                entries.remove(&key);
            }
            None
        }
        _ => None,
    };
    if let Some(new) = new {
        *value = new;
    }
}

/// A large number, a text no reader expects, or another type.
fn hostile(value: &mut Value, rng: &mut Rng) {
    *value = match rng.below(6) {
        0 => json!(LARGE[rng.below(LARGE.len())]),
        1 => json!("NaN"),
        2 => json!(""),
        3 => json!("a".repeat(MAX_STRING)),
        4 => value.as_f64().map_or(json!(-1), |n| json!(-n)),
        _ => match value {
            Value::Number(_) => json!("1"),
            Value::String(_) => json!(1),
            Value::Array(_) => json!({}),
            Value::Object(_) => json!([]),
            _ => json!(rng.below(64)),
        },
    };
}
