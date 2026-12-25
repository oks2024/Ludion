#!/usr/bin/env node
// replay-diff — where two replay recordings (`.lrp`) differ, so a change can show it moved only
// what it meant to. Read-only.
//
// Compares the headers key by key, then the records by position, as decoded JSON: key order and
// compression do not count, numbers compare by their source text (u64 hashes pass 2^53). So one
// inserted or removed record makes all later ones differ. Every record is read, and what cannot be
// read in full is unreadable, never equal. Prints the header keys and how many records differ, the
// first such record, and for the first differing keyframe its top-level fields, entities
// (`index:generation`) and components.
//
// Usage:  node scripts/replay-diff.mjs <a> <b> [--allow <field,...>] [--header-only]
//
//   <a> <b>          two files, or two folders whose `.lrp` files pair by relative path, subfolders
//                    included; a link to a folder is not followed, nor a link out of its folder
//   --allow <field>  accept differences in these top-level keyframe fields
//   --header-only    accept differences in the header's schema_hash and replay_content_hash only
//
// What is allowed is still printed, as `allowed`. Exit 0: same, or allowed. 1: different.
// 2: usage error, unreadable file or folder, a file on one side only, a folder without `.lrp`, a
// link to a folder or out of one, or a failure of the tool itself.
// Needs Node 22.15 or later (zstd).

