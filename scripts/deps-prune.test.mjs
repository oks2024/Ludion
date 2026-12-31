// node --test scripts/deps-prune.test.mjs
//
// Every deletion here happens inside a scratch folder the test made under the temp dir; link targets
// live inside that folder too.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, existsSync, linkSync, rmSync, copyFileSync, readdirSync, utimesSync, symlinkSync, openSync, closeSync } from 'node:fs';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import path from 'node:path';
import * as prune from './deps-prune.mjs';

const { pruneDeps, parseOsoLine, isLinkedOutput, ownerPrefix, holdCargoLock } = prune;

const darwin = process.platform === 'darwin' ? false : 'needs the macOS toolchain (nm, clang, perl)';
const HASH = '0123456789abcdef';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** A `target/debug/deps` directory in a fresh temp tree. */
function fixture() {
  const root = mkdtempSync(path.join(os.tmpdir(), 'deps-prune-'));
  const dir = path.join(root, 'debug', 'deps');
  mkdirSync(dir, { recursive: true });
  return { root, dir, lock: path.join(root, 'debug', '.cargo-lock') };
}

/** `holdCargoLock` that lets go when `t` ends, however it ends: a lock child left alive hangs the run. */
async function take(t, lock, waitMs, options) {
  const hold = await holdCargoLock(lock, waitMs, options);
  if (hold.status === 'held') t.after(() => hold.release());
  return hold;
}

async function held(t, lock, waitMs = 1000) {
  writeFileSync(lock, '', { flag: 'a' });
  const hold = await take(t, lock, waitMs);
  assert.equal(hold.status, 'held', hold.reason);
  return hold;
}

test('parseOsoLine reads loose objects only', () => {
  assert.equal(parseOsoLine('0000000000000000 - 00 0001 OSO /abs/deps/x-0123.a.b.rcgu.o'), 'x-0123.a.b.rcgu.o');
  assert.equal(parseOsoLine('0000000000000000 - 00 0001 OSO /abs/dir with space/deps/x y.rcgu.o'), 'x y.rcgu.o');
  assert.equal(parseOsoLine('0000000000000000 - 00 0001 OSO /abs/libx.rlib(member.o)'), null);
  assert.equal(parseOsoLine('0000000100000000 T _main'), null);
});

test('isLinkedOutput and ownerPrefix', () => {
  assert.ok(isLinkedOutput(`app-${HASH}`));
  assert.ok(isLinkedOutput(`libmacro-${HASH}.dylib`));
  assert.ok(!isLinkedOutput(`libdep-${HASH}.rlib`));
  assert.ok(!isLinkedOutput(`app-${HASH}.d`));
  assert.ok(!isLinkedOutput(`app-${HASH}.cgu.s1.rcgu.o`));
  assert.equal(ownerPrefix(`app-${HASH}`), `app-${HASH}.`);
  assert.equal(ownerPrefix(`libmacro-${HASH}.dylib`), `macro-${HASH}.`);
});

test('under the threshold nothing is deleted and no lock is taken', async (t) => {
  const { root, dir, lock } = fixture();
  writeFileSync(path.join(dir, 'a.o'), 'x');
  const hold = await held(t, lock);
  const r = await pruneDeps(dir, { threshold: 5, lockWaitMs: 10 });
  assert.deepEqual(r, { before: 1, removed: 0, after: 1, busy: false });
  assert.ok(existsSync(path.join(dir, 'a.o')));
  await hold.release();
  rmSync(root, { recursive: true });
});

test('a missing directory is not fatal', async () => {
  assert.equal(await pruneDeps(path.join(os.tmpdir(), 'deps-prune-absent-xyz', 'deps'), { threshold: 1 }), null);
});

function buildApp(dir) {
  const c = path.join(dir, 'app.c');
  writeFileSync(c, 'int main(void){return 0;}\n');
  const live = path.join(dir, `app-${HASH}.cgu.s1.rcgu.o`);
  execFileSync('clang', ['-g', '-c', c, '-o', live]);
  const exe = path.join(dir, `app-${HASH}`);
  execFileSync('clang', ['-g', live, '-o', exe]);
  rmSync(c);
  return { live, exe };
}

