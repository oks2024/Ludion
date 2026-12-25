// replay-diff over recordings built here, in scratch folders.
import assert from 'node:assert/strict';
import test from 'node:test';
import { spawnSync } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import zlib from 'node:zlib';

assert.ok(typeof zlib.zstdCompressSync === 'function', `replay-diff needs Node 22.15 or later (zstd), not ${process.versions.node}`);

const ROOT = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const TOOL = path.join(ROOT, 'scripts', 'replay-diff.mjs');
const SCRATCH = mkdtempSync(path.join(os.tmpdir(), 'replay-diff-'));
test.after(() => rmSync(SCRATCH, { recursive: true, force: true }));

const COMMAND = 0;
const INPUT = 1;
const KEYFRAME = 2;

const text = (v) => (typeof v === 'string' ? v : JSON.stringify(v));
// A value is encoded as JSON, a string or Buffer is taken as the bytes, `{ raw }` as the frame itself.
const compress = (value) => zlib.zstdCompressSync(Buffer.isBuffer(value) ? value : Buffer.from(text(value)));
const frameOf = (value) => value?.raw ?? compress(value);

const u32 = (n) => {
  const b = Buffer.alloc(4);
  b.writeUInt32LE(n);
  return b;
};

function lrp({ header, records }) {
  const version = Buffer.alloc(2);
  version.writeUInt16LE(1);
  const head = frameOf(header);
  const parts = [Buffer.from('LRP1'), version, u32(head.length), head];
  for (const [kind, frame, body] of records) {
    const stamp = Buffer.alloc(8);
    stamp.writeBigUInt64LE(BigInt(frame));
    const z = frameOf(body);
    parts.push(Buffer.from([kind]), stamp, u32(z.length), z);
  }
  return Buffer.concat(parts);
}

const HEADER = { format_version: 1, schema_hash: 'aaaa', replay_content_hash: 'bbbb', seed: 0 };
const keyframe = (over = {}) => ({
  frame: 0,
  input: { keys: [] },
  entities: [
    { index: 0, generation: 0, components: { Name: 'camera', Camera: { near: 0.1 } } },
    { index: 1, generation: 0, components: { Name: 'paddle', Transform: { x: 1 } } },
  ],
  ...over,
});
const session = ({ header = HEADER, kf = keyframe(), ticks = 1, extra = [] } = {}) => ({
  header,
  records: [
    [KEYFRAME, 0, kf],
    [INPUT, 0, { kind: 'key_down', key: 'Right' }],
    [COMMAND, 0, { method: 'sim.step', params: { ticks } }],
    ...extra,
  ],
});

let n = 0;
function write(content) {
  const file = path.join(SCRATCH, `${++n}.lrp`);
  writeFileSync(file, Buffer.isBuffer(content) ? content : lrp(content));
  return file;
}

function diff(...args) {
  const r = spawnSync(process.execPath, [TOOL, ...args], { encoding: 'utf8' });
  return { code: r.status, out: r.stdout, err: r.stderr };
}
const compare = (a, b, ...flags) => diff(write(a), write(b), ...flags);

test('equal files are the same', () => {
  const r = compare(session(), session());
  assert.equal(r.code, 0, r.out + r.err);
  assert.match(r.out, /no difference/);
});

test('key order does not count', () => {
  const r = compare(session(), session({ header: { seed: 0, replay_content_hash: 'bbbb', schema_hash: 'aaaa', format_version: 1 } }));
  assert.equal(r.code, 0, r.out + r.err);
});

test('a changed header hash is named, and --header-only allows it out loud', () => {
  const changed = session({ header: { ...HEADER, schema_hash: 'cccc' } });
  const strict = compare(session(), changed);
  assert.equal(strict.code, 1, strict.out + strict.err);
  assert.match(strict.out, /header.*schema_hash/);

  const allowed = compare(session(), changed, '--header-only');
  assert.equal(allowed.code, 0, allowed.out + allowed.err);
  assert.match(allowed.out, /allowed.*schema_hash/);
});

test('--header-only accepts no other header key and no record', () => {
  const seed = compare(session(), session({ header: { ...HEADER, seed: 1 } }), '--header-only');
  assert.equal(seed.code, 1, seed.out + seed.err);
  const record = compare(session(), session({ ticks: 2 }), '--header-only');
  assert.equal(record.code, 1, record.out + record.err);
});

