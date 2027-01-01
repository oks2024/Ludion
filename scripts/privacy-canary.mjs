#!/usr/bin/env node
// Privacy canary — the gate that keeps private facts out of the public git mirror.
//
// The publication boundary is a path boundary (`.gitignore` minus `.loreignore`, see the header
// of either file), but the leak class actually found in the tree was PROSE: a server address in
// a notebook, a personal path in a plan, a CI URL in a commit message. This gate greps for those.
//
// Token list: `ci/teamcity/privacy-tokens.txt` (a private path, so a public clone has none) — one
// token per line (a token's number is its line in the list), `#` comments and blank lines ignored,
// case-insensitive plain substring matching, no regex. A list with no token in it counts as absent
// on a private checkout (exit 3), and is a usage error when named by `--tokens` (exit 2). Absent list
// with no `ci/teamcity/` ⇒ "skipped", exit 0: a public clone cannot leak what it was never given, and the gate must not
// turn red there. Absent list with `ci/teamcity/` present (a Lore checkout) ⇒ exit 3: the private
// paths are here, so a skip would pass a scan that never ran (distinct from exit 1, a hit, so a
// caller never tells the user to reword). A missing explicit `--tokens` path ⇒ exit 2.
//
// Tree mode (default): the public set is `git ls-files -co --exclude-standard` minus everything
// `git check-ignore` reports — tracked or untracked, and not ignored — which is everything a
// mirror commit could publish. Untracked files count because the mirror lags Lore: a file Lore
// already holds is untracked in git until the next snapshot writes it into public history.
//
// What is searched, in every mode that reads files: the path, and the content. A text hit prints
// `path:line: token #N` (N is the token's line in the list), a hit in a path or in a binary
// `path: token #N`. A token is never printed: the part of a path that holds one reads `***`.
// A binary (by extension, or a NUL in the first 8 KB) is searched as bytes, plain and as UTF-16LE,
// only for tokens of 6 or more characters — shorter ones turn up in compressed data by chance.
// Text files get the UTF-16LE search too, under the same length rule.
//
// Staged and tree modes read git's blobs, never the disk. A submodule or a symbolic link has a path
// to search but no content: it is counted as not searchable.
//
// Message mode: `--message <text>` / `--message-file <path>` scans one commit message the same
// way; `scripts/commit.mjs` runs it before staging.
//
// History mode: `--history` scans what is already published — every commit of `origin/main` as
// last fetched: the message, and the author and committer (name and address), for tokens; on a
// mirror commit (one with a Lore trailer) also an author or committer address that is not
// `@users.noreply.github.com`. A commit without a trailer is a contribution: tokens only. One line
// per commit, `<sha>: <field> <what>, …`, naming token numbers, never a token, name, address or
// subject. Commits listed in `ci/teamcity/privacy-known-commits.txt` (one full sha per line, `#`
// comments; optional) are marked `(known)` and do not fail the run.
//
// Usage:  node scripts/privacy-canary.mjs [--tokens <path>]
//         node scripts/privacy-canary.mjs --message <text> | --message-file <path>
//         node scripts/privacy-canary.mjs --staged
//         node scripts/privacy-canary.mjs --tree <tree> [--against <tree>]
//         node scripts/privacy-canary.mjs --history
//
//   --tokens <path>         token list to use instead of ci/teamcity/privacy-tokens.txt
//   --message <text>        scan this text instead of the tree
//   --message-file <path>   scan this file's content instead of the tree
//   --staged                scan only what is staged in git's index (what `commit.mjs --mirror-only`
//                           is about to publish) instead of the tree
//   --tree <tree>           scan the files of a git tree or commit instead of the tree on disk; takes
//                           no other mode
//   --against <tree>        with --tree: only what <tree> adds or changes against this one
//   --history               scan the published commits instead of the tree; takes no other mode
//
// What was asked of git and did not come back whole is a failure, never less to scan.
//
// Exit 0 clean or skipped (public clone), 1 on any hit (`--history`: any hit in a commit that is
// not known), 2 on a usage error, a missing `origin/main` or a git answer that failed or is short, 3
// on a missing or empty list on a private checkout. Tree output is sorted by path, history output newest first.
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { TRAILER, isNoreply } from './commit-lib.mjs';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DEFAULT_TOKENS = 'ci/teamcity/privacy-tokens.txt';
const KNOWN_COMMITS = 'ci/teamcity/privacy-known-commits.txt';
const PUBLISHED = 'refs/remotes/origin/main';
const PRIVATE_DIR = 'ci/teamcity';
const BINARY_EXTENSIONS = new Set([
  '.png', '.qoi', '.lz4', '.rgba', '.lrp', '.wav', '.mp4', '.ico', '.icns', '.zst', '.gz', '.woff', '.woff2',
]);
const BINARY_SNIFF_BYTES = 8 * 1024;
const BYTE_SEARCH_MIN_CHARS = 6;
const UNSEARCHABLE_MODES = new Set(['120000', '160000']);
const READ_BATCH = 64;