test('only objects no executable names are removed', { skip: darwin }, async () => {
  const { root, dir } = fixture();
  const { live, exe } = buildApp(dir);
  // A stale name on the live object's inode, fresh by every timestamp: age cannot tell it from a live one.
  const stale = path.join(dir, `app-${HASH}.cgu.s0.rcgu.o`);
  linkSync(live, stale);
  const dead = path.join(dir, `dep-${HASH}.x.y.rcgu.o`);
  writeFileSync(dead, 'x');
  const rlib = path.join(dir, `libdep-${HASH}.rlib`);
  writeFileSync(rlib, 'x');
  const r = await pruneDeps(dir, { threshold: 1 });
  assert.equal(r.busy, false);
  assert.equal(r.removed, 2);
  assert.ok(existsSync(live));
  assert.ok(!existsSync(stale));
  assert.ok(!existsSync(dead));
  assert.ok(existsSync(rlib));
  assert.ok(existsSync(exe));
  assert.equal(spawnSync(exe).status, 0);
  rmSync(root, { recursive: true });
});

test('objects of an output nm cannot read are kept', { skip: darwin }, async () => {
  const { root, dir } = fixture();
  writeFileSync(path.join(dir, `bad-${HASH}`), 'not a mach-o file');
  const obj = path.join(dir, `bad-${HASH}.x.y.rcgu.o`);
  writeFileSync(obj, 'x');
  const r = await pruneDeps(dir, { threshold: 1 });
  assert.equal(r.removed, 0);
  assert.ok(existsSync(obj));
  rmSync(root, { recursive: true });
});

test('a busy cargo lock prunes no deps', async (t) => {
  const { root, dir, lock } = fixture();
  writeFileSync(path.join(dir, `dep-${HASH}.x.y.rcgu.o`), 'x');
  writeFileSync(path.join(dir, 'pad'), 'x');
  const hold = await held(t, lock);
  const busy = await pruneDeps(dir, { threshold: 1, lockWaitMs: 500 });
  assert.deepEqual(busy, { before: 2, removed: 0, after: 2, busy: true });
  await hold.release();
  rmSync(root, { recursive: true });
});

test('the deps prune waits for the lock', { skip: darwin }, async (t) => {
  const { root, dir, lock } = fixture();
  const dead = path.join(dir, `dep-${HASH}.x.y.rcgu.o`);
  writeFileSync(dead, 'x');
  writeFileSync(path.join(dir, 'pad'), 'x');
  const hold = await held(t, lock);
  const waiting = pruneDeps(dir, { threshold: 1, lockWaitMs: 5000 });
  await sleep(600);
  await hold.release();
  const served = await waiting;
  assert.equal(served.busy, false);
  assert.equal(served.removed, 1);
  assert.ok(!existsSync(dead));
  rmSync(root, { recursive: true });
});

// ── the lock ──

test('the lock answers held, then busy, then held again once released', async (t) => {
  const { root, lock } = fixture();
  const first = await held(t, lock);
  assert.equal(await first.held(), true);
  assert.equal((await take(t, lock, 300)).status, 'busy');
  await first.release();
  assert.equal(await first.held(), false);
  await (await held(t, lock)).release();
  rmSync(root, { recursive: true });
});

test('a lock that cannot be taken says why, and is not busy', async (t) => {
  const { root, lock } = fixture();
  const absent = await take(t, lock, 300);
  assert.equal(absent.status, 'cannot');
  assert.ok(absent.reason);
  assert.ok(!existsSync(lock), 'the lock file must not be created');
  writeFileSync(lock, '');
  const noProgram = await take(t, lock, 300, { program: path.join(root, 'no-such-program') });
  assert.equal(noProgram.status, 'cannot');
  assert.match(noProgram.reason, /ENOENT/);
  rmSync(root, { recursive: true });
});