test('a changed input field in a keyframe is named, and --allow input accepts it out loud', () => {
  const changed = session({ kf: keyframe({ input: { keys: ['Left'] } }) });
  const strict = compare(session(), changed);
  assert.equal(strict.code, 1, strict.out + strict.err);
  assert.match(strict.out, /keyframe.*frame 0/);
  assert.match(strict.out, /fields: input/);

  const allowed = compare(session(), changed, '--allow', 'input');
  assert.equal(allowed.code, 0, allowed.out + allowed.err);
  assert.match(allowed.out, /allowed.*input/);

  const other = compare(session(), changed, '--allow', 'entities');
  assert.equal(other.code, 1, other.out + other.err);
});

test('--allow reports a name no keyframe has', () => {
  const r = compare(session(), session(), '--allow', 'inptu');
  assert.match(r.err, /inptu/);
});

test('a changed component names its entity and component', () => {
  const kf = keyframe();
  kf.entities[1].components.Transform = { x: 2 };
  const r = compare(session(), session({ kf }));
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /1:0 \(paddle\).*Transform/);
  assert.doesNotMatch(r.out, /camera/);
});

test('an entity on one side only is named', () => {
  const kf = keyframe();
  kf.entities.push({ index: 2, generation: 1, components: { Name: 'ball' } });
  const r = compare(session(), session({ kf }));
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /2:1 \(ball\).*only in b/);
});

test('an entity that differs outside its components names that key', () => {
  const kf = keyframe();
  kf.entities[1].presentation = true;
  const r = compare(session(), session({ kf }));
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /entity 1:0 \(paddle\): presentation$/m);
});

test('components that are null on one side and empty on the other are named', () => {
  const side = (components) => session({ kf: keyframe({ entities: [{ index: 1, generation: 0, components }] }) });
  const r = compare(side(null), side({}));
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /entity 1:0: components$/m);
});

test('entities in another order say so', () => {
  const kf = keyframe();
  kf.entities.reverse();
  const r = compare(session(), session({ kf }));
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /same entities, in another order/);
});

test('an id that occurs twice is named', () => {
  const kf = keyframe();
  kf.entities.push(kf.entities[1]);
  const r = compare(session(), session({ kf }));
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /entity 1:0 \(paddle\): 1 in a, 2 in b/);
});

test('a changed command shows both sides', () => {
  const r = compare(session(), session({ ticks: 2 }));
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /1 record differs/);
  assert.match(r.out, /command.*frame 0/);
  assert.match(r.out, /"ticks":1/);
  assert.match(r.out, /"ticks":2/);
});

test('one record more on a side is a difference', () => {
  const r = compare(session(), session({ extra: [[COMMAND, 1, { method: 'sim.step' }]] }));
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /3 records in a, 4 in b/);
});

test('a record of another frame is a difference', () => {
  const b = session();
  b.records[2][1] = 5;
  const r = compare(session(), b);
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /frame 5/);
});

test('u64 values that differ only in the last digit differ', () => {
  const kf = (state) => `{"frame":0,"rng":{"state":${state}},"entities":[]}`;
  const r = compare(session({ kf: kf('18446744073709551614') }), session({ kf: kf('18446744073709551615') }));
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /fields: rng/);
});

test('a number inside a string stays a string', () => {
  const r = compare(session({ kf: keyframe({ input: '1' }) }), session({ kf: keyframe({ input: 1 }) }));
  assert.equal(r.code, 1, r.out + r.err);
});

test('a truncated file is unreadable', () => {
  const whole = lrp(session());
  for (const cut of [whole.length - 3, 8, 12]) {
    const r = diff(write(session()), write(whole.subarray(0, cut)));
    assert.equal(r.code, 2, `cut at ${cut}: ${r.out}${r.err}`);
    assert.match(r.err, /truncated|shorter/);
  }
});

test('a decompression bomb is refused', () => {
  const bomb = path.join(ROOT, 'crates/ludion-protocol/tests/zstd-decompression-bomb.lrp');
  const r = diff(bomb, bomb);
  assert.equal(r.code, 2, r.out + r.err);
  assert.match(r.err, /ceiling/);
});

test('usage errors exit 2', () => {
  assert.equal(diff(write(session())).code, 2);
  assert.equal(diff(write(session()), path.join(SCRATCH, 'absent.lrp')).code, 2);
  assert.equal(diff(write(session()), SCRATCH).code, 2);
  assert.equal(diff('--bogus').code, 2);
});

function folder(files) {
  const dir = path.join(SCRATCH, `dir${++n}`);
  mkdirSync(dir);
  for (const [name, content] of Object.entries(files)) writeFileSync(path.join(dir, name), lrp(content));
  return dir;
}

