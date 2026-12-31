#!/usr/bin/env node
// Tests for scripts/commit.mjs: its refusals, one run per clone, and commit-lib.mjs.
// The scratch worlds and the fake `lore` come from commit-test-world.mjs. Nothing touches this
// checkout.
//
// Usage:  node --test scripts/commit-guards.test.mjs
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';
import { foreignIndexPaths, foreignStaged, isNoreply, ownUnstageTargets, parseStagedCount, parseStagedSet, parseSyncState } from './commit-lib.mjs';
import { hex, noreply, makeWorld, expectCode, assertLinearMirror, remoteFile, pushContribution, FOREIGN, CONFIG_LINE } from './commit-test-world.mjs';

describe('commit.mjs', { concurrency: true }, () => {
  test('31. an address outside users.noreply.github.com refuses a commit before Lore is touched', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('x.txt', 'X\n');
    for (const [key, wrong, right] of [
      ['user.email', /author and committer/, noreply('a')],
      ['author.email', /the author address/, noreply('a')],
      ['committer.email', /the committer address/, noreply('a')],
    ]) {
      a.git('config', key, FOREIGN);
      const r = a.commit('add x', 'x.txt');
      expectCode(r, 2);
      assert.match(r.out, wrong);
      assert.match(r.out, CONFIG_LINE);
      assert.match(r.out, /GIT_AUTHOR_EMAIL.*GIT_COMMITTER_EMAIL/);
      assert.ok(!r.out.includes(FOREIGN), `the address was printed:\n${r.out}`);
      assert.equal(w.server().rev, 1);
      assert.deepEqual(a.lore().staged, {});
      a.git('config', key, right);
    }
    a.git('config', 'user.email', 'A@Users.NoReply.GitHub.com');
    expectCode(a.commit('add x', 'x.txt'), 0);
  });

  test('32. --mirror-only and --import refuse the same address and write nothing', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    pushContribution(w, 'f.txt', 'F\n');
    a.git('config', 'user.email', FOREIGN);
    const head = a.git('rev-parse', 'HEAD');
    for (const args of [['--mirror-only', 'm', 'README.md'], ['--import']]) {
      const r = a.commit(...args);
      expectCode(r, 2);
      assert.match(r.out, CONFIG_LINE);
    }
    assert.ok(!existsSync(path.join(a.dir, 'f.txt')));
    assert.equal(a.git('rev-parse', 'HEAD'), head);
    assert.equal(w.server().rev, 1);
  });
});

// Outside the concurrent suite: these watch processes that run beside the test, which a sibling's
// synchronous spawn would stall.
describe('commit.mjs: one run per clone', () => {
  const lockFile = (a) => path.join(a.dir, '.git', 'ludion-commit.lock');
  const holdLock = (a, holder) => writeFileSync(lockFile(a), JSON.stringify({ startedAt: new Date().toISOString(), title: 'the other title', ...holder }));
  const until = async (what, predicate) => {
    for (const end = Date.now() + 60_000; !predicate(); await new Promise((r) => setTimeout(r, 25))) {
      assert.ok(Date.now() < end, `timed out waiting for ${what}`);
    }
  };

  test('53. two runs started together both land, each with its own message and files', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    w.setServer({ commitDelayMs: 3000 });
    a.write('one.txt', '1\n');
    a.write('two.txt', '2\n');
    const first = a.start(['add one', 'one.txt']);
    await until('the first run to stage', () => Object.keys(a.lore().staged).length);
    const second = a.start(['add two', 'two.txt']);
    const [r1, r2] = await Promise.all([first.done, second.done]);
    expectCode(r1, 0);
    expectCode(r2, 0);
    assert.match(r2.out, new RegExp(`pid ${first.child.pid}.*add one`));
    assert.deepEqual(w.server().log.map((l) => [l.message, l.paths]), [['add one', ['one.txt']], ['add two', ['two.txt']]]);
    assert.deepEqual(['one.txt', 'two.txt'].map((f) => remoteFile(w, f)), ['1', '2']);
    assertLinearMirror(w);
    assert.ok(!existsSync(lockFile(a)));
  });

  for (const [label, holder] of [
    ['a dead process', () => ({ pid: spawnSync(process.execPath, ['-e', '']).pid })],
    ['a run older than any can be, whose pid was reused', () => ({ pid: process.pid, startedAt: new Date(Date.now() - 2 * 3600_000).toISOString() })],
  ]) {
    test(`54. a lock left by ${label} is taken over`, (t) => {
      const w = makeWorld(t);
      const a = w.workspace('a');
      holdLock(a, holder());
      a.write('x.txt', 'X\n');
      expectCode(a.commit('add x', 'x.txt'), 0);
      assert.ok(!existsSync(lockFile(a)));
    });
  }

  test('55. a held lock ends the wait with exit 2, nothing touched', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    holdLock(a, { pid: process.pid });
    a.write('x.txt', 'X\n');
    const r = await a.start(['add x', 'x.txt'], { LUDION_COMMIT_LOCK_WAIT_MS: '1500' }).done;
    expectCode(r, 2);
    assert.match(r.out, new RegExp(`pid ${process.pid}.*the other title`));
    assert.equal(w.server().rev, 1);
    assert.deepEqual(a.lore().staged, {});
    assert.equal(JSON.parse(readFileSync(lockFile(a), 'utf8')).pid, process.pid);
  });

  test('56. a waiter names the holder again, and killed it leaves no file', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    holdLock(a, { pid: process.pid });
    a.write('x.txt', 'X\n');
    const run = a.start(['add x', 'x.txt'], { LUDION_COMMIT_LOCK_REPEAT_MS: '300' });
    await until('the holder to be named again', () => run.out().split('the other title').length > 2 || run.child.exitCode !== null);
    assert.equal(run.child.exitCode, null, run.out());
    run.child.kill();
    await run.done;
    assert.deepEqual(readdirSync(path.join(a.dir, '.git')).filter((f) => f.startsWith('ludion-commit')), ['ludion-commit.lock']);
    assert.equal(JSON.parse(readFileSync(lockFile(a), 'utf8')).pid, process.pid);
  });
});

