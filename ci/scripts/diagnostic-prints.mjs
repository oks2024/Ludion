#!/usr/bin/env node
// The prefixed-print lint: no Rust source under
// `crates/*/src`, `games/*/src`, their `examples/` or their `build.rs`, nor the editor's Tauri host
// (`editor/app/src-tauri`), prints a hand-written
// `error:` / `warning:` / `error[` / `warning[` line. A runtime
// failure is a coded `Diagnostic` printed through `Display` (which writes `error[L####]: ...` itself);
// a bad flag or argument goes through a usage helper. Hand-written prefixes had drifted into
// `warning: warning[L5001]` doubles and codeless failures an agent could not `ludion explain`.
//
// It matches print-family macros only (`eprintln!`, `println!`, `eprint!`, `print!`, `write!`,
// `writeln!`, `format!`), including the multi-line `eprintln!(\n "error: ..."` form, raw string
// literals (`r"…"`, `r#"…"#`) and a leading writer argument of any shape (`err`, `&mut err`,
// `std::io::stderr()`). A plain string literal in a test (`"error[E0308]..."`, an `assert!`) is not
// a hit.
//
// A second finder, `findUncodedFailurePrints`, catches an `eprint!`/`eprintln!` whose literal starts
// `could not `, `failed to ` or `cannot `: a codeless failure with no `error:` prefix. It skips
// `examples/`, whose demos print such lines on purpose.
//
// A third lane, `runBarePrintGate`, refuses a bare `print!`, `println!`, `eprint!`, `eprintln!` or
// `dbg!` in the `src/` of every crate under `crates/` that is not in `TOOL_CRATES`: those macros
// panic when the write fails, which ends a running game, so a line goes through
// `ludion_core::console::{error_line, output_line}`. Test code, comments and strings are exempt, on
// the reading `atomic-writes.mjs` makes of them. One line is allowed by `// allow-print: <reason>`
// on it, or alone on the line above; a mark with no reason or no print under it is an error. The
// usage-helper allowlist does not apply to this lane, and nothing exempts a file or a function.
//
// Allowlist of the prefixed-print lanes, the two usage helpers: `crates/ludion-cli/src/diagnostic.rs` (`usage_error`) and
// `crates/ludion/src/usage.rs` (`usage_error`, `usage_warning`).
//
// Every hit is reported as `path:line: snippet`. Mirrors the `diagnostic prints` step in
// `.github/workflows/ci.yml` and `diagnostic-prints` in `scripts/check.mjs`.
//
// Usage:  node ci/scripts/diagnostic-prints.mjs
//
// Exit 0 clean, 1 on any hit (or when the walk saw no files). Zero npm dependencies — Node built-ins only.