test('a lock whose child died is not held', async (t) => {
  const { root, lock } = fixture();
  const hold = await held(t, lock);
  process.kill(hold.pid);
  assert.equal(await hold.held(), false);
  await hold.release();
  await (await held(t, lock)).release();
  rmSync(root, { recursive: true });
});

test('a path with quotes and spaces is data to the lock child', async (t) => {
  const { root } = fixture();
  const dir = path.join(root, "a b'; $x `y");
  mkdirSync(dir);
  await (await held(t, path.join(dir, '.cargo-lock'))).release();
  rmSync(root, { recursive: true });
});

test('the lock is released when the process holding it dies', async (t) => {
  const { root, lock } = fixture();
  writeFileSync(lock, '');
  const script = `import(${JSON.stringify(new URL('./deps-prune.mjs', import.meta.url).href)}).then(async (m) => { const h = await m.holdCargoLock(process.argv[1], 1000); console.log(h.status); setInterval(() => {}, 1000); });`;
  const holder = spawn(process.execPath, ['-e', script, lock], { stdio: ['ignore', 'pipe', 'inherit'] });
  t.after(() => holder.kill('SIGKILL'));
  const said = await new Promise((r) => holder.stdout.once('data', (d) => r(String(d).trim())));
  assert.equal(said, 'held');
  holder.kill('SIGKILL');
  await new Promise((r) => holder.on('close', r));
  await (await held(t, lock, 10000)).release();
  rmSync(root, { recursive: true });
});

// ── incremental folders ──

const DAY = 86_400_000;
const hashOf = (n) => n.toString(36).padStart(13, '0');

/** A scratch checkout holding `target/<profile>/.cargo-lock`. */
function checkout(profiles = ['debug']) {
  const root = mkdtempSync(path.join(os.tmpdir(), 'inc-prune-'));
  const target = path.join(root, 'target');
  for (const profile of profiles) {
    mkdirSync(path.join(target, profile, 'incremental'), { recursive: true });
    writeFileSync(path.join(target, profile, '.cargo-lock'), '');
  }
  return { root, target, inc: path.join(target, profiles[0], 'incremental') };
}

/** Sets every timestamp of `dir`'s tree to `ms` before now, children first. */
function age(dir, ms) {
  const then = new Date(Date.now() - ms);
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) age(p, ms);
    else if (e.isFile()) utimesSync(p, then, then);
  }
  utimesSync(dir, then, then);
}

/** An incremental folder `<crate>-<hash n>` of `bytes` bytes, last written `days` ago. */
function folder(inc, crate, n, days, bytes = 10) {
  const dir = path.join(inc, `${crate}-${hashOf(n)}`);
  mkdirSync(path.join(dir, 's-abc'), { recursive: true });
  writeFileSync(path.join(dir, 's-abc', 'dep-graph.bin'), Buffer.alloc(bytes));
  age(dir, days * DAY);
  return dir;
}

/** Old and newer folders of one crate inside `inc`: the older one goes unless a rule saves it. */
function pair(inc) {
  return [folder(inc, 'a', 1, 10), folder(inc, 'a', 2, 5)];
}

const run = (c, options = {}) => prune.pruneIncremental(c.target, { checkout: c.root, maxBytes: 1e9, dryRun: false, lockWaitMs: 5000, ...options });
const names = (paths) => paths.map((p) => path.basename(p)).sort();
const gone = (result) => names(result.removed.map((f) => f.path));
const lockOf = (c) => path.join(c.target, 'debug', '.cargo-lock');