describe('commit.mjs: unpushed work and what people met', { concurrency: true }, () => {
  function world(t, opts = { remote: false }) {
    const w = makeWorld(t, opts);
    const a = w.workspace('a', opts.remote ? {} : { init: 'master' });
    return { w, a };
  }
  const refused = (w, a, r, rev) => {
    expectCode(r, 2);
    assert.equal(w.server().rev, rev);
    assert.deepEqual(a.lore().staged, {});
  };

  test('57. a commit over an unpushed revision is refused, and passes with --offline', (t) => {
    const { w, a } = world(t);
    a.write('x.txt', 'X\n');
    expectCode(a.commit('add x', 'x.txt', '--no-push'), 0);
    a.write('y.txt', 'Y\n');
    const r = a.commit('add y', 'y.txt');
    refused(w, a, r, 1);
    assert.match(r.out, /revision 2 is not pushed yet: run `lore push`, then commit again/);
    assert.equal(a.lore().rev, 2);
    expectCode(a.commit('add y', 'y.txt', '--offline'), 0);
    assert.equal(w.server().rev, 3);
  });

  test('58. an unreachable Lore server is refused, naming --offline and its cost', (t) => {
    const { w, a } = world(t);
    w.setServer({ offline: true });
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    refused(w, a, r, 1);
    assert.equal(a.lore().rev, 1);
    assert.match(r.out, /--offline/);
    assert.match(r.out, /merged by hand/);
    const offline = a.commit('add x', 'x.txt', '--offline');
    expectCode(offline, 1); // committed here, and the push failed
    assert.equal(a.lore().rev, 2);
  });

  for (const [label, statusData] of [
    ['diverged', { isLocalAhead: 1, isRemoteAhead: 1 }],
    ['in an unknown state', { isLocalAhead: 0, isRemoteAhead: 0, revisionRemote: hex('f') }],
  ]) {
    test(`59. a branch ${label} is refused without a sync, --offline or not`, (t) => {
      const { w, a } = world(t);
      w.setServer({ statusData });
      a.write('x.txt', 'X\n');
      for (const flags of [[], ['--offline']]) {
        const r = a.commit('add x', 'x.txt', ...flags);
        refused(w, a, r, 1);
        assert.match(r.out, /lore-merge/);
      }
      assert.equal(a.lore().syncCalls, undefined);
    });
  }

  test('60. --all with nothing to commit still catches the mirror up over an unpushed revision', (t) => {
    const { a } = world(t);
    a.write('x.txt', 'X\n');
    expectCode(a.commit('add x', 'x.txt', '--no-push'), 0);
    const r = a.commit('sweep', '--all');
    expectCode(r, 0);
    assert.match(r.out, /git mirror caught up/);
    a.write('y.txt', 'Y\n');
    const dirty = a.commit('sweep', '--all');
    expectCode(dirty, 2);
    assert.match(dirty.out, /not pushed yet/);
  });

  test('65. --all with only a staged move is refused over an unpushed revision', (t) => {
    const { w, a } = world(t);
    a.write('x.txt', 'X\n');
    expectCode(a.commit('add x', 'x.txt', '--no-push'), 0);
    renameSync(path.join(a.dir, 'x.txt'), path.join(a.dir, 'y.txt'));
    a.setLore({ staged: { 'x.txt': null, 'y.txt': Buffer.from('X\n').toString('base64') } });
    w.setServer({ moves: [['x.txt', 'y.txt']] });
    const r = a.commit('move x', '--all');
    expectCode(r, 2);
    assert.match(r.out, /not pushed yet/);
    assert.equal(a.lore().rev, 2);
  });

  test('66. --all over a pending merge is refused before any scan', (t) => {
    const { a } = world(t);
    a.setLore({ pendingMerge: true });
    a.write('x.txt', 'X\n');
    const r = a.commit('sweep', '--all');
    expectCode(r, 2);
    assert.match(r.out, /merge is pending/);
    assert.equal(a.lore().scanCalls, undefined);
  });

  test('61. a deleted folder keeps its message', (t) => {
    const { w, a } = world(t, { remote: true });
    a.write('spike/src/main.rs', 'fn main() {}\n');
    expectCode(a.commit('add spike', 'spike'), 0);
    rmSync(path.join(a.dir, 'spike'), { recursive: true });
    expectCode(a.commit('delete spike', 'spike'), 0);
    assert.match(w.remote('log', '-1', '--format=%B', 'main'), /^delete spike\n/);
    assert.throws(() => remoteFile(w, 'spike/src/main.rs'));
  });

  test('62. without .git the recipe to restore the mirror is printed', (t) => {
    const { a } = world(t);
    rmSync(path.join(a.dir, '.git'), { recursive: true, force: true });
    const r = a.commit('add x', 'x.txt');
    expectCode(r, 2);
    for (const step of ['git init -b main', 'git remote add origin <url>', 'git fetch origin main', 'git reset origin/main', 'users.noreply.github.com']) {
      assert.ok(r.out.includes(step), `missing ${step}:\n${r.out}`);
    }
  });

  test('63. a failed lore sync says what to do with a local edit', (t) => {
    const { w, a } = world(t);
    w.setServer({ rev: 2, sig: hex('2'), failSync: 'sync failed: local changes would be overwritten' });
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    expectCode(r, 1);
    assert.match(r.out, /also changed on the server, even in another place/);
    assert.match(r.out, /keep a copy/);
  });

  test('64. a change of letter case says to rename through another name', (t) => {
    const { w, a } = world(t);
    w.setServer({ failStage: 'Error: name case mismatch' });
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    assert.notEqual(r.code, 0);
    assert.match(r.out, /through another name, in two commits/);
  });
});