test('folders pair files by name', () => {
  const a = folder({ 'x.lrp': session(), 'y.lrp': session() });
  const same = diff(a, folder({ 'x.lrp': session(), 'y.lrp': session() }));
  assert.equal(same.code, 0, same.out + same.err);
  const changed = diff(a, folder({ 'x.lrp': session(), 'y.lrp': session({ ticks: 2 }) }));
  assert.equal(changed.code, 1, changed.out + changed.err);
  assert.match(changed.out, /y\.lrp/);
});

test('a file missing on one side is an error, and the others are still compared', () => {
  const a = folder({ 'x.lrp': session(), 'y.lrp': session() });
  const r = diff(a, folder({ 'x.lrp': session({ ticks: 2 }) }));
  assert.equal(r.code, 2, r.out + r.err);
  assert.match(r.err, /y\.lrp/);
  assert.match(r.out, /x\.lrp/);
});

test('a file only in b is an error', () => {
  const b = folder({ 'x.lrp': session(), 'y.lrp': session() });
  const r = diff(folder({ 'x.lrp': session() }), b);
  unreadable(r, /y\.lrp: only in /);
  assert.ok(r.err.includes(b), r.err);
});

test('a folder without recordings is an error', () => {
  const r = diff(folder({}), folder({}));
  assert.equal(r.code, 2, r.out + r.err);
  assert.match(r.err, /no \.lrp/);
});

const unreadable = (r, pattern) => {
  assert.equal(r.code, 2, r.out + r.err);
  assert.match(r.err, pattern);
};
const itself = (content) => {
  const file = write(content);
  return diff(file, file);
};
const withBody = (body) => ({ header: HEADER, records: [[COMMAND, 0, body]] });

test('bytes after a frame are unreadable', () => {
  const params = { method: 'sim.step' };
  for (const tail of [Buffer.from('junk'), compress({ method: 'sim.pause' })]) {
    const raw = Buffer.concat([compress(params), tail]);
    unreadable(compare(withBody(params), withBody({ raw })), /bytes after/);
    unreadable(compare(session(), session({ header: { raw: Buffer.concat([compress(HEADER), tail]) } })), /bytes after/);
  }
});

test('a cut frame is unreadable, though Node decompresses it', () => {
  // Past one 128 KiB block, so that the cut frame still gives output.
  const long = JSON.stringify({ params: Array.from({ length: 60000 }, (_, i) => i) });
  const plainFrame = compress(long);
  const checked = zlib.zstdCompressSync(Buffer.from(long), { params: { [zlib.constants.ZSTD_c_checksumFlag]: 1 } });
  const cuts = [plainFrame.subarray(0, plainFrame.length - 1), plainFrame.subarray(0, 6), checked.subarray(0, checked.length - 2), Buffer.alloc(0)];
  for (const raw of cuts) unreadable(itself(withBody({ raw })), /cut short/);
  unreadable(itself(session({ header: { raw: compress(HEADER).subarray(0, -1) } })), /cut short/);
  assert.equal(itself(withBody({ raw: checked })).code, 0);
});

test('a record that is not JSON is refused, also when both sides hold its bytes', () => {
  for (const body of ['{"method":', '{1:2}']) unreadable(itself(withBody(body)), /not valid JSON/);
});

test('a header or keyframe that is not an object is unreadable', () => {
  for (const value of ['[]', 'null', '7', '"x"']) {
    unreadable(itself(session({ header: value })), /header is not a JSON object/);
    unreadable(itself(session({ kf: value })), /keyframe is not a JSON object/);
  }
});

test('an entity that is not an object is unreadable', () => {
  for (const entity of [null, 1, []]) {
    unreadable(compare(session(), session({ kf: keyframe({ entities: [entity] }) })), /entity is not a JSON object/);
  }
});

test('{}, [] and null never equal each other', () => {
  const values = ['{}', '[]', 'null'];
  for (const x of values) {
    for (const y of values.filter((v) => v !== x)) {
      const r = compare(withBody(`{"params":${x}}`), withBody(`{"params":${y}}`));
      assert.equal(r.code, 1, `${x} ${y}: ${r.out}${r.err}`);
    }
  }
});

test('an array differs from an object with the same keys', () => {
  const r = compare(withBody('{"params":["a"]}'), withBody('{"params":{"0":"a"}}'));
  assert.equal(r.code, 1, r.out + r.err);
});