test('old folders go and the newest of each crate stays', async () => {
  const c = checkout(['debug', 'release']);
  const old = folder(c.inc, 'a', 1, 10);
  const newest = folder(c.inc, 'a', 2, 5);
  const lone = folder(c.inc, 'b', 3, 30);
  const fresh = folder(c.inc, 'c', 4, 1);
  const beside = folder(c.inc, 'c', 5, 2);
  const release = path.join(c.target, 'release', 'incremental');
  const oldRelease = folder(release, 'a', 6, 9);
  const newRelease = folder(release, 'a', 7, 8);
  const r = await run(c);
  assert.equal(r.reason, null);
  assert.deepEqual(gone(r), names([old, oldRelease]));
  assert.equal(r.removedBytes, 20);
  assert.ok(!existsSync(old) && !existsSync(oldRelease));
  for (const kept of [newest, lone, fresh, beside, newRelease]) assert.ok(existsSync(kept), kept);
  assert.equal(r.overLimit, false);
  assert.deepEqual(readdirSync(c.inc).filter((n) => n.startsWith('.')), []);
  rmSync(c.root, { recursive: true });
});

test('over the limit the oldest go first, and what stays above it is said', async () => {
  const c = checkout();
  const oldest = folder(c.inc, 'a', 1, 2.5, 100);
  const older = folder(c.inc, 'a', 2, 2, 100);
  const young = folder(c.inc, 'a', 3, 1, 100);
  const newest = folder(c.inc, 'a', 4, 0.5, 100);
  const r = await run(c, { maxBytes: 250 });
  assert.deepEqual(gone(r), names([oldest, older]));
  assert.ok(existsSync(young) && existsSync(newest));
  assert.equal(r.keptBytes, 200);
  assert.equal(r.overLimit, false);
  const all = await run(c, { maxBytes: 50 });
  assert.deepEqual(gone(all), names([young]));
  assert.equal(all.overLimit, true);
  assert.ok(existsSync(newest));
  rmSync(c.root, { recursive: true });
});

test('a caller that says nothing about dryRun removes nothing', async () => {
  const c = checkout();
  const [old] = pair(c.inc);
  const r = await prune.pruneIncremental(c.target, { checkout: c.root, maxBytes: 0, lockWaitMs: 5000 });
  assert.deepEqual(gone(r), names([old]));
  assert.ok(existsSync(old));
  rmSync(c.root, { recursive: true });
});

test('a folder changed between the first look and the lock stays', async () => {
  const c = checkout();
  const [old] = pair(c.inc);
  // The first look is made before the call returns, the second only once the lock child answers.
  const waiting = run(c);
  const now = new Date();
  utimesSync(path.join(old, 's-abc', 'dep-graph.bin'), now, now);
  const r = await waiting;
  assert.deepEqual(r.removed, []);
  assert.ok(existsSync(old));
  rmSync(c.root, { recursive: true });
});

// A nested checkout's own prune and lock rules are its business, whatever its folders look like.
for (const marker of ['.git', '.lore', 'scripts/deps-prune.mjs']) {
  test(`a target of a nested checkout, told by its ${marker}, is left alone`, async () => {
    const c = checkout();
    const nested = path.join(c.root, 'nested');
    const inc = path.join(nested, 'sub', 'target', 'debug', 'incremental');
    mkdirSync(inc, { recursive: true });
    writeFileSync(path.join(inc, '..', '.cargo-lock'), '');
    const [old] = pair(inc);
    mkdirSync(path.join(nested, path.dirname(marker)), { recursive: true });
    writeFileSync(path.join(nested, marker), '');
    const r = await prune.pruneIncremental(path.join(nested, 'sub', 'target'), { checkout: c.root, maxBytes: 0, dryRun: false, lockWaitMs: 5000 });
    assert.match(r.reason ?? '', /another checkout/);
    assert.deepEqual(r.removed, []);
    assert.ok(existsSync(old));
    rmSync(c.root, { recursive: true });
  });
}

test('dryRun removes nothing, takes no lock and returns the list', async (t) => {
  const c = checkout();
  const [old] = pair(c.inc);
  const hold = await held(t, lockOf(c));
  const r = await run(c, { dryRun: true, lockProgram: path.join(c.root, 'no-such-program') });
  assert.deepEqual(gone(r), names([old]));
  assert.ok(r.removed[0].ageMs > 9 * DAY);
  assert.equal(r.removed[0].bytes, 10);
  assert.ok(existsSync(old));
  await hold.release();
  rmSync(c.root, { recursive: true });
});