describe('commit-lib', () => {
  test('isNoreply takes the whole domain, any case', () => {
    assert.ok(isNoreply('1+a@users.noreply.github.com'));
    assert.ok(isNoreply('A@USERS.NOREPLY.GITHUB.COM'));
    for (const bad of ['a@notusers.noreply.github.com', 'users.noreply.github.com', 'a@users.noreply.github.com.test', '']) {
      assert.ok(!isNoreply(bad), bad);
    }
  });

  // Verbatim `lore status` output from Lore 0.8.6: staged lines carry a trailing space.
  const STATUS = [
    `On branch main revision 1 -> ${'a'.repeat(64)}`,
    'Changes staged for commit:',
    'M a.txt ',
    'A n/ ',
    'A n/q.txt ',
    'Changes not staged for commit:',
    'M b.txt',
    'Untracked files:',
    '',
  ].join('\n');

  test('parseStagedSet reads only the staged block, trimming the trailing space', () => {
    assert.deepEqual(parseStagedSet(STATUS), [
      { kind: 'M', path: 'a.txt' },
      { kind: 'A', path: 'n/' },
      { kind: 'A', path: 'n/q.txt' },
    ]);
    assert.deepEqual(parseStagedSet(['On branch main', 'Changes not staged for commit:', 'M b.txt', ''].join('\n')), []);
  });

  // `lore stage move` lines (Lore 0.8.6): kind `V`, `old -> new`, trailing space.
  const MOVES = ['Changes staged for commit:', 'V a.txt -> c.txt ', 'V d/ -> dd/ ', ''].join('\n');

  test('a move line parses to its two ends and is owned only when both are named', () => {
    const staged = parseStagedSet(MOVES);
    assert.deepEqual(staged, [
      { kind: 'V', path: 'c.txt', from: 'a.txt' },
      { kind: 'V', path: 'dd/', from: 'd/' },
    ]);
    assert.deepEqual(foreignStaged(staged, ['a.txt', 'c.txt', 'd', 'dd']), []);
    assert.deepEqual(foreignStaged(staged, ['c.txt', 'd', 'dd']).map((e) => e.from), ['a.txt']);
    assert.equal(foreignStaged(staged, []).length, 2);
    // `lore unstage <new>` alone drops the whole `V` line (scratch-repo check), so no `from` target.
    assert.deepEqual(ownUnstageTargets(staged, ['c.txt']), ['c.txt']);
  });

  test('parseStagedCount reads the three real shapes and refuses the rest', () => {
    assert.equal(parseStagedCount('Staging 3 files (1 modified, 2 added)'), 3);
    assert.equal(parseStagedCount('Staging 1 directories (1 added),  2 files (2 added)'), 2);
    assert.equal(parseStagedCount('No changes staged'), 0);
    assert.equal(parseStagedCount(''), null);
    assert.equal(parseStagedCount('Staging nothing'), null);
  });

  test('foreignStaged owns the named paths and the directories above them', () => {
    const staged = parseStagedSet(STATUS);
    assert.deepEqual(foreignStaged(staged, ['n/q.txt']).map((e) => e.path), ['a.txt']);
    assert.deepEqual(foreignStaged(staged, ['a.txt', 'n']).map((e) => e.path), []);
    assert.deepEqual(foreignStaged(staged, ['.']), []);
    assert.deepEqual(foreignStaged(staged, null), []);
    assert.equal(foreignStaged(staged, []).length, 3);
  });

  test('ownUnstageTargets adds the staged ancestor directories, and --all is the whole tree', () => {
    const staged = parseStagedSet(STATUS);
    assert.deepEqual(ownUnstageTargets(staged, ['n/q.txt']), ['n/q.txt', 'n']);
    assert.deepEqual(ownUnstageTargets(staged, null), ['.']);
  });

  test('parseSyncState reads the revision record and fails closed', () => {
    const local = 'a'.repeat(64);
    const state = (data) => {
      const base = { revisionLocal: local, revisionRemote: local, isLocalAhead: 0, isRemoteAhead: 0, remoteAvailable: 1 };
      return parseSyncState(`${JSON.stringify({ tagName: 'repositoryStatusRevision', data: { ...base, ...data } })}\n{"tagName":"complete","data":{}}\n`);
    };
    const other = 'b'.repeat(64);
    assert.equal(state({}), 'in-sync');
    assert.equal(state({ isRemoteAhead: 1, revisionRemote: other }), 'behind');
    assert.equal(state({ isLocalAhead: 1, revisionRemote: other }), 'ahead');
    assert.equal(state({ isLocalAhead: 1, isRemoteAhead: 1, revisionRemote: other }), 'diverged');
    assert.equal(state({ remoteAvailable: 0, revisionRemote: '0'.repeat(64) }), 'unavailable');
    assert.equal(state({ revisionRemote: other }), 'unknown');
    for (const text of ['', 'not json', '{"tagName":"complete","data":{}}']) assert.equal(parseSyncState(text), 'unknown');
  });

  test('foreignIndexPaths skips owned and private paths', () => {
    assert.deepEqual(foreignIndexPaths(['x.txt', 'd/y.txt', 'ci/private/n.md'], ['x.txt'], ['ci/private']), ['d/y.txt']);
    assert.deepEqual(foreignIndexPaths(['d/y.txt'], null, []), []);
    assert.deepEqual(foreignIndexPaths(['d/y.txt'], [], []), ['d/y.txt']);
  });
});