// ── args ────────────────────────────────────────────────────────────────────
let values;
try {
  ({ values } = parseArgs({
    options: {
      tokens: { type: 'string' },
      message: { type: 'string' },
      'message-file': { type: 'string' },
      staged: { type: 'boolean', default: false },
      tree: { type: 'string' },
      against: { type: 'string' },
      history: { type: 'boolean', default: false },
      help: { type: 'boolean', short: 'h', default: false },
    },
  }));
} catch (err) {
  console.error(`privacy-canary: ${err.message}`);
  process.exit(2);
}

if (values.help) {
  const help = [];
  for (const l of readFileSync(fileURLToPath(import.meta.url), 'utf8').split('\n')) {
    if (l.startsWith('#!')) continue;
    if (l.startsWith('//')) help.push(l.slice(3));
    else if (help.length) break;
  }
  console.log(help.join('\n'));
  process.exit(0);
}
if (values.message !== undefined && values['message-file'] !== undefined) {
  console.error('privacy-canary: --message and --message-file are mutually exclusive');
  process.exit(2);
}
if (values.history && (values.message !== undefined || values['message-file'] !== undefined || values.staged)) {
  console.error('privacy-canary: --history takes no --message, --message-file or --staged');
  process.exit(2);
}
if (values.tree !== undefined && (values.message !== undefined || values['message-file'] !== undefined || values.staged || values.history)) {
  console.error('privacy-canary: --tree takes no --message, --message-file, --staged or --history');
  process.exit(2);
}
if (values.against !== undefined && values.tree === undefined) {
  console.error('privacy-canary: --against is only valid with --tree');
  process.exit(2);
}

// ── token list ──────────────────────────────────────────────────────────────
const tokensRel = values.tokens ?? DEFAULT_TOKENS;
const tokensPath = path.resolve(REPO_ROOT, tokensRel);
if (!existsSync(tokensPath)) {
  if (values.tokens !== undefined) {
    console.error(`privacy-canary: no token list at ${tokensRel}`);
    process.exit(2);
  }
  if (existsSync(path.join(REPO_ROOT, PRIVATE_DIR))) {
    console.error(`privacy-canary: ${PRIVATE_DIR}/ exists but the token list ${DEFAULT_TOKENS} is missing — a private checkout must not skip the scan; restore the list`);
    process.exit(3);
  }
  console.log(`privacy-canary: no token list at ${tokensRel} — skipped (public clone)`);
  process.exit(0);
}
const tokens = readFileSync(tokensPath, 'utf8')
  .split('\n')
  .map((l, i) => ({ token: l.trim(), number: i + 1 }))
  .filter(({ token }) => token && !token.startsWith('#'))
  .map((t) => ({ ...t, lower: t.token.toLowerCase() }));
if (!tokens.length) {
  console.error(`privacy-canary: token list ${tokensRel} is empty — nothing would be scanned for`);
  process.exit(values.tokens !== undefined ? 2 : 3);
}
// The tokens a byte search takes, as they appear in a buffer read as latin1.
const byteTokens = tokens
  .filter((t) => t.lower.length >= BYTE_SEARCH_MIN_CHARS)
  .map((t) => ({ number: t.number, plain: Buffer.from(t.lower).toString('latin1').toLowerCase(), wide: t.lower.split('').join('\0') }));