test('a busy lock removes nothing', async (t) => {
  const c = checkout();
  const [old] = pair(c.inc);
  const hold = await held(t, lockOf(c));
  const r = await run(c, { lockWaitMs: 300 });
  assert.deepEqual(r.busy, ['debug']);
  assert.deepEqual(r.cannotLock, []);
  assert.deepEqual(r.removed, []);
  assert.ok(existsSync(old));
  await hold.release();
  rmSync(c.root, { recursive: true });
});

test('a missing lock program is "cannot lock", not busy', async () => {
  const c = checkout();
  const [old] = pair(c.inc);
  const r = await run(c, { lockProgram: path.join(c.root, 'no-such-program') });
  assert.deepEqual(r.busy, []);
  assert.equal(r.cannotLock.length, 1);
  assert.match(r.cannotLock[0].reason, /ENOENT/);
  assert.ok(existsSync(old));
  rmSync(c.root, { recursive: true });
});

test('a lock lost midway stops the prune', async () => {
  const c = checkout();
  const first = folder(c.inc, 'a', 1, 12);
  const second = folder(c.inc, 'a', 2, 11);
  folder(c.inc, 'a', 3, 5);
  let calls = 0;
  const r = await run(c, {
    beforeEach: ({ lockPid }) => {
      if (++calls === 2) process.kill(lockPid);
    },
  });
  assert.deepEqual(r.lost, ['debug']);
  assert.deepEqual(gone(r), names([first]));
  assert.ok(!existsSync(first) && existsSync(second));
  rmSync(c.root, { recursive: true });
});

for (const level of ['target', 'profile', 'incremental', 'folder', 'a child of the folder']) {
  test(`a link as ${level}: nothing is removed`, async () => {
    const root = mkdtempSync(path.join(os.tmpdir(), 'inc-link-'));
    const real = path.join(root, 'real');
    const realInc = path.join(real, 'debug', 'incremental');
    mkdirSync(realInc, { recursive: true });
    writeFileSync(path.join(real, 'debug', '.cargo-lock'), '');
    const target = path.join(root, 'target');
    const inc = path.join(target, 'debug', 'incremental');
    const link = (from, to) => symlinkSync(to, from, 'junction');
    let victim;
    if (level === 'target') {
      [victim] = pair(realInc);
      link(target, real);
    } else if (level === 'profile') {
      [victim] = pair(realInc);
      mkdirSync(target);
      link(path.join(target, 'debug'), path.join(real, 'debug'));
    } else {
      mkdirSync(path.join(target, 'debug'), { recursive: true });
      writeFileSync(path.join(target, 'debug', '.cargo-lock'), '');
      if (level === 'incremental') {
        [victim] = pair(realInc);
        link(inc, realInc);
      } else {
        mkdirSync(inc);
        const elsewhere = folder(real, 'a', 1, 10);
        if (level === 'folder') {
          folder(inc, 'a', 2, 5);
          link(path.join(inc, `a-${hashOf(1)}`), elsewhere);
          victim = elsewhere;
        } else {
          const holder = folder(inc, 'a', 1, 10);
          link(path.join(holder, 's-link'), elsewhere);
          // Newer than the link itself, so only the link keeps the holder.
          folder(inc, 'a', 2, -1 / 24);
          victim = path.join(holder, 's-abc', 'dep-graph.bin');
        }
      }
    }
    // A day ahead, so a link's own fresh timestamp is not what saves anything.
    const r = await prune.pruneIncremental(target, { checkout: root, maxBytes: 0, dryRun: false, lockWaitMs: 5000, now: Date.now() + DAY });
    assert.deepEqual(r.removed, []);
    assert.ok(existsSync(victim));
    assert.ok(existsSync(path.join(real, 'debug', '.cargo-lock')));
    rmSync(root, { recursive: true });
  });
}

