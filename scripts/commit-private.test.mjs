#!/usr/bin/env node
// Tests for scripts/commit.mjs: private paths and the messages published for them.
// The scratch worlds and the fake `lore` come from commit-test-world.mjs. Nothing touches this
// checkout.
//
// Usage:  node --test scripts/commit-private.test.mjs
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';
import { UNRELATED, git, noreply, makeWorld, expectCode, trackedPrivateWorld, loreHolds, FOREIGN, CONFIG_LINE } from './commit-test-world.mjs';

describe('commit.mjs', { concurrency: true }, () => {
  test('10. only --mirror-only untracks a private path (gitignore minus loreignore)', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    a.write('secret/notes.md', 'private\n');
    expectCode(a.commit('add secret', 'secret'), 0);
    assert.ok(a.git('ls-files').split('\n').includes('secret/notes.md'));
    a.write('.gitignore', '.lore/\n/secret/\n');
    expectCode(a.commit('declare secret private', '.gitignore'), 0);
    assert.ok(a.git('ls-files').split('\n').includes('secret/notes.md'));
    a.write('z.txt', 'Z\n');
    expectCode(a.commit('add z', 'z.txt'), 0);
    a.git('reset', '-q', '--mixed', 'HEAD~1');
    expectCode(a.commit('--mirror-only', 'catch z up', 'z.txt'), 0);
    assert.ok(!a.git('ls-files').split('\n').includes('secret/notes.md'));
    assert.ok(existsSync(path.join(a.dir, 'secret', 'notes.md')));
    assert.ok(w.server().files['secret/notes.md']);
  });

  test('11. --mirror-only refuses no paths, --all and private paths', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    a.write('.gitignore', '.lore/\n/secret/\n');
    a.write('secret/notes.md', 'private\n');
    expectCode(a.commit('--mirror-only'), 2);
    expectCode(a.commit('--mirror-only', 'm'), 2);
    expectCode(a.commit('--mirror-only', 'm', '--all', 'x.txt'), 2);
    const priv = a.commit('--mirror-only', 'm', 'secret/notes.md');
    expectCode(priv, 2);
    assert.match(priv.out, /private/);
    assert.equal(w.server().rev, 1);
  });

  test('12. --mirror-only writes the mirror commit alone, at the current Lore revision', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    a.write('y.txt', 'Y\n');
    expectCode(a.commit('add y', 'y.txt'), 0);
    a.write('x.txt', 'X\n');
    expectCode(a.commit('add x', 'x.txt'), 0);
    a.git('reset', '-q', '--mixed', 'HEAD~1');
    assert.ok(!a.git('ls-files').split('\n').includes('x.txt'));
    expectCode(a.commit('--mirror-only', 'catch x up', 'x.txt'), 0);
    assert.ok(a.git('ls-files').split('\n').includes('x.txt'));
    assert.match(a.git('log', '-1', '--format=%B'), /^catch x up\n[\s\S]*\[lore 3 \| [0-9a-f]{64}\]$/);
    assert.equal(w.server().rev, 3);
  });

  test('13. a pending merge refuses a commit and a --mirror-only', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    a.setLore({ pendingMerge: true });
    a.write('x.txt', 'X\n');
    const commit = a.commit('add x', 'x.txt');
    expectCode(commit, 2);
    assert.match(commit.out, /merge is pending/);
    expectCode(a.commit('--mirror-only', 'm', 'README.md'), 2);
    assert.equal(w.server().rev, 1);
    assert.deepEqual(a.lore().staged, {});
  });

  test('14. --mirror-only refuses a path Lore reports as changed', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    a.git('add', '-A');
    a.git('commit', '-q', '-m', 'seed');
    a.write('README.md', 'edited\n');
    const r = a.commit('--mirror-only', 'm', 'README.md');
    expectCode(r, 2);
    assert.match(r.out, /reports as changed/);
    assert.match(r.out, /M README\.md/);
    assert.equal(a.git('rev-list', '--count', 'HEAD'), '1');
  });

  test('14b. --mirror-only of the whole tree (`.`) still refuses a Lore-changed path', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    a.git('add', '-A');
    a.git('commit', '-q', '-m', 'seed');
    a.write('README.md', 'edited\n');
    const r = a.commit('--mirror-only', 'm', '.');
    expectCode(r, 2);
    assert.match(r.out, /reports as changed/);
  });

  test('19. a named parent path or `.` leaves tracked private content out of the mirror', (t) => {
    const { w, a } = trackedPrivateWorld(t);
    a.write('ci/scripts/a.sh', 'two\n');
    a.write('ci/private/n.md', 'edit1\n');
    const r = a.commit('edit', 'ci');
    expectCode(r, 0);
    assert.match(r.out, /mirror leaves out private content under: ci\/private/);
    assert.equal(a.git('show', 'HEAD:ci/private/n.md'), 'orig');
    assert.equal(a.git('show', 'HEAD:ci/scripts/a.sh'), 'two');
    assert.ok(loreHolds(w, 'ci/private/n.md', 'edit1\n'));
    assert.ok(a.git('ls-files').split('\n').includes('ci/private/n.md'));
    a.write('ci/private/n.md', 'edit2\n');
    expectCode(a.commit('edit all', '.'), 0);
    assert.equal(a.git('show', 'HEAD:ci/private/n.md'), 'orig');
    assert.ok(loreHolds(w, 'ci/private/n.md', 'edit2\n'));
  });

  test('20. --all leaves tracked private content out of the mirror and still mirrors the rest', (t) => {
    const { w, a } = trackedPrivateWorld(t);
    a.write('ci/private/n.md', 'edit1\n');
    a.write('z.txt', 'Z\n');
    const r = a.commit('sweep', '--all');
    expectCode(r, 0);
    assert.match(r.out, /mirror leaves out private content under: ci\/private/);
    assert.equal(a.git('show', 'HEAD:z.txt'), 'Z');
    assert.equal(a.git('show', 'HEAD:ci/private/n.md'), 'orig');
    assert.ok(a.git('ls-files').split('\n').includes('ci/private/n.md'));
    assert.ok(loreHolds(w, 'ci/private/n.md', 'edit1\n'));
  });

  test('21. a private checkout with no token list stops the commit with the canary\'s own exit code', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    a.write('ci/teamcity/README.md', 'private\n');
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    expectCode(r, 3);
    assert.match(r.out, /token list/);
    assert.match(r.out, /could not run/);
    assert.doesNotMatch(r.out, /Reword/);
    assert.deepEqual(a.lore().staged, {});
    assert.equal(w.server().rev, 1);
  });
  test('22. staged entries this commit did not make are refused, and left staged', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    a.write(UNRELATED, 'half-finished\n');
    a.setLore({ staged: { [UNRELATED]: Buffer.from('half-finished\n').toString('base64') } });
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    expectCode(r, 2);
    assert.match(r.out, /did not make/);
    assert.match(r.out, new RegExp(UNRELATED));
    assert.equal(w.server().rev, 1);
    assert.deepEqual(Object.keys(a.lore().staged), [UNRELATED]);
  });

  test('23. a failed lore commit unstages only its own entries', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    w.setServer({ failCommit: true });
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    assert.notEqual(r.code, 0);
    assert.equal(w.server().rev, 1);
    assert.deepEqual(a.lore().staged, {});
    assert.deepEqual(a.lore().unstageCalls, ['x.txt']);
  });

  test('24. a stage summary it cannot read fails the bulk guard closed', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    w.setServer({ stageSummary: 'Staged everything, no count' });
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    expectCode(r, 2);
    assert.match(r.out, /could not read how many files/);
    assert.equal(w.server().rev, 1);
    assert.deepEqual(a.lore().staged, {});
  });

  for (const [label, opts] of [['no tip', { remote: false, init: 'master' }], ['a remote', { remote: true }]]) {
    test(`25. git staging nobody should make does not refuse: it is named and dropped (${label})`, (t) => {
      const w = makeWorld(t, { remote: opts.remote });
      const a = w.workspace('a', opts.init ? { init: opts.init } : {});
      a.write('wip-git.txt', 'wip\n');
      a.git('add', 'wip-git.txt');
      a.write('x.txt', 'X\n');
      const r = a.commit('add x', 'x.txt');
      expectCode(r, 0);
      assert.match(r.out, /staging nobody should make by hand; it was dropped[\s\S]*wip-git\.txt/);
      assert.equal(w.server().rev, 2);
      assert.equal(a.git('diff', '--cached', '--name-only'), '');
      assert.equal(a.git('show', 'HEAD:x.txt'), 'X');
      assert.throws(() => a.git('show', 'HEAD:wip-git.txt'));
      assert.equal(a.read('wip-git.txt').toString(), 'wip\n');
    });
  }

  test('26. a commit naming only a tracked private path writes Lore but no mirror commit', (t) => {
    const { w, a } = trackedPrivateWorld(t);
    const head = a.git('rev-parse', 'HEAD');
    a.write('ci/private/n.md', 'edit1\n');
    const r = a.commit('edit private', 'ci/private/n.md');
    expectCode(r, 0);
    assert.match(r.out, /every path is private/);
    assert.equal(a.git('rev-parse', 'HEAD'), head);
    assert.ok(loreHolds(w, 'ci/private/n.md', 'edit1\n'));
  });

  test('33. a private-only commit needs the address only when it would carry a held mirror commit', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('.gitignore', '.lore/\n/ci/private/\n');
    expectCode(a.commit('declare private', '.gitignore'), 0);
    a.git('config', 'user.email', FOREIGN);
    a.write('ci/private/n.md', 'one\n');
    expectCode(a.commit('private one', 'ci/private/n.md'), 0);

    a.git('config', 'user.email', noreply('a'));
    a.write('c.txt', 'C\n');
    expectCode(a.commit('add c', 'c.txt', '--no-push'), 0);
    a.git('config', 'user.email', FOREIGN);
    const rev = w.server().rev;
    a.write('ci/private/n.md', 'two\n');
    const r = a.commit('private two', 'ci/private/n.md', '--offline');
    expectCode(r, 2);
    assert.match(r.out, CONFIG_LINE);
    assert.equal(w.server().rev, rev);
    assert.deepEqual(a.lore().staged, {});
  });

  test('34. without origin a private-only commit needs no address', (t) => {
    const { a } = trackedPrivateWorld(t);
    a.git('config', 'user.email', FOREIGN);
    a.write('ci/private/n.md', 'edit1\n');
    expectCode(a.commit('edit private', 'ci/private/n.md'), 0);
  });

  describe('the message scan follows the mirror', () => {
    const TOKEN = 'zzsecretzz';
    function tokenWorld(t) {
      const { w, a } = trackedPrivateWorld(t);
      a.write('ci/teamcity/privacy-tokens.txt', `${TOKEN}\n`);
      return { w, a };
    }

    test('27. a message naming a token still commits when every path is private', (t) => {
      const { w, a } = tokenWorld(t);
      a.write('ci/private/n.md', 'edit1\n');
      const r = a.commit(`edit ${TOKEN} notes`, 'ci/private/n.md');
      expectCode(r, 0);
      assert.ok(loreHolds(w, 'ci/private/n.md', 'edit1\n'));
    });

    test('28. a message naming a token is refused when any path is public', (t) => {
      const { w, a } = tokenWorld(t);
      const rev = w.server().rev;
      a.write('ci/private/n.md', 'edit1\n');
      a.write('x.txt', 'X\n');
      const r = a.commit(`edit ${TOKEN} notes`, 'ci/private/n.md', 'x.txt');
      expectCode(r, 1);
      assert.match(r.out, /private token/);
      assert.equal(w.server().rev, rev);
    });

    test('28b. file contents holding a token refuse a normal commit before Lore has it', (t) => {
      const { w, a } = tokenWorld(t);
      const head = a.git('rev-parse', 'HEAD');
      const rev = w.server().rev;
      a.write('x.txt', `leak ${TOKEN}\n`);
      const r = a.commit('add x', 'x.txt');
      expectCode(r, 1);
      assert.match(r.out, /private token/);
      assert.match(r.out, /nothing was committed/);
      assert.equal(w.server().rev, rev);
      assert.equal(a.lore().rev, rev);
      assert.deepEqual(a.lore().staged, {});
      assert.equal(a.git('rev-parse', 'HEAD'), head);
      assert.equal(a.git('for-each-ref', 'refs/ludion'), '');
    });

    test('28c. file contents holding a token block the --all-style catch-up mirror', (t) => {
      const { a } = tokenWorld(t);
      const head = a.git('rev-parse', 'HEAD');
      const text = `leak ${TOKEN}\n`;
      a.write('x.txt', text);
      a.setLore({ files: { ...a.lore().files, 'x.txt': Buffer.from(text).toString('base64') } });
      const r = a.commit('catch up', 'x.txt');
      expectCode(r, 1);
      assert.match(r.out, /private token/);
      assert.equal(a.git('rev-parse', 'HEAD'), head);
    });

    test('28d. a file edited before `lore commit` is kept by Lore and refused by the mirror', (t) => {
      const { w, a } = tokenWorld(t);
      const head = a.git('rev-parse', 'HEAD');
      a.write('x.txt', 'X\n');
      w.setServer({ mutateBeforeCommit: { file: path.join(a.dir, 'x.txt'), content: 'changed\n' } });
      const r = a.commit('add x', 'x.txt');
      expectCode(r, 1);
      assert.match(r.out, /differ between what was prepared/);
      assert.match(r.out, /--mirror-only "<message>" "x\.txt"/);
      assert.ok(loreHolds(w, 'x.txt', 'changed\n'));
      assert.equal(a.git('rev-parse', 'HEAD'), head);
      assert.equal(a.git('for-each-ref', 'refs/ludion'), '');
    });

    test('28e. a file edited just after `lore commit` changes nothing: the committed bytes are published', (t) => {
      const { w, a } = tokenWorld(t);
      a.write('x.txt', 'X\n');
      w.setServer({ mutateOnCommit: { file: path.join(a.dir, 'x.txt'), content: 'changed\n' } });
      expectCode(a.commit('add x', 'x.txt'), 0);
      assert.equal(a.git('show', 'HEAD:x.txt'), 'X');
    });
  });
});