// ── scanning ────────────────────────────────────────────────────────────────
// Whole-text substring test first, so the per-line walk only runs for a file that actually
// contains a token — the common case is one `includes` per token per file.
function scanText(text) {
  const lower = text.toLowerCase();
  const present = tokens.filter((t) => lower.includes(t.lower));
  if (!present.length) return [];
  const hits = [];
  const lines = lower.split('\n');
  for (let i = 0; i < lines.length; i++) {
    for (const t of present) {
      if (lines[i].includes(t.lower)) hits.push({ line: i + 1, token: t.number });
    }
  }
  return hits;
}

function isBinary(file, buf) {
  if (BINARY_EXTENSIONS.has(path.extname(file).toLowerCase())) return true;
  return buf.subarray(0, BINARY_SNIFF_BYTES).includes(0);
}

// A path with every part that holds a token replaced, and the numbers of those tokens.
function maskPath(file) {
  const lower = file.toLowerCase();
  const spans = [];
  const numbers = [];
  for (const t of tokens) {
    let at = lower.indexOf(t.lower);
    if (at >= 0) numbers.push(t.number);
    for (; at >= 0; at = lower.indexOf(t.lower, at + 1)) spans.push([at, at + t.lower.length]);
  }
  if (!spans.length) return { shown: file, numbers };
  // A few characters change length in lower case; offsets then no longer fit the original.
  if (lower.length !== file.length) return { shown: '***', numbers };
  spans.sort((a, b) => a[0] - b[0]);
  let shown = '';
  let end = 0;
  for (const [from, to] of spans) {
    if (from > end || !shown.endsWith('***')) shown += `${file.slice(end, from)}***`;
    end = Math.max(end, to);
  }
  return { shown: shown + file.slice(end), numbers };
}

// Every hit of one file: its path, then its content.
function scanFile(file, buf) {
  const { shown, numbers } = maskPath(file);
  const hits = numbers.map((token) => ({ file: shown, token }));
  if (!buf) return hits;
  const binary = isBinary(file, buf);
  if (!binary) hits.push(...scanText(buf.toString('utf8')).map((h) => ({ file: shown, ...h })));
  // UTF-16LE puts a NUL beside every ASCII character, so a buffer without one holds none.
  if (binary || buf.includes(0)) {
    const bytes = buf.toString('latin1').toLowerCase();
    for (const t of byteTokens) {
      if ((binary && bytes.includes(t.plain)) || bytes.includes(t.wide)) hits.push({ file: shown, token: t.number });
    }
  }
  return hits;
}

function git(args, input, maxBuffer = 64 * 1024 * 1024) {
  const r = spawnSync('git', args, { cwd: REPO_ROOT, input, maxBuffer });
  if (r.error) {
    console.error(`privacy-canary: failed to spawn git: ${r.error.message}`);
    process.exit(2);
  }
  return r;
}

function fail(what) {
  console.error(`privacy-canary: ${what}`);
  process.exit(2);
}

// The records of a NUL-terminated git listing.
function records(r, what) {
  if (r.status !== 0) fail(`${what} failed:\n${r.stderr}`);
  const text = r.stdout.toString('utf8');
  if (text && !text.endsWith('\0')) fail(`${what} was cut short`);
  return text.split('\0').slice(0, -1);
}

// Tracked-or-untracked minus ignored. `--no-index` is load-bearing: without it check-ignore never
// reports a tracked path, and the private block in `.gitignore` covers paths the current mirror
// still tracks. Exit 1 from check-ignore means "nothing ignored", not an error.
function publicFiles() {
  const ls = git(['ls-files', '-co', '--exclude-standard', '-z']);
  const tracked = records(ls, 'git ls-files');
  const ci = git(['check-ignore', '--no-index', '--stdin', '-z'], ls.stdout);
  const ignored = new Set(records(ci.status === 1 ? { ...ci, status: 0 } : ci, 'git check-ignore'));
  return tracked.filter((f) => !ignored.has(f));
}