test('a target outside the checkout is left alone, and said', async () => {
  const c = checkout();
  const [old] = pair(c.inc);
  const other = mkdtempSync(path.join(os.tmpdir(), 'inc-other-'));
  for (const root of [other, c.target]) {
    const r = await run(c, { checkout: root });
    assert.match(r.reason, /not inside this checkout/);
    assert.deepEqual(r.removed, []);
    assert.ok(existsSync(old));
  }
  rmSync(other, { recursive: true });
  rmSync(c.root, { recursive: true });
});

test('a profile without .cargo-lock is left alone, and none is created', async () => {
  const c = checkout();
  const [old] = pair(c.inc);
  rmSync(lockOf(c));
  const r = await run(c, { maxBytes: 0 });
  assert.deepEqual(r.removed, []);
  assert.deepEqual(r.noLockFile, ['debug']);
  assert.ok(existsSync(old));
  assert.ok(!existsSync(lockOf(c)));
  rmSync(c.root, { recursive: true });
});

test("names that are not cargo's are left alone", async () => {
  const c = checkout();
  const odd = ['a-123', 'a', `a-b-${hashOf(1)}`, `a-${hashOf(1)}.bak`, `.hidden-${hashOf(1)}`, '.pruned-x-a', '.pruned-1-a-123'].map((name) => {
    const dir = path.join(c.inc, name);
    mkdirSync(dir);
    writeFileSync(path.join(dir, 'f'), 'x');
    age(dir, 10 * DAY);
    return dir;
  });
  const file = path.join(c.inc, `a-${hashOf(2)}`);
  writeFileSync(file, 'x');
  utimesSync(file, new Date(0), new Date(0));
  folder(c.inc, 'a', 3, 5);
  const r = await run(c, { maxBytes: 0 });
  assert.deepEqual(r.removed, []);
  for (const p of [...odd, file]) assert.ok(existsSync(p), p);
  rmSync(c.root, { recursive: true });
});

test('a folder changed in the last ten minutes is left alone, however deep the change', async () => {
  const c = checkout();
  const [old] = pair(c.inc);
  const minuteAgo = new Date(Date.now() - 60_000);
  utimesSync(path.join(old, 's-abc', 'dep-graph.bin'), minuteAgo, minuteAgo);
  folder(c.inc, 'a', 3, 0);
  const r = await run(c, { maxBytes: 0 });
  assert.ok(existsSync(old));
  assert.ok(!r.removed.some((f) => f.path === old));
  rmSync(c.root, { recursive: true });
});

test('a folder with a held-open file is left whole', { skip: process.platform === 'win32' ? false : 'only Windows refuses the rename' }, async () => {
  const c = checkout();
  const [old] = pair(c.inc);
  const file = path.join(old, 's-abc', 'dep-graph.bin');
  const fd = openSync(file, 'r+');
  const r = await run(c);
  closeSync(fd);
  assert.deepEqual(r.removed, []);
  assert.equal(r.failed.length, 1);
  assert.ok(existsSync(file));
  rmSync(c.root, { recursive: true });
});

test('a left-over .pruned folder of an earlier run is removed, under the lock only', async (t) => {
  const c = checkout();
  const left = path.join(c.inc, `.pruned-4242-a-${hashOf(1)}`);
  mkdirSync(left);
  writeFileSync(path.join(left, 'f'), 'xxxx');
  const hold = await held(t, lockOf(c));
  assert.deepEqual((await run(c, { lockWaitMs: 300 })).removed, []);
  assert.ok(existsSync(left));
  await hold.release();
  const r = await run(c);
  assert.equal(r.removedBytes, 4);
  assert.ok(!existsSync(left));
  rmSync(c.root, { recursive: true });
});

test('one lock set serves both prunes and waits once', async (t) => {
  const c = checkout();
  pair(c.inc);
  const deps = path.join(c.target, 'debug', 'deps');
  mkdirSync(deps);
  writeFileSync(path.join(deps, 'a'), 'x');
  writeFileSync(path.join(deps, 'b'), 'x');
  const hold = await held(t, lockOf(c));
  const locks = prune.cargoLocks(1500);
  t.after(() => locks.releaseAll());
  assert.equal((await pruneDeps(deps, { threshold: 1, locks })).busy, true);
  assert.ok(locks.waitedMs >= 1500);
  assert.equal(locks.remainingMs, 0);
  assert.deepEqual((await run(c, { locks })).busy, ['debug']);
  await hold.release();
  assert.equal((await run(c, { locks })).removed.length, 1);
  assert.equal((await take(t, lockOf(c), 100)).status, 'busy', 'the set keeps its lock until releaseAll');
  await locks.releaseAll();
  await (await held(t, lockOf(c))).release();
  rmSync(c.root, { recursive: true });
});