test('a repeated key is refused', () => {
  const twice = '{"method":"sim.step","params":{"ticks":1,"ticks":2}}';
  unreadable(compare(withBody(twice), withBody('{"method":"sim.step","params":{"ticks":2}}')), /repeats a key/);
  unreadable(itself(withBody('{"a":1,"\\u0061":1}')), /repeats a key/);
});

test('invalid UTF-8 is refused', () => {
  const bad = (byte) => withBody(Buffer.concat([Buffer.from('{"a":"'), Buffer.from([byte]), Buffer.from('"}')]));
  unreadable(compare(bad(0xff), bad(0xfe)), /UTF-8/);
});

test('a string that starts with NUL is never taken for a number', () => {
  const r = compare(withBody('{"a":"\\u00001"}'), withBody('{"a":1}'));
  unreadable(r, /NUL/);
});

test('constructor and __proto__ are ordinary keys', () => {
  for (const key of ['__proto__', 'constructor']) {
    const kf = (extra) => `{"frame":0,"entities":[]${extra}}`;
    for (const [a, b] of [['', `,"${key}":{}`], [`,"${key}":1`, `,"${key}":2`]]) {
      const r = compare(session({ kf: kf(a) }), session({ kf: kf(b) }));
      assert.equal(r.code, 1, `${key}: ${r.out}${r.err}`);
      assert.match(r.out, new RegExp(`fields: ${key}`));
      const head = compare(session({ header: `{"seed":0${a}}` }), session({ header: `{"seed":0${b}}` }));
      assert.equal(head.code, 1, `${key}: ${head.out}${head.err}`);
      assert.match(head.out, new RegExp(`header differs: ${key}`));
    }
  }
});

test('an exception nobody catches exits 2 with a message', () => {
  const deep = '['.repeat(200000) + ']'.repeat(200000);
  unreadable(itself(withBody(deep)), /^replay-diff: .*call stack/);
});

test('allowing some of the differing fields still names the others', () => {
  const changed = session({ kf: keyframe({ input: { keys: ['Left'] }, frame: 1 }) });
  const r = compare(session(), changed, '--allow', 'input');
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /allowed.*input/);
  assert.match(r.out, /fields: frame$/m);
});

test('an allowed keyframe does not end the comparison', () => {
  const changed = session({ kf: keyframe({ input: { keys: ['Left'] } }), ticks: 2 });
  const r = compare(session(), changed, '--allow', 'input');
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /command, frame 0/);
});

test('--allow has no effect on other record kinds', () => {
  const r = compare(session(), session({ ticks: 2 }), '--allow', 'params');
  assert.equal(r.code, 1, r.out + r.err);
});

test('a record of another kind is a difference', () => {
  const b = session();
  b.records[2][0] = INPUT;
  const r = compare(session(), b);
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /a has command.*b has input/);
});

test('every differing record is counted', () => {
  const r = compare(session(), session({ kf: keyframe({ frame: 1 }), ticks: 2 }));
  assert.match(r.out, /2 records differ/);
});

test('an allowed header key does not excuse a refused one before it', () => {
  const header = { engine_version: '1', ...HEADER };
  const changed = { ...header, engine_version: '2', schema_hash: 'cccc' };
  const r = compare(session({ header }), session({ header: changed }), '--header-only');
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /header differs: engine_version/);
  assert.match(r.out, /header allowed: schema_hash/);
});

test('--header-only allows replay_content_hash', () => {
  const r = compare(session(), session({ header: { ...HEADER, replay_content_hash: 'cccc' } }), '--header-only');
  assert.equal(r.code, 0, r.out + r.err);
  assert.match(r.out, /allowed.*replay_content_hash/);
});

test('an unknown record kind and an unknown version are unreadable', () => {
  unreadable(itself(session({ extra: [[8, 0, {}]] })), /unknown record kind 8/);
  const bytes = lrp(session());
  bytes.writeUInt16LE(2, 4);
  unreadable(itself(bytes), /version 2/);
});

test('a tail shorter than a record header is unreadable', () => {
  unreadable(compare(session(), Buffer.concat([lrp(session()), Buffer.alloc(5)])), /truncated/);
});

test('small frames may not inflate past the file budget together', () => {
  const body = JSON.stringify({ a: 'x'.repeat(900 * 1024) });
  unreadable(itself({ header: HEADER, records: [0, 1, 2].map((f) => [COMMAND, f, body]) }), /ceiling/);
});