async function scanDisk() {
  const files = publicFiles().sort();
  const hits = [];
  let scanned = 0;
  for (let i = 0; i < files.length; i += READ_BATCH) {
    const batch = files.slice(i, i + READ_BATCH);
    const bufs = await Promise.all(batch.map((f) => readFile(path.join(REPO_ROOT, f)).catch(() => null)));
    for (let j = 0; j < batch.length; j++) {
      // A tracked file missing from the working tree (deleted, not yet committed) has nothing
      // to publish.
      if (!bufs[j]) continue;
      scanned++;
      hits.push(...scanFile(batch[j], bufs[j]));
    }
  }
  return { hits, scanned };
}

// The tree a tree or commit names.
function treeOf(ref) {
  const r = git(['rev-parse', '--verify', '--quiet', `${ref}^{tree}`]);
  const oid = r.stdout.toString('utf8').trim();
  if (r.status !== 0 || !oid) fail(`git rev-parse found no tree for ${ref}`);
  return oid;
}

// The files a git listing adds or changes: `ls-tree` records are `<mode> <type> <oid>\t<path>`,
// raw diff records `:<mode> <mode> <oid> <oid> <status>` followed by the path.
function listedEntries(args) {
  const what = `git ${args[0]}`;
  const fields = records(git(args), what);
  const unread = () => fail(`${what} answered with a record this script cannot read`);
  if (args[0] === 'ls-tree') {
    return fields.map((record) => {
      const m = record.match(/^(\d{6}) \w+ ([0-9a-f]+)\t([^]+)$/) ?? unread();
      return { mode: m[1], oid: m[2], file: m[3] };
    });
  }
  const entries = [];
  for (let i = 0; i < fields.length; i += 2) {
    const m = fields[i].match(/^:\d{6} (\d{6}) [0-9a-f]+ ([0-9a-f]+) ([A-Z])\d*$/) ?? unread();
    if (fields[i + 1] === undefined) unread();
    if (m[3] !== 'D') entries.push({ mode: m[1], oid: m[2], file: fields[i + 1] });
  }
  // Two trees that differ have a change to list.
  if (args[0] === 'diff-tree' && !fields.length && treeOf(values.against) !== treeOf(values.tree)) fail(`${what} listed no change`);
  return entries;
}

// Blob bytes by oid. Anything but the whole blob of every oid fails the run: it would pass unread.
function readBlobs(oids) {
  const blobs = new Map();
  if (!oids.length) return blobs;
  const r = git(['cat-file', '--batch'], `${oids.join('\n')}\n`, 1024 * 1024 * 1024);
  if (r.status !== 0) fail(`git cat-file failed:\n${r.stderr}`);
  let pos = 0;
  for (const oid of oids) {
    const eol = r.stdout.indexOf(0x0a, pos);
    const [got, type, size] = r.stdout.subarray(pos, Math.max(eol, pos)).toString('utf8').split(' ');
    const end = eol + 1 + Number(size);
    if (eol < 0 || got !== oid || type !== 'blob' || r.stdout[end] !== 0x0a) fail(`git cat-file did not return object ${oid} in full`);
    blobs.set(oid, r.stdout.subarray(eol + 1, end));
    pos = end + 1;
  }
  return blobs;
}

function scanObjects() {
  let args = ['diff', '--cached', '--raw', '-z', '--no-renames', '--no-abbrev', '--diff-filter=ACMRT', '--'];
  if (values.against !== undefined) args = ['diff-tree', '-r', '-z', '--no-renames', '--no-abbrev', values.against, values.tree, '--'];
  else if (values.tree !== undefined) args = ['ls-tree', '-r', '-z', '--full-tree', values.tree, '--'];
  const entries = listedEntries(args).sort((a, b) => (a.file < b.file ? -1 : 1));
  if (args[0] === 'ls-tree' && !entries.length) {
    const empty = git(['hash-object', '-t', 'tree', '--stdin'], '');
    if (empty.status !== 0 || treeOf(values.tree) !== empty.stdout.toString('utf8').trim()) fail('git ls-tree listed no file');
  }
  const searchable = entries.filter((e) => !UNSEARCHABLE_MODES.has(e.mode));
  const blobs = readBlobs([...new Set(searchable.map((e) => e.oid))]);
  const hits = entries.flatMap((e) => scanFile(e.file, UNSEARCHABLE_MODES.has(e.mode) ? null : blobs.get(e.oid)));
  return { hits, listed: entries.length, scanned: searchable.length };
}