test('settings: removal is on unless turned off, and the limit', () => {
  const settings = (env) => prune.incrementalSettings(env);
  for (const value of [undefined, '', 'on']) {
    assert.deepEqual(settings({ LUDION_INCREMENTAL_PRUNE: value }), { maxBytes: 40 * 2 ** 30, dryRun: false }, `'${value}'`);
  }
  assert.deepEqual(settings({ LUDION_INCREMENTAL_PRUNE: 'off' }), { maxBytes: 40 * 2 ** 30, dryRun: true });
  for (const value of ['OFF', 'Off', ' off', 'off ', 'ON', '0', 'false', 'no', 'lsit']) {
    const unknown = settings({ LUDION_INCREMENTAL_PRUNE: value });
    assert.equal(unknown.dryRun, true, `'${value}'`);
    assert.ok(unknown.warning.includes(`'${value}'`), unknown.warning);
  }
  assert.deepEqual(settings({ LUDION_INCREMENTAL_MAX_GB: '2' }), { maxBytes: 2 * 2 ** 30, dryRun: false });
  for (const bad of ['-1', 'forty', ' ', 'Infinity']) assert.ok(settings({ LUDION_INCREMENTAL_MAX_GB: bad }).error, bad);
});

/** What `check.mjs` does with its environment, on a scratch target. */
async function likeCheck(c, env) {
  const options = { checkout: c.root, ...prune.incrementalSettings(env) };
  const result = await prune.pruneIncremental(c.target, { ...options, lockWaitMs: 5000 });
  return prune.describeIncremental(result, options);
}

test('"off" leaves a removable folder and says how to remove it; unset removes it', async () => {
  const c = checkout();
  const [old, newer] = pair(c.inc);
  const listed = await likeCheck(c, { LUDION_INCREMENTAL_PRUNE: 'off' });
  assert.ok(existsSync(old));
  assert.deepEqual(readdirSync(c.inc).sort(), names([old, newer]));
  assert.equal(listed.summary, 'incremental prune: would remove 0.00 GB in 1 incremental folder(s), 1 folder(s) of 0.00 GB stay; unset LUDION_INCREMENTAL_PRUNE to remove them');
  assert.equal(listed.list.length, 1);
  const removed = await likeCheck(c, {});
  assert.ok(!existsSync(old) && existsSync(newer));
  assert.equal(removed.summary, 'incremental prune: removed 0.00 GB in 1 incremental folder(s), 1 folder(s) of 0.00 GB stay');
  const nothing = await likeCheck(c, { LUDION_INCREMENTAL_PRUNE: 'off' });
  assert.equal(nothing.summary, 'incremental prune: would remove 0.00 GB in 0 incremental folder(s), 1 folder(s) of 0.00 GB stay (nothing is older than 3 days and the rest is under the limit)');
  rmSync(c.root, { recursive: true });
});