import { readdirSync, readFileSync, realpathSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import zlib from 'node:zlib';

const KINDS = ['command', 'input', 'keyframe', 'doc_reload', 'scene_switch', 'scene_load', 'prefab_text', 'system_panic'];
const KEYFRAME = KINDS.indexOf('keyframe');
const HEADER_HASHES = ['schema_hash', 'replay_content_hash'];
const LIST_LIMIT = 10;
// The Rust reader's ceilings (ludion-protocol `replay.rs`): a frame may inflate 256x its size,
// within these bounds, and so may all of a file's records together.
const MAX_RATIO = 256;
const FLOOR = 1024 * 1024;
const FRAME_CEILING = 256 * 1024 * 1024;
const FILE_CEILING = 2 * 1024 * 1024 * 1024;
const ceiling = (length, max) => Math.min(Math.max(length * MAX_RATIO, FLOOR), max);

class Unreadable extends Error {}

function fail(message) {
  console.error(`replay-diff: ${message}`);
  process.exit(2);
}

function open(file) {
  const bytes = readFileSync(file);
  const truncated = () => new Unreadable('truncated');
  if (bytes.length < 10) throw new Unreadable('shorter than a replay header');
  if (bytes.toString('latin1', 0, 4) !== 'LRP1') throw new Unreadable('not a replay (no LRP1 magic)');
  if (bytes.readUInt16LE(4) !== 1) throw new Unreadable(`replay format version ${bytes.readUInt16LE(4)} is not supported`);
  let offset = 10 + bytes.readUInt32LE(6);
  if (offset > bytes.length) throw truncated();
  const replay = { bytes, headerBody: bytes.subarray(10, offset), budget: ceiling(bytes.length, FILE_CEILING), records: [] };
  while (offset < bytes.length) {
    if (offset + 13 > bytes.length) throw truncated();
    const kind = bytes[offset];
    if (kind >= KINDS.length) throw new Unreadable(`unknown record kind ${kind}`);
    const end = offset + 13 + bytes.readUInt32LE(offset + 9);
    if (end > bytes.length) throw truncated();
    replay.records.push({ kind, frame: bytes.readBigUInt64LE(offset + 1), body: bytes.subarray(offset + 13, end) });
    offset = end;
  }
  return replay;
}

// Node returns what a cut frame holds without an error, and recordings carry neither a content size
// nor a checksum to tell by: walk the frame's blocks to the last one.
function isWhole(frame) {
  if (frame.length < 5 || frame.readUInt32LE(0) !== 0xfd2fb528) return false;
  const descriptor = frame[4];
  const single = (descriptor >> 5) & 1;
  let at = 5 + (1 - single) + [0, 1, 2, 4][descriptor & 3] + [single, 2, 4, 8][descriptor >> 6];
  while (at + 3 <= frame.length) {
    const block = frame.readUIntLE(at, 3);
    // An RLE block holds one byte, whatever size it states.
    at += 3 + (((block >> 1) & 3) === 1 ? 1 : block >> 3);
    if (block & 1) return at + (descriptor & 4 ? 4 : 0) <= frame.length;
  }
  return false;
}

function inflate(frame, limit) {
  const max = Math.min(ceiling(frame.length, FRAME_CEILING), limit);
  let result;
  try {
    // A `maxOutputLength` of 0 is refused by Node, so a spent budget asks for one byte.
    result = zlib.zstdDecompressSync(frame, { maxOutputLength: Math.max(max, 1), info: true });
  } catch (err) {
    if (err.code === 'ERR_BUFFER_TOO_LARGE') {
      throw new Unreadable(`a frame decompresses past its ${Math.floor(max / 1024)} KiB replay ceiling`);
    }
    throw new Unreadable(`a frame does not decompress (${err.message})`);
  }
  if (!isWhole(frame)) throw new Unreadable('a frame is cut short');
  if (result.engine.bytesWritten !== frame.length) throw new Unreadable('bytes after a frame');
  return result.buffer;
}

function body(replay, record) {
  const out = inflate(record.body, replay.budget);
  replay.budget -= out.length;
  return out;
}

const utf8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

const isObject = (v) => v !== null && typeof v === 'object';
const isRecord = (v) => isObject(v) && !Array.isArray(v);

function keyCount(value) {
  if (!isObject(value)) return 0;
  const inner = Object.values(value).reduce((sum, v) => sum + keyCount(v), 0);
  return Array.isArray(value) ? inner : inner + Object.keys(value).length;
}

// JSON with every number kept as its source text, behind a NUL no accepted string starts with.
function parse(buffer) {
  let text;
  try {
    text = utf8.decode(buffer);
  } catch {
    throw new Unreadable('a frame is not valid UTF-8');
  }
  // The marking below would turn some invalid JSON into valid, so the text is checked as it is.
  try {
    JSON.parse(text);
  } catch {
    throw new Unreadable('a frame is not valid JSON');
  }
  let members = 0;
  const marked = text.replace(/"[^"\\]*(?:\\.[^"\\]*)*"|-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?|:/g, (token) => {
    if (token === ':') members++;
    else if (token.startsWith('"\\u0000')) throw new Unreadable('a string starts with NUL');
    else if (!token.startsWith('"')) return `"\\u0000${token}"`;
    return token;
  });
  const value = JSON.parse(marked);
  // JSON.parse keeps the last of a repeated key and says nothing.
  if (keyCount(value) !== members) throw new Unreadable('an object repeats a key');
  return value;
}

function parseHeader(buffer) {
  const header = parse(buffer);
  if (!isRecord(header)) throw new Unreadable('the header is not a JSON object');
  return header;
}

function parseBody(kind, buffer) {
  const value = parse(buffer);
  if (kind !== KEYFRAME) return value;
  if (!isRecord(value)) throw new Unreadable('a keyframe is not a JSON object');
  if (Array.isArray(value.entities) && !value.entities.every(isRecord)) {
    throw new Unreadable('a keyframe entity is not a JSON object');
  }
  return value;
}

// A recorded key may be `constructor` or `__proto__`: only an object's own keys count.
const own = (object, key) => (isObject(object) && Object.hasOwn(object, key) ? object[key] : undefined);
const plain = (v) => (typeof v === 'string' && v.startsWith('\0') ? v.slice(1) : v);
const show = (v) => (v === undefined ? '(absent)' : JSON.stringify(v).replace(/"\\u0000([^"]*)"/g, '$1'));

function same(a, b) {
  if (a === b) return true;
  if (!isObject(a) || !isObject(b) || Array.isArray(a) !== Array.isArray(b)) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((k) => Object.hasOwn(b, k) && same(a[k], b[k]));
}

const differingKeys = (a, b) =>
  [...new Set([...Object.keys(a ?? {}), ...Object.keys(b ?? {})])].filter((k) => !same(own(a, k), own(b, k)));

// Both values as text, cut to a window around where they first part.
function excerpt(a, b) {
  const [x, y] = [show(a), show(b)];
  let at = 0;
  while (at < x.length && x[at] === y[at]) at++;
  const from = Math.max(0, at - 60);
  const cut = (s) => `${from > 0 ? '…' : ''}${s.slice(from, from + 160)}${s.length > from + 160 ? '…' : ''}`;
  return [`  a: ${cut(x)}`, `  b: ${cut(y)}`];
}

function capped(lines) {
  if (lines.length <= LIST_LIMIT) return lines;
  return [...lines.slice(0, LIST_LIMIT), `  … and ${lines.length - LIST_LIMIT} more`];
}

function entityLines(a, b) {
  const byId = (list) => Map.groupBy(list, (e) => `${plain(e.index)}:${plain(e.generation)}`);
  const [left, right] = [byId(a), byId(b)];
  const lines = [];
  for (const id of new Set([...left.keys(), ...right.keys()])) {
    const [xs, ys] = [left.get(id) ?? [], right.get(id) ?? []];
    if (same(xs, ys)) continue;
    const name = (xs[0] ?? ys[0]).components?.Name;
    const label = `  entity ${id}${typeof name === 'string' ? ` (${name})` : ''}`;
    if (!xs.length || !ys.length) lines.push(`${label}: only in ${xs.length ? 'a' : 'b'}`);
    else if (xs.length !== ys.length) lines.push(`${label}: ${xs.length} in a, ${ys.length} in b`);
    else {
      const keys = xs.flatMap((x, i) => {
        const components = differingKeys(x.components, ys[i].components);
        // `components` itself is named when null and {} differ with no component to name.
        return differingKeys(x, ys[i]).flatMap((k) => (k === 'components' && components.length ? components : [k]));
      });
      lines.push(`${label}: ${[...new Set(keys)].join(', ')}`);
    }
  }
  // The arrays differ, so with every id's entities equal only their order can.
  return lines.length ? capped(lines) : ['  same entities, in another order'];
}

function keyframeLines(a, b, fields) {
  const lines = [`  fields: ${fields.join(', ')}`];
  for (const field of fields) {
    if (field === 'entities' && Array.isArray(a.entities) && Array.isArray(b.entities)) {
      lines.push(...entityLines(a.entities, b.entities));
    } else {
      lines.push(`  ${field}:`, ...excerpt(own(a, field), own(b, field)).map((l) => `  ${l}`));
    }
  }
  return lines;
}

// Returns { different, lines } for one pair of files; `seen` collects the keyframe field names.
function compare(fileA, fileB, options, seen) {
  const read = (file, fn) => {
    try {
      return fn();
    } catch (err) {
      if (err instanceof Unreadable || err.code) throw new Unreadable(`${file}: ${err.message}`);
      throw err;
    }
  };
  const a = read(fileA, () => open(fileA));
  const b = read(fileB, () => open(fileB));
  const headerA = read(fileA, () => parseHeader(inflate(a.headerBody, FRAME_CEILING)));
  const headerB = read(fileB, () => parseHeader(inflate(b.headerBody, FRAME_CEILING)));

  const lines = [];
  let different = false;
  for (const key of differingKeys(headerA, headerB)) {
    const allowed = options.headerOnly && HEADER_HASHES.includes(key);
    different ||= !allowed;
    lines.push(`header ${allowed ? 'allowed' : 'differs'}: ${key}`, ...excerpt(own(headerA, key), own(headerB, key)));
  }

  const count = Math.max(a.records.length, b.records.length);
  const allowedFields = new Map();
  let differing = 0;
  let first;
  let firstKeyframe;
  for (let i = 0; i < count; i++) {
    const [x, y] = [a.records[i], b.records[i]];
    const treeX = x && read(fileA, () => parseBody(x.kind, body(a, x)));
    const treeY = y && read(fileB, () => parseBody(y.kind, body(b, y)));
    const paired = x && y && x.kind === y.kind && x.frame === y.frame;
    const keyframes = paired && x.kind === KEYFRAME;
    for (const [record, tree] of [[x, treeX], [y, treeY]]) {
      if (record?.kind === KEYFRAME && isObject(tree)) for (const key of Object.keys(tree)) seen.add(key);
    }
    if (paired && same(treeX, treeY)) continue;
    if (keyframes) {
      const fields = differingKeys(treeX, treeY);
      const refused = fields.filter((f) => !options.allow.has(f));
      for (const f of fields) if (options.allow.has(f)) allowedFields.set(f, (allowedFields.get(f) ?? 0) + 1);
      if (refused.length === 0) continue;
      firstKeyframe ??= { i, frame: x.frame, lines: keyframeLines(treeX, treeY, refused) };
    }
    differing++;
    first ??= { i, x, y, treeX, treeY };
  }

  for (const [field, n] of allowedFields) {
    lines.push(`allowed: keyframe field ${field} differs in ${n} keyframe${n === 1 ? '' : 's'}`);
  }
  if (a.records.length !== b.records.length) lines.push(`${a.records.length} records in a, ${b.records.length} in b`);
  if (first) {
    different = true;
    const { i, x, y, treeX, treeY } = first;
    const name = (r) => (r ? `${KINDS[r.kind]}, frame ${r.frame}` : 'no record');
    lines.push(`${differing} record${differing === 1 ? ' differs' : 's differ'}`);
    const both = x && y && x.kind === y.kind && x.frame === y.frame;
    lines.push(`first: record #${i + 1}: ${both ? name(x) : `a has ${name(x)}; b has ${name(y)}`}`);
    if (!(both && x.kind === KEYFRAME)) lines.push(...excerpt(treeX, treeY));
  }
  if (firstKeyframe) {
    if (firstKeyframe.i !== first.i) {
      lines.push(`first differing keyframe: record #${firstKeyframe.i + 1}: keyframe, frame ${firstKeyframe.frame}`);
    }
    lines.push(...firstKeyframe.lines);
  }
  return { different, lines };
}

// The `.lrp` files under `dir` by relative path, and the links not followed, each with why.
function recordings(dir) {
  const root = realpathSync(dir);
  const files = new Map();
  const links = [];
  const walk = (sub) => {
    for (const entry of readdirSync(path.join(dir, sub), { withFileTypes: true })) {
      const name = path.posix.join(sub, entry.name);
      const file = path.join(dir, name);
      const recording = /\.lrp$/i.test(entry.name);
      if (entry.isSymbolicLink()) {
        const target = realpathSync(file);
        const directory = statSync(target).isDirectory();
        const inside = path.relative(root, target).split(path.sep)[0] !== '..' && !path.isAbsolute(path.relative(root, target));
        if (!inside && (directory || recording)) links.push([file, 'a link out of the folder']);
        // Its target is walked where it is, but the other side's link may name another folder.
        else if (directory) links.push([file, 'a link to a folder']);
        else if (recording) files.set(name, file);
      } else if (entry.isDirectory()) walk(name);
      else if (recording) files.set(name, file);
    }
  };
  walk('');
  if (files.size === 0) fail(`${dir}: no .lrp file in this folder`);
  return { files, links };
}

function main() {
  let values;
  let positionals;
  try {
    ({ values, positionals } = parseArgs({
      allowPositionals: true,
      options: {
        allow: { type: 'string', multiple: true, default: [] },
        'header-only': { type: 'boolean', default: false },
        help: { type: 'boolean', short: 'h', default: false },
      },
    }));
  } catch (err) {
    fail(err.message);
  }
  if (values.help) {
    const help = [];
    for (const l of readFileSync(fileURLToPath(import.meta.url), 'utf8').split('\n')) {
      if (l.startsWith('#!')) continue;
      if (l.startsWith('//')) help.push(l.slice(3));
      else if (help.length) break;
    }
    console.log(help.join('\n'));
    return 0;
  }
  if (positionals.length !== 2) fail('expected two files or two folders (see --help)');
  if (typeof zlib.zstdDecompressSync !== 'function') {
    fail(`Node ${process.versions.node} has no zstd; use Node 22.15 or later`);
  }

  const options = {
    allow: new Set(values.allow.flatMap((v) => v.split(',')).filter(Boolean)),
    headerOnly: values['header-only'],
  };
  const [a, b] = positionals;
  let folders;
  try {
    folders = [a, b].map((p) => statSync(p).isDirectory());
  } catch (err) {
    fail(err.message);
  }
  if (folders[0] !== folders[1]) fail('cannot compare a file with a folder');

  let code = 0;
  const seen = new Set();
  const pairs = [];
  if (folders[0]) {
    const [left, right] = [recordings(a), recordings(b)];
    for (const [link, why] of [...left.links, ...right.links]) {
      console.error(`replay-diff: ${link}: ${why}, not followed`);
      code = 2;
    }
    for (const name of [...new Set([...left.files.keys(), ...right.files.keys()])].sort()) {
      const [fileA, fileB] = [left.files.get(name), right.files.get(name)];
      if (fileA && fileB) pairs.push([name, fileA, fileB]);
      else {
        console.error(`replay-diff: ${name}: only in ${fileA ? a : b}`);
        code = 2;
      }
    }
  } else {
    pairs.push([undefined, a, b]);
  }

  let differingFiles = 0;
  let unreadableFiles = 0;
  for (const [name, fileA, fileB] of pairs) {
    try {
      const { different, lines } = compare(fileA, fileB, options, seen);
      if (different) {
        differingFiles++;
        code = Math.max(code, 1);
      }
      if (lines.length > 0) console.log([...(name ? [`== ${name}`] : []), ...lines].join('\n'));
    } catch (err) {
      if (!(err instanceof Unreadable)) throw err;
      console.error(`replay-diff: ${err.message}`);
      unreadableFiles++;
      code = 2;
    }
  }

  for (const field of options.allow) {
    if (!seen.has(field)) console.error(`replay-diff: --allow: no keyframe has a field '${field}'`);
  }
  const compared = folders[0] ? `${pairs.length} pair${pairs.length === 1 ? '' : 's'} compared, ` : '';
  const beyond = options.allow.size || options.headerOnly ? ' beyond what is allowed' : '';
  if (code === 0) console.log(`${compared}no difference${beyond}`);
  else if (folders[0]) {
    const unread = unreadableFiles ? `, ${unreadableFiles} unreadable` : '';
    console.log(`${differingFiles} of ${pairs.length} paired files differ${unread}`);
  }
  return code;
}

// Exit 1 means "different": a failure of the tool must not pass for one.
process.on('uncaughtException', (err) => fail(err.message));
process.exitCode = main();