import { readdirSync, readFileSync, existsSync, statSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

import { testItems, testOnlyFiles } from './atomic-writes.mjs';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
export const ALLOWLIST = ['crates/ludion-cli/src/diagnostic.rs', 'crates/ludion/src/usage.rs'];

const PREFIXED_PRINT = /\b(?:(?:e?print(?:ln)?|write(?:ln)?|format(?:_args)?)!|(?:error|output)_line)\(\s*(?:[^,"()]+(?:\([^()]*\))?\s*,\s*)?r?#*"(?:error|warning)(?::|\[)/g;

// Every `error:` / `warning:` print hit in `text`, with its 1-based line (of the macro name).
export function findPrefixedPrints(text) {
  const hits = [];
  for (const match of text.matchAll(PREFIXED_PRINT)) {
    const line = text.slice(0, match.index).split('\n').length;
    hits.push({ line, snippet: match[0].replace(/\s+/g, ' ') });
  }
  return hits;
}

const UNCODED_FAILURE_PRINT = /\beprint(?:ln)?!\(\s*r?#*"(?:could not |failed to |cannot )/g;

// Every `eprint!`/`eprintln!` in `text` whose literal opens as a bare failure sentence.
export function findUncodedFailurePrints(text) {
  const hits = [];
  for (const match of text.matchAll(UNCODED_FAILURE_PRINT)) {
    const line = text.slice(0, match.index).split('\n').length;
    hits.push({ line, snippet: match[0].replace(/\s+/g, ' ') });
  }
  return hits;
}

// The crates whose own prints are a tool's output rather than a running game's, each with the
// reason. A crate that is a normal dependency of `ludion` does not belong here.
export const TOOL_CRATES = {
  'ludion-cli':
    'the command-line tool: what it prints is a command result; `ludion serve` hosts a scene through the facade and engine, which are not exempt',
  'ludion-cook': 'texture cooking, run by the tool',
  'ludion-gen': 'asset generation, run by the tool',
  'ludion-import': 'asset import, run by the tool',
  'ludion-mcp': 'the MCP adapter, a separate client process',
  'ludion-mesh-edit': 'mesh editing, run by the tool',
  'ludion-shader-bindgen': 'a build-script generator: its stdout is what cargo reads',
  'ludion-testkit': 'test support, linked by tests only',
};

const BARE_PRINT = /\b(?:e?print(?:ln)?|dbg)\s*!/g;
const MARK = /\/\/\s*allow-print\b(.*)$/;

// Every bare print outside test code in `text`, and every faulty mark: `{ line, message }`.
export function findBarePrints(text) {
  const { stripped, ranges } = testItems(text);
  const lines = text.split('\n');
  const code = stripped.split('\n');
  const marks = new Map();
  lines.forEach((line, i) => {
    const mark = MARK.exec(line);
    // Blank from here on in the stripped text: a comment, not a string that quotes one.
    if (!mark || code[i].slice(mark.index).trim() !== '') return;
    const alone = code[i].slice(0, mark.index).trim() === '';
    marks.set(alone ? i + 2 : i + 1, { line: i + 1, reason: /^:\s*\S/.test(mark[1]), used: false });
  });
  const problems = [];
  for (const m of stripped.matchAll(BARE_PRINT)) {
    if (ranges.some(([a, b]) => m.index >= a && m.index < b)) continue;
    const line = stripped.slice(0, m.index).split('\n').length;
    const mark = marks.get(line);
    if (mark) mark.used = true;
    else {
      problems.push({
        line,
        message: `${lines[line - 1].trim()} — use ludion_core::console::error_line or output_line: the std macro panics when the write fails, which ends the game`,
      });
    }
  }
  for (const mark of marks.values()) {
    if (!mark.reason) problems.push({ line: mark.line, message: 'allow-print needs a reason: `// allow-print: <why>`' });
    else if (!mark.used) problems.push({ line: mark.line, message: 'allow-print covers no print — remove it' });
  }
  return problems.sort((a, b) => a.line - b.line);
}

// { errors, scanned } of the bare-print lane over `root`.
export function runBarePrintGate({ root = REPO_ROOT, toolCrates = TOOL_CRATES } = {}) {
  const crates = path.join(root, 'crates');
  const files = subdirs(crates)
    .filter((name) => !Object.hasOwn(toolCrates, name))
    .map((name) => path.join(crates, name, 'src'))
    .filter(existsSync)
    .flatMap(rustFiles);
  const texts = new Map(files.map((f) => [f, readFileSync(f, 'utf8').replace(/\r\n/g, '\n')]));
  const exempt = testOnlyFiles(texts);
  const errors = [];
  let scanned = 0;
  for (const [file, text] of texts) {
    if (exempt.has(path.resolve(file))) continue;
    scanned += 1;
    const rel = path.relative(root, file).split(path.sep).join('/');
    for (const { line, message } of findBarePrints(text)) errors.push(`${rel}:${line}: ${message}`);
  }
  if (scanned === 0) errors.push('the walk saw no Rust files under crates/*/src');
  return { errors, scanned };
}

function rustFiles(dir) {
  const files = [];
  for (const name of readdirSync(dir)) {
    if (name === 'target') continue;
    const full = path.join(dir, name);
    if (statSync(full).isDirectory()) files.push(...rustFiles(full));
    else if (name.endsWith('.rs')) files.push(full);
  }
  return files;
}

const subdirs = (dir) =>
  existsSync(dir) ? readdirSync(dir).filter((n) => statSync(path.join(dir, n)).isDirectory()) : [];

// Every Rust file the lint reads under `repoRoot`: the workspace members plus the editor's Tauri host.
export function scanFiles(repoRoot) {
  const members = [
    ...['crates', 'games'].flatMap((group) =>
      subdirs(path.join(repoRoot, group)).map((name) => path.join(repoRoot, group, name)),
    ),
    path.join(repoRoot, 'editor', 'app', 'src-tauri'),
  ];
  const dirs = members
    .flatMap((m) => ['src', 'examples'].map((d) => path.join(m, d)))
    .filter(existsSync);
  const buildScripts = members.map((m) => path.join(m, 'build.rs')).filter(existsSync);
  return [...dirs.flatMap(rustFiles), ...buildScripts];
}

function main() {
  let seen = 0;
  const failures = [];
  for (const file of scanFiles(REPO_ROOT)) {
    const rel = path.relative(REPO_ROOT, file).split(path.sep).join('/');
    if (ALLOWLIST.includes(rel)) continue;
    seen += 1;
    const text = readFileSync(file, 'utf8').replace(/\r\n/g, '\n');
    for (const { line, snippet } of findPrefixedPrints(text)) {
      failures.push(`${rel}:${line}: ${snippet} — print a coded Diagnostic through Display, or usage_error for a flag error`);
    }
    if (!rel.split('/').includes('examples')) {
      for (const { line, snippet } of findUncodedFailurePrints(text)) {
        failures.push(`${rel}:${line}: ${snippet} — print a coded Diagnostic through Display`);
      }
    }
  }
  if (seen === 0) failures.push('the walk saw no Rust files under crates/*, games/* or the editor host');
  failures.push(...runBarePrintGate().errors);
  for (const failure of failures) console.error(failure);
  process.exit(failures.length === 0 ? 0 : 1);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main();
