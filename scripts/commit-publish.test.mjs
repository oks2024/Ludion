#!/usr/bin/env node
// Tests for scripts/commit.mjs: the bytes it publishes are the ones Lore holds.
// The scratch worlds and the fake `lore` come from commit-test-world.mjs. Nothing touches this
// checkout.
//
// Usage:  node --test scripts/commit-publish.test.mjs
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import assert from 'node:assert/strict';
import { chmodSync, mkdirSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';
import { hex, makeWorld, expectCode, assertLinearMirror, remoteFile, assertNeverPublished, assertMirrorIsLore, times, pending, published, breakOrigin, mendOrigin, byHand, killed } from './commit-test-world.mjs';

describe('commit.mjs: what is published', { concurrency: true }, () => {
  test("72. a revert and a deletion of another workspace's change are published with HEAD behind", (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    a.write('x.txt', 'one\n');
    expectCode(a.commit('add x', 'x.txt'), 0);
    b.sync();
    b.write('x.txt', 'two\n');
    b.write('n.txt', 'new\n');
    expectCode(b.commit('change x, add n', 'x.txt', 'n.txt'), 0);
    a.sync();
    a.write('x.txt', 'one\n');
    rmSync(path.join(a.dir, 'n.txt'));
    expectCode(a.commit('take it back', 'x.txt', 'n.txt'), 0);
    assert.equal(remoteFile(w, 'x.txt'), 'one');
    assert.ok(!published(w).includes('n.txt'));
    assertMirrorIsLore(w);
    assertLinearMirror(w);
  });

  test('73. a held older file does not overwrite a newer one, through a rejected push', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    const other = w.workspace('other');
    breakOrigin(w, a);
    a.write('f.txt', 'old\n');
    expectCode(a.commit('add f', 'f.txt'), 1);
    mendOrigin(w, a);
    b.sync();
    b.write('f.txt', 'new\n');
    expectCode(b.commit('change f', 'f.txt'), 0);
    other.git('fetch', '-q', 'origin');
    other.git('reset', '-q', '--mixed', 'origin/main');
    other.git('commit', '-q', '--allow-empty', '-m', `meanwhile\n\n[lore 1 | ${hex('8')}]`);
    // origin/main moves between this run's fetch and its push, once.
    const hook = path.join(a.dir, '.git', 'hooks', 'pre-push');
    const moved = path.join(w.root, 'moved').replaceAll('\\', '/');
    mkdirSync(path.dirname(hook), { recursive: true });
    writeFileSync(
      hook,
      `#!/bin/sh\n[ -e "${moved}" ] && exit 0\n: > "${moved}"\nunset $(git rev-parse --local-env-vars)\ngit -C "${other.dir.replaceAll('\\', '/')}" push -q origin HEAD:main\n`,
    );
    chmodSync(hook, 0o755);
    a.write('g.txt', 'G\n');
    const r = a.commit('add g', 'g.txt');
    expectCode(r, 0);
    assert.match(r.out, /push rejected/);
    assert.equal(remoteFile(w, 'f.txt'), 'new');
    assert.equal(remoteFile(w, 'g.txt'), 'G');
    assert.equal(times(w, 'meanwhile'), 1);
    assertLinearMirror(w);
  });

  test('74. a picture alone, a deletion alone and a deleted folder reach the mirror byte for byte', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const picture = Buffer.from([0x89, 0x50, 0x0d, 0x0a, 0x00, 0xff, 0x0a]);
    a.write('art/p.png', picture);
    a.write('dir/one.txt', '1\n');
    a.write('dir/deep/two.txt', '2\n');
    expectCode(a.commit('add them', 'art/p.png', 'dir'), 0);
    assert.equal(a.git('rev-parse', 'HEAD:art/p.png'), a.git('hash-object', '--no-filters', 'art/p.png'));
    rmSync(path.join(a.dir, 'art/p.png'));
    expectCode(a.commit('drop the picture', 'art/p.png'), 0);
    assert.ok(!published(w).includes('art/p.png'));
    rmSync(path.join(a.dir, 'dir'), { recursive: true });
    expectCode(a.commit('drop the folder', 'dir'), 0);
    assert.deepEqual(published(w).filter((f) => f.startsWith('dir/')), []);
    assert.equal(times(w, 'drop the folder'), 1);
  });

  test('75. a commit of an emptied folder, with no file in it, has nothing to publish', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const tip = w.remote('rev-parse', 'main');
    a.setLore({ staged: { 'gone/': null } });
    const r = a.commit('drop gone', 'gone');
    expectCode(r, 0);
    assert.equal(w.server().rev, 2);
    assert.equal(w.remote('rev-parse', 'main'), tip);
    assert.equal(pending(a), '');
  });

  test('76. a file held locally, then deleted with its folder, never reaches the remote', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    breakOrigin(w, a);
    a.write('d/new.txt', 'N\n');
    expectCode(a.commit('add new', 'd'), 1);
    mendOrigin(w, a);
    rmSync(path.join(a.dir, 'd'), { recursive: true });
    expectCode(a.commit('delete d', 'd'), 0);
    assert.ok(!published(w).includes('d/new.txt'));
    assert.throws(() => a.git('show', 'HEAD:d/new.txt'));
    assertNeverPublished(w, 'd/new.txt');
  });

  test('77. an ignored file beside a source file is not published', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('.gitignore', '.lore/\nscripts/\n*.local\n');
    expectCode(a.commit('ignore local', '.gitignore'), 0);
    a.write('src/a.js', 'a\n');
    a.write('src/.env.local', 'secret\n');
    expectCode(a.commit('add src', 'src'), 0);
    assert.equal(remoteFile(w, 'src/a.js'), 'a');
    assertNeverPublished(w, 'src/.env.local');
  });

  test('78. another clone pushing between stage and commit: both land, no divergence', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    w.setServer({ moveAfterStage: { file: 'theirs.txt', content: 'T\n' } });
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    expectCode(r, 0);
    assert.match(r.out, /starting over/);
    assert.deepEqual(w.server().log.map((l) => l.message), ['moved', 'add x']);
    assert.equal(w.server().rev, 3);
    assert.equal(remoteFile(w, 'x.txt'), 'X');
  });

  test('79. with nothing for Lore, named paths catch the mirror up, and --all the rest', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    byHand(a, { 'one.txt': '1\n', 'two.txt': '2\n' });
    const named = a.commit('one', 'one.txt');
    expectCode(named, 0);
    assert.match(named.out, /git mirror caught up/);
    assert.equal(remoteFile(w, 'one.txt'), '1');
    assert.ok(!published(w).includes('two.txt'));
    const all = a.commit('sweep', '--all');
    expectCode(all, 0);
    assert.equal(remoteFile(w, 'two.txt'), '2');
    assert.equal(pending(a), '');
  });

  test('81. a catch-up does not bring back a held file that Lore has since deleted', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    breakOrigin(w, a);
    a.write('d.txt', 'D\n');
    expectCode(a.commit('add d', 'd.txt'), 1);
    mendOrigin(w, a);
    // Deleted by a commit made by hand.
    rmSync(path.join(a.dir, 'd.txt'));
    const held = { ...a.lore().files };
    delete held['d.txt'];
    a.setLore({ files: held });
    expectCode(a.commit('sweep', '--all'), 0);
    assert.ok(!published(w).includes('d.txt'));
  });

  test('82. a commit that ignores a file and deletes it takes it off the mirror', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('gen.txt', 'G\n');
    expectCode(a.commit('add gen', 'gen.txt'), 0);
    a.write('.gitignore', '.lore/\nscripts/\ngen.txt\n');
    rmSync(path.join(a.dir, 'gen.txt'));
    expectCode(a.commit('generate it instead', '.gitignore', 'gen.txt'), 0);
    assert.ok(!published(w).includes('gen.txt'));
    assertMirrorIsLore(w);
  });

  for (const [label, args] of [
    ['--mirror-only', ['--mirror-only', 'drop gen', '.gitignore', 'gen.txt']],
    ['--all', ['sweep', '--all']],
  ]) {
    test(`83. ${label} takes off the mirror a file ignored and deleted by hand`, (t) => {
      const w = makeWorld(t);
      const a = w.workspace('a');
      a.write('gen.txt', 'G\n');
      expectCode(a.commit('add gen', 'gen.txt'), 0);
      byHand(a, { '.gitignore': '.lore/\nscripts/\ngen.txt\n' });
      rmSync(path.join(a.dir, 'gen.txt'));
      const held = { ...a.lore().files };
      delete held['gen.txt'];
      a.setLore({ files: held });
      expectCode(a.commit(...args), 0);
      assert.ok(!published(w).includes('gen.txt'));
    });
  }

  test('84. a recovered run does not overwrite a newer file when HEAD already stands on it', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    a.write('x.txt', 'one\n');
    await killed(a, 'after-lore-push', 'first change', 'x.txt');
    b.sync();
    b.write('x.txt', 'two\n');
    expectCode(b.commit('second change', 'x.txt'), 0);
    // As a person, or an older script, leaves the branch: on the newest mirror commit.
    a.git('fetch', '-q', 'origin');
    a.git('reset', '-q', '--mixed', 'origin/main');
    a.write('y.txt', 'Y\n');
    expectCode(a.commit('add y', 'y.txt'), 0);
    assert.equal(remoteFile(w, 'x.txt'), 'two');
    assert.equal(remoteFile(w, 'y.txt'), 'Y');
    assertMirrorIsLore(w);
    assertLinearMirror(w);
  });

  test('85. --mirror-only from a clone behind does not publish its old bytes after a recovery', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    a.write('x.txt', 'one\n');
    await killed(a, 'after-git-push', 'first change', 'x.txt');
    b.sync();
    b.write('x.txt', 'two\n');
    expectCode(b.commit('second change', 'x.txt'), 0);
    const r = a.commit('--mirror-only', 'mirror x', 'x.txt');
    expectCode(r, 2);
    assert.match(r.out, /run `lore sync` first/);
    assert.equal(remoteFile(w, 'x.txt'), 'two');
    assertMirrorIsLore(w);
  });

  test('86. a name whose other case the remote still holds is taken as written', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.git('config', 'core.ignorecase', 'true');
    a.write('foo.txt', 'F\n');
    expectCode(a.commit('add foo', 'foo.txt'), 0);
    breakOrigin(w, a);
    renameSync(path.join(a.dir, 'foo.txt'), path.join(a.dir, 'bar.txt'));
    expectCode(a.commit('rename to bar', 'foo.txt', 'bar.txt'), 1);
    mendOrigin(w, a);
    a.write('Foo.txt', 'F2\n');
    expectCode(a.commit('add Foo', 'Foo.txt'), 0);
    assert.ok(published(w).includes('Foo.txt'));
    assert.ok(!published(w).includes('foo.txt'));
    assertMirrorIsLore(w);
  });

  test('87. a recovery that cannot push to Lore leaves the mirror alone', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('x.txt', 'X\n');
    await killed(a, 'after-lore-commit', 'first change', 'x.txt');
    w.setServer({ failPush: true });
    const tip = w.remote('rev-parse', 'main');
    a.write('x.txt', 'two\n');
    const r = a.commit('second change', 'x.txt');
    expectCode(r, 2);
    assert.match(r.out, /not pushed yet/);
    assert.equal(w.remote('rev-parse', 'main'), tip);
  });

  test('80. --mirror-only over 500 files needs --force', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    byHand(a, Object.fromEntries(Array.from({ length: 501 }, (_, i) => [`bulk/f${i}.txt`, `${i}\n`])));
    const tip = w.remote('rev-parse', 'main');
    const r = a.commit('--mirror-only', 'bulk', 'bulk');
    expectCode(r, 2);
    assert.match(r.out, /501 files to publish[\s\S]*--force/);
    assert.equal(w.remote('rev-parse', 'main'), tip);
    expectCode(a.commit('--mirror-only', 'bulk', 'bulk', '--force'), 0);
    assert.equal(published(w).filter((f) => f.startsWith('bulk/')).length, 501);
  });
});