test("the command lists unless told --remove, on its own checkout's target", async () => {
  const c = checkout();
  const [old] = pair(c.inc);
  mkdirSync(path.join(c.root, 'scripts'));
  const script = path.join(c.root, 'scripts', 'deps-prune.mjs');
  copyFileSync(fileURLToPath(new URL('./deps-prune.mjs', import.meta.url)), script);
  const cli = (variable, ...args) => {
    const env = { ...process.env, LUDION_INCREMENTAL_PRUNE: variable, LUDION_INCREMENTAL_MAX_GB: '' };
    return spawnSync(process.execPath, [script, ...args], { cwd: c.root, env, encoding: 'utf8' });
  };
  for (const [variable, ...args] of [['', '--list'], [''], ['on'], ['on', '--list']]) {
    const listed = cli(variable, '--incremental', 'target', ...args);
    assert.equal(listed.status, 0, listed.stderr);
    assert.match(listed.stdout, /would remove .*; --remove removes them/);
    assert.ok(listed.stdout.includes(path.basename(old)));
    assert.ok(existsSync(old));
  }
  for (const bad of [['--incremental'], ['--incremental', 'target', '--lsit'], ['--incremental', 'target', '--list', '--remove'], ['--remove'], []]) {
    assert.equal(cli('', ...bad).status, 2, bad.join(' '));
    assert.ok(existsSync(old));
  }
  const removed = cli('list', '--incremental', 'target', '--remove');
  assert.equal(removed.status, 0, removed.stderr);
  assert.ok(!existsSync(old));
  rmSync(c.root, { recursive: true });
});

// ── against a real cargo ──

const noCargo = spawnSync('cargo', ['--version']).status === 0 ? false : 'no cargo';

test('cargo waits for the held lock, and the prune finds a running build busy', { skip: noCargo, timeout: 120_000 }, async (t) => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'inc-cargo-'));
  const target = path.join(root, 'target');
  mkdirSync(path.join(root, 'src'));
  writeFileSync(path.join(root, 'Cargo.toml'), '[package]\nname = "probe"\nversion = "0.0.0"\nedition = "2021"\n\n[workspace]\n');
  writeFileSync(path.join(root, 'src', 'lib.rs'), '');
  writeFileSync(
    path.join(root, 'build.rs'),
    'fn main() {\n    println!("cargo:rerun-if-env-changed=PROBE_MARK");\n    if let Ok(mark) = std::env::var("PROBE_MARK") {\n        std::fs::write(mark, "").unwrap();\n        std::thread::sleep(std::time::Duration::from_secs(5));\n    }\n}\n',
  );
  const env = { ...process.env, CARGO_TARGET_DIR: target, CARGO_BUILD_JOBS: '1', CARGO_INCREMENTAL: '1' };
  delete env.PROBE_MARK;
  const cargo = (args, extra = {}) => {
    const child = spawn('cargo', [...args, '--offline'], { cwd: root, env: { ...env, ...extra }, stdio: ['ignore', 'ignore', 'pipe'] });
    t.after(() => child.kill());
    const out = { child, err: '' };
    child.stderr.on('data', (d) => (out.err += d));
    out.done = new Promise((r) => child.on('close', r));
    return out;
  };
  const first = cargo(['check']);
  assert.equal(await first.done, 0, first.err);

  const lock = path.join(target, 'debug', '.cargo-lock');
  const hold = await held(t, lock);
  writeFileSync(path.join(root, 'src', 'lib.rs'), 'pub fn a() {}\n');
  const waiting = cargo(['check']);
  await sleep(3000);
  assert.equal(waiting.child.exitCode, null, `cargo did not wait:\n${waiting.err}`);
  assert.match(waiting.err, /Blocking waiting for file lock/);
  await hold.release();
  assert.equal(await waiting.done, 0, waiting.err);

  const [old, newer] = pair(path.join(target, 'debug', 'incremental'));
  const mark = path.join(root, 'mark');
  const build = cargo(['build'], { PROBE_MARK: mark });
  while (!existsSync(mark)) {
    assert.equal(build.child.exitCode, null, build.err);
    await sleep(50);
  }
  const during = await prune.pruneIncremental(target, { checkout: root, maxBytes: 1e9, dryRun: false, lockWaitMs: 500 });
  assert.deepEqual(during.busy, ['debug']);
  assert.ok(existsSync(old) && existsSync(newer));
  assert.equal(await build.done, 0, build.err);
  await prune.pruneIncremental(target, { checkout: root, maxBytes: 1e9, dryRun: false, lockWaitMs: 5000 });
  assert.ok(!existsSync(old) && existsSync(newer));
  rmSync(root, { recursive: true });
});
