#!/usr/bin/env node
// Tests for scripts/commit.mjs: a file some other revision left out of the mirror.
// The scratch worlds and the fake `lore` come from commit-test-world.mjs. Nothing touches this
// checkout.
//
// Usage:  node --test scripts/commit-gaps.test.mjs
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import assert from 'node:assert/strict';
import { rmSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';
import { assertLinearMirror, assertNeverPublished, expectCode, makeWorld, remoteFile } from './commit-test-world.mjs';

describe('commit.mjs', { concurrency: true }, () => {
  // The mirror tree also changes when staging catches up a public file another Lore revision holds,
  // which is nothing of this commit's: the message stays out.
  function privateDeclared(t) {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('.gitignore', '.lore/\nscripts/\n/ci/private/\n');
    a.write('ci/tools/a.sh', 'one\n');
    expectCode(a.commit('declare private', '.gitignore', 'ci'), 0);
    return { w, a };
  }
  // Another workspace's Lore commit reaches the server while GitHub does not.
  function unmirroredByAnother(w) {
    const b = w.workspace('b');
    b.git('remote', 'set-url', 'origin', path.join(w.root, 'missing.git'));
    b.write('ci/tools/b.sh', 'B\n');
    expectCode(b.commit('add b', 'ci/tools/b.sh'), 1);
  }
  // A manual `lore commit`, never mirrored.
  function unmirroredByHand(w, a) {
    a.write('ci/tools/b.sh', 'B\n');
    a.setLore({ files: { ...a.lore().files, 'ci/tools/b.sh': Buffer.from('B\n').toString('base64') } });
  }
  // A commit publishes its own staged files alone: the other revision's file is not one of them, and
  // --mirror-only is the way to publish it.
  function commitPrivate(w, a, args) {
    a.write('ci/private/n.md', 'notes\n');
    const tip = w.remote('rev-parse', 'main');
    expectCode(a.commit('private words', ...args), 0);
    assert.equal(w.remote('rev-parse', 'main'), tip);
    assert.throws(() => remoteFile(w, 'ci/tools/b.sh'));
    expectCode(a.commit('--mirror-only', 'publish b', 'ci/tools/b.sh'), 0);
    assert.equal(remoteFile(w, 'ci/tools/b.sh'), 'B');
    assert.doesNotMatch(w.remote('log', '--all', '--format=%B'), /private words/);
    assertNeverPublished(w, 'ci/private/n.md');
    assertLinearMirror(w);
  }

  for (const [number, source, unmirrored] of [
    [43, "another workspace's unmirrored commit", unmirroredByAnother],
    [44, 'an unmirrored manual Lore commit', unmirroredByHand],
  ]) {
    for (const [label, args] of [
      ['a parent directory', ['ci']],
      ['--all', ['--all']],
      ['beside that file', ['ci/private/n.md', 'ci/tools/b.sh']],
    ]) {
      test(`${number}. private changes committed as ${label} publish no message with a file from ${source}`, (t) => {
        const { w, a } = privateDeclared(t);
        unmirrored(w, a);
        commitPrivate(w, a, args);
      });
    }
  }

  test('45. a staged directory entry is not a public change', (t) => {
    const { w, a } = privateDeclared(t);
    unmirroredByHand(w, a);
    w.setServer({ stagedDirs: ['ci/'] });
    commitPrivate(w, a, ['ci']);
  });

  test('46. a move from a public to a private path keeps the message', (t) => {
    const { w, a } = privateDeclared(t);
    rmSync(path.join(a.dir, 'ci/tools/a.sh'));
    a.write('ci/private/a.sh', 'one\n');
    w.setServer({ moves: [['ci/tools/a.sh', 'ci/private/a.sh']] });
    expectCode(a.commit('move the script away', 'ci/tools/a.sh', 'ci/private/a.sh'), 0);
    assert.match(w.remote('log', '-1', '--format=%B', 'main'), /^move the script away\n/);
    assert.throws(() => remoteFile(w, 'ci/tools/a.sh'));
    assertNeverPublished(w, 'ci/private/a.sh');
  });
});
