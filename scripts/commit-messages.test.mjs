#!/usr/bin/env node
// Tests for scripts/commit.mjs: the messages published over a mirror commit held back earlier.
// The scratch worlds and the fake `lore` come from commit-test-world.mjs. Nothing touches this
// checkout.
//
// Usage:  node --test scripts/commit-messages.test.mjs
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import assert from 'node:assert/strict';
import path from 'node:path';
import { describe, test } from 'node:test';
import { assertLinearMirror, assertNeverPublished, expectCode, makeWorld, remoteFile } from './commit-test-world.mjs';

describe('commit.mjs', { concurrency: true }, () => {
  // A private-only commit writes a mirror commit when it carries one held locally; its message was
  // never scanned, so none of it may be published.
  for (const [label, hold, holdCode] of [
    ['--no-push', (w, a) => a.commit('add c', 'c.txt', '--no-push'), 0],
    [
      'an unreachable remote',
      (w, a) => {
        a.git('remote', 'set-url', 'origin', path.join(w.root, 'missing.git'));
        const r = a.commit('add c', 'c.txt');
        a.git('remote', 'set-url', 'origin', w.bare);
        return r;
      },
      1,
    ],
  ]) {
    test(`29. a private-only commit carrying a mirror commit held by ${label} publishes no message of its own`, (t) => {
      const w = makeWorld(t);
      const a = w.workspace('a');
      a.write('.gitignore', '.lore/\n/ci/private/\n');
      expectCode(a.commit('declare private', '.gitignore'), 0);
      a.write('c.txt', 'C\n');
      expectCode(hold(w, a), holdCode);
      a.write('ci/private/n.md', 'notes\n');
      expectCode(a.commit('private words', 'ci/private/n.md', ...(label === '--no-push' ? ['--offline'] : [])), 0);

      assert.equal(remoteFile(w, 'c.txt'), 'C');
      assert.doesNotMatch(w.remote('log', '--all', '--format=%B'), /private words/);
      const [own, held] = ['private words', 'add c'].map((m) => w.server().log.find((l) => l.message === m));
      assert.equal(
        w.remote('log', '-1', '--format=%B', 'main'),
        'Mirror catch-up: earlier changes that had not reached the remote\n\n' +
          `[lore ${own.rev} | ${own.sig}]\nAlso carries: [lore ${held.rev} | ${held.sig}]`,
      );
      assertNeverPublished(w, 'ci/private/n.md');
      assertLinearMirror(w);
    });
  }

  // The title follows what the commit adds to the mirror, not what it names: none of these adds
  // anything public, so each publishes the held commit under the neutral title.
  for (const [label, args] of [
    ['a parent directory', ['ci']],
    ['--all', ['--all']],
    ['beside an unchanged public file', ['ci/private/n.md', 'README.md']],
  ]) {
    for (const hold of ['--no-push', 'an unreachable remote']) {
      test(`37. private changes committed as ${label} publish no message, over a commit held by ${hold}`, (t) => {
        const w = makeWorld(t);
        const a = w.workspace('a');
        // `scripts/` holds the copies under test, which `--all` must not publish.
        a.write('.gitignore', '.lore/\nscripts/\n/ci/private/\n');
        a.write('ci/tools/a.sh', 'one\n');
        expectCode(a.commit('declare private', '.gitignore', 'ci'), 0);
        a.write('c.txt', 'C\n');
        if (hold === '--no-push') {
          expectCode(a.commit('add c', 'c.txt', '--no-push'), 0);
        } else {
          a.git('remote', 'set-url', 'origin', path.join(w.root, 'missing.git'));
          expectCode(a.commit('add c', 'c.txt'), 1);
          a.git('remote', 'set-url', 'origin', w.bare);
        }
        a.write('ci/private/n.md', 'notes\n');
        expectCode(a.commit('private words', ...args, ...(hold === '--no-push' ? ['--offline'] : [])), 0);

        assert.equal(remoteFile(w, 'c.txt'), 'C');
        assert.doesNotMatch(w.remote('log', '--all', '--format=%B'), /private words/);
        assert.match(w.remote('log', '-1', '--format=%B', 'main'), /^Mirror catch-up: earlier changes/);
        assertNeverPublished(w, 'ci/private/n.md');
        assertLinearMirror(w);
      });
    }
  }

  // A held --mirror-only untracks a private file the remote still has. The next mirror build puts it
  // back from the tip, which is nothing that commit adds, so its message stays out.
  for (const [label, args] of [
    ['a parent directory', ['ci']],
    ['--all', ['--all']],
    ['beside an unchanged public file', ['ci/private/n.md', 'README.md']],
  ]) {
    test(`42. a held untracking does not publish the message of private changes committed as ${label}`, (t) => {
      const w = makeWorld(t);
      const a = w.workspace('a');
      a.write('ci/tools/a.sh', 'one\n');
      a.write('ci/private/n.md', 'orig\n');
      expectCode(a.commit('add ci', 'ci'), 0);
      a.write('.gitignore', '.lore/\nscripts/\n/ci/private/\n');
      expectCode(a.commit('declare private', '.gitignore'), 0);
      a.write('c.txt', 'C\n');
      expectCode(a.commit('add c', 'c.txt', '--no-push'), 0);
      expectCode(a.commit('--mirror-only', 'untrack', 'README.md', '--no-push'), 0);
      assert.ok(!a.git('ls-files').split('\n').includes('ci/private/n.md'));

      a.write('ci/private/n.md', 'edit\n');
      expectCode(a.commit('private words', ...args, '--offline'), 0);
      assert.equal(remoteFile(w, 'c.txt'), 'C');
      assert.equal(remoteFile(w, 'ci/private/n.md'), 'orig');
      assert.doesNotMatch(w.remote('log', '--all', '--format=%B'), /private words/);
      assertLinearMirror(w);
    });
  }
});
