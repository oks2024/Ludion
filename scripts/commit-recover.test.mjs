#!/usr/bin/env node
// Tests for scripts/commit.mjs: a killed run is finished by the next.
// The scratch worlds and the fake `lore` come from commit-test-world.mjs. Nothing touches this
// checkout.
//
// Usage:  node --test scripts/commit-recover.test.mjs
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import assert from 'node:assert/strict';
import { readdirSync, rmSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';
import { noreply, makeWorld, expectCode, assertLinearMirror, remoteFile, trackedPrivateWorld, FOREIGN, CONFIG_LINE, assertMirrorIsLore, times, pending, published, killed } from './commit-test-world.mjs';

const carries = (w) => w.remote('log', '--format=%B', 'main').split('Also carries: [lore 2 |').length - 1;

describe('commit.mjs: a killed run', { concurrency: true }, () => {
  for (const point of [
    'before-lore-commit',
    'after-lore-commit',
    'before-lore-push',
    'after-lore-push',
    'before-git-push',
    'after-git-push',
    'before-main',
    'after-main',
  ]) {
    test(`67. killed ${point}, the next run leaves the mirror equal to Lore`, async (t) => {
      const w = makeWorld(t);
      const a = w.workspace('a');
      a.write('x.txt', 'one\n');
      await killed(a, point, 'first change', 'x.txt');
      a.write('x.txt', 'two\n');
      expectCode(await a.start(['second change', 'x.txt']).done, 0);

      assertMirrorIsLore(w);
      assert.equal(remoteFile(w, 'x.txt'), 'two');
      // A recovery publishes nothing itself: the run that follows names the held commit.
      const held = ['after-lore-commit', 'before-lore-push', 'after-lore-push', 'before-git-push'].includes(point);
      assert.equal(times(w, 'first change'), held || point === 'before-lore-commit' ? 0 : 1);
      assert.equal(carries(w), held ? 1 : 0);
      assert.equal(times(w, 'second change'), 1);
      assertLinearMirror(w);
      assert.equal(a.git('rev-parse', 'HEAD'), w.remote('rev-parse', 'main'));
      assert.equal(pending(a), '');
      assert.deepEqual(a.lore().staged, {});
      assert.deepEqual(readdirSync(path.join(a.dir, '.git')).filter((f) => f.startsWith('ludion-commit')), []);
    });
  }

  test('68. a private-only commit, killed, never publishes its message', async (t) => {
    const { w, a } = trackedPrivateWorld(t);
    a.write('ci/private/n.md', 'notes\n');
    await killed(a, 'after-lore-commit', 'secret words', 'ci/private/n.md');
    a.write('x.txt', 'X\n');
    expectCode(await a.start(['add x', 'x.txt']).done, 0);
    assert.doesNotMatch(a.git('log', '--all', '--format=%B', 'master'), /secret words/);
    assert.equal(a.git('show', 'HEAD:ci/private/n.md'), 'orig');
    assert.equal(pending(a), '');
  });

  test('69. a --no-push run killed after `lore commit` is held, never pushed', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const tip = w.remote('rev-parse', 'main');
    a.write('x.txt', 'X\n');
    await killed(a, 'after-lore-commit', 'first change', 'x.txt', '--no-push');
    a.write('y.txt', 'Y\n');
    const r = await a.start(['second change', 'y.txt']).done;
    expectCode(r, 2);
    assert.match(r.out, /not pushed yet/);
    assert.equal(w.server().rev, 1);
    assert.equal(w.remote('rev-parse', 'main'), tip);
    assert.match(a.git('log', '-1', '--format=%B'), /^first change\n/);
    assert.equal(pending(a), '');
  });

  test('70. a wrong address keeps the record until a run with the right one', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const tip = w.remote('rev-parse', 'main');
    a.write('x.txt', 'X\n');
    await killed(a, 'after-lore-commit', 'first change', 'x.txt');
    a.git('config', 'user.email', FOREIGN);
    a.write('y.txt', 'Y\n');
    const r = a.commit('second change', 'y.txt');
    expectCode(r, 2);
    assert.match(r.out, CONFIG_LINE);
    assert.notEqual(pending(a), '');
    assert.equal(w.remote('rev-parse', 'main'), tip);
    a.git('config', 'user.email', noreply('a'));
    expectCode(a.commit('second change', 'y.txt'), 0);
    assert.equal(times(w, 'first change'), 0);
    assert.equal(carries(w), 1);
    assertMirrorIsLore(w);
  });

  test('71. a record Lore does not bear out is reported once and dropped', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('d.txt', 'D\n');
    expectCode(a.commit('add d', 'd.txt'), 0);
    a.write('x.txt', 'X\n');
    a.write('k.txt', 'K\n');
    rmSync(path.join(a.dir, 'd.txt'));
    await killed(a, 'after-lore-commit', 'first change', 'x.txt', 'k.txt', 'd.txt');
    a.setLore({ files: { ...a.lore().files, 'x.txt': Buffer.from('other\n').toString('base64') } });
    a.write('y.txt', 'Y\n');
    const r = a.commit('second change', 'y.txt', '--offline');
    expectCode(r, 0);
    // The differing file is the reason; the repair covers all the run was to publish.
    assert.match(r.out, /cannot be finished[^\n]*\ncommit:   x\.txt\ncommit: repair it with:\n[^\n]*--mirror-only "<message>" "k\.txt" "x\.txt" "d\.txt"/);
    assert.equal(pending(a), '');
    assert.equal(times(w, 'first change'), 0);
    assert.ok(!published(w).includes('x.txt'));
  });
});