// The findings of one published commit, as `<field> <what>` strings.
function commitFindings({ message, author, authorEmail, committer, committerEmail }) {
  const mirror = message.match(TRAILER) !== null;
  const findings = [];
  for (const [field, text] of [
    ['message', message],
    ['author name', author],
    ['author address', authorEmail],
    ['committer name', committer],
    ['committer address', committerEmail],
  ]) {
    const lower = text.toLowerCase();
    const numbers = tokens.filter((t) => lower.includes(t.lower)).map((t) => `#${t.number}`);
    if (numbers.length) findings.push(`${field} token ${numbers.join(' ')}`);
    if (mirror && field.endsWith('address') && !isNoreply(text)) findings.push(`${field} not noreply`);
  }
  return findings;
}

function scanHistory() {
  if (git(['rev-parse', '--verify', '--quiet', `${PUBLISHED}^{commit}`]).status !== 0) {
    console.error('privacy-canary: no origin/main here, so there is no published history to scan — fetch it first');
    process.exit(2);
  }
  const log = git(['log', '-z', '--format=%H%x00%an%x00%ae%x00%cn%x00%ce%x00%B', PUBLISHED, '--']);
  if (log.status !== 0) {
    console.error(`privacy-canary: git log failed:\n${log.stderr ?? log.error}`);
    process.exit(2);
  }
  const knownPath = path.join(REPO_ROOT, KNOWN_COMMITS);
  const known = new Set(
    existsSync(knownPath) ? readFileSync(knownPath, 'utf8').split('\n').map((l) => l.trim()).filter((l) => l && !l.startsWith('#')) : [],
  );
  const fields = records(log, 'git log');
  if (!fields.length || fields.length % 6) fail('git log did not list whole commits');
  let commits = 0;
  let hits = 0;
  let fresh = 0;
  for (let i = 0; i + 6 <= fields.length; i += 6) {
    const [sha, author, authorEmail, committer, committerEmail, message] = fields.slice(i, i + 6);
    commits++;
    const findings = commitFindings({ message, author, authorEmail, committer, committerEmail });
    if (!findings.length) continue;
    hits++;
    if (!known.has(sha)) fresh++;
    console.log(`${sha}: ${findings.join(', ')}${known.has(sha) ? ' (known)' : ''}`);
  }
  console.log(`privacy-canary: ${commits} commits of origin/main scanned, ${hits} with hits (${hits - fresh} known, ${fresh} new)`);
  process.exit(fresh ? 1 : 0);
}

function report(hits, label) {
  for (const h of hits) console.log(`${h.file}${h.line ? `:${h.line}` : ''}: token #${h.token}`);
  console.log(`privacy-canary: ${hits.length} hit(s) in ${label} — private tokens must not reach the public mirror`);
  process.exit(1);
}

if (values.message !== undefined || values['message-file'] !== undefined) {
  const text = values.message ?? readFileSync(path.resolve(values['message-file']), 'utf8');
  const hits = scanText(text).map((h) => ({ file: 'message', ...h }));
  if (hits.length) report(hits, 'the commit message');
  console.log('privacy-canary: message clean');
  process.exit(0);
}

if (values.history) scanHistory();

if (values.staged || values.tree !== undefined) {
  const { hits, listed, scanned } = scanObjects();
  const counts = `${listed} listed, ${scanned} scanned, ${listed - scanned} not searchable (submodules, links)`;
  if (hits.length) report(hits, counts);
  console.log(`privacy-canary: ${counts}, clean`);
} else {
  const { hits, scanned } = await scanDisk();
  if (hits.length) report(hits, `${scanned} scanned files`);
  console.log(`privacy-canary: ${scanned} files scanned, clean`);
}