test('a Node without zstd is told so', () => {
  const preload = "data:text/javascript,import zlib from 'node:zlib'; delete zlib.zstdDecompressSync;";
  const file = write(session());
  const r = spawnSync(process.execPath, ['--import', preload, TOOL, file, file], { encoding: 'utf8' });
  assert.equal(r.status, 2, r.stdout + r.stderr);
  assert.match(r.stderr, /Node 22\.15 or later/);
});

test('--help says how records are compared and which Node it needs', () => {
  const r = diff('--help');
  assert.match(r.out, /by position/);
  assert.match(r.out, /22\.15/);
});

test('folders are walked, pair by relative path and take .lrp in any case', () => {
  const tree = (inner) => {
    const dir = folder({ 'X.LRP': session() });
    mkdirSync(path.join(dir, 'sub'));
    writeFileSync(path.join(dir, 'sub', 'y.lrp'), lrp(inner));
    return dir;
  };
  const same = diff(tree(session()), tree(session()));
  assert.equal(same.code, 0, same.out + same.err);
  assert.match(same.out, /^2 pairs compared, no difference$/m);
  const changed = diff(tree(session()), tree(session({ ticks: 2 })));
  assert.equal(changed.code, 1, changed.out + changed.err);
  assert.match(changed.out, /== sub\/y\.lrp/);
});

test('a link out of the folder is not followed', () => {
  const outside = folder({ 'z.lrp': session() });
  const linked = () => {
    const dir = folder({ 'x.lrp': session() });
    symlinkSync(outside, path.join(dir, 'away'), 'junction');
    return dir;
  };
  const r = diff(linked(), linked());
  unreadable(r, /away: a link out of the folder/);
  assert.doesNotMatch(r.out, /z\.lrp|no difference/);
});

test('a link out of the folder in b alone is reported', () => {
  const b = folder({ 'x.lrp': session() });
  symlinkSync(folder({ 'z.lrp': session() }), path.join(b, 'away'), 'junction');
  const r = diff(folder({ 'x.lrp': session() }), b);
  unreadable(r, /away: a link out of the folder/);
  assert.doesNotMatch(r.out, /no difference/);
});

test('a folder link inside the tree is reported, not skipped in silence', () => {
  const tree = (target) => {
    const dir = folder({ 'x.lrp': session() });
    for (const sub of ['s1', 's2']) {
      mkdirSync(path.join(dir, sub));
      writeFileSync(path.join(dir, sub, 'y.lrp'), lrp(session()));
    }
    symlinkSync(path.join(dir, target), path.join(dir, 'link'), 'junction');
    return dir;
  };
  const r = diff(tree('s1'), tree('s2'));
  unreadable(r, /link: a link to a folder, not followed/);
  assert.doesNotMatch(r.out, /no difference/);
});

// Windows creates a file link only for an elevated user or in developer mode.
function fileLink(t, target, link) {
  try {
    symlinkSync(target, link, 'file');
    return true;
  } catch (err) {
    if (err.code !== 'EPERM') throw err;
    t.skip('this user may not create file links (EPERM)');
    return false;
  }
}

test('a link to a file out of the folder is not followed', (t) => {
  const outside = write(session());
  const linked = () => {
    const dir = folder({ 'x.lrp': session() });
    return fileLink(t, outside, path.join(dir, 'away.lrp')) && dir;
  };
  const a = linked();
  if (!a) return;
  const r = diff(a, linked());
  unreadable(r, /away\.lrp: a link out of the folder/);
  assert.doesNotMatch(r.out, /no difference/);
});

test('a file link inside the folder is compared', (t) => {
  const tree = (inner) => {
    const dir = folder({ 'x.lrp': session() });
    writeFileSync(path.join(dir, 'target.bin'), lrp(inner));
    return fileLink(t, path.join(dir, 'target.bin'), path.join(dir, 'y.lrp')) && dir;
  };
  const a = tree(session());
  if (!a) return;
  const r = diff(a, tree(session({ ticks: 2 })));
  assert.equal(r.code, 1, r.out + r.err);
  assert.match(r.out, /== y\.lrp/);
});

const noModes =process.platform === 'win32' || process.getuid() === 0;
test('an unreadable folder exits 2', { skip: noModes && 'file modes do not stop this user' }, () => {
  const dir = folder({ 'x.lrp': session() });
  mkdirSync(path.join(dir, 'locked'), { mode: 0 });
  const r = diff(dir, dir);
  chmodSync(path.join(dir, 'locked'), 0o700);
  unreadable(r, /locked/);
});
