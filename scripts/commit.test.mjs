#!/usr/bin/env node
// Tests for scripts/commit.mjs: the mirror, `--import`, and a file another revision holds.
// The scratch worlds and the fake `lore` come from commit-test-world.mjs. Nothing touches this
// checkout.
//
// Usage:  node --test scripts/commit.test.mjs
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import assert from 'node:assert/strict';
import { chmodSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';
import { UNRELATED, git, hex, makeWorld, expectCode, assertLinearMirror, remoteFile, assertNeverPublished, pushContribution, trackedPrivateWorld } from './commit-test-world.mjs';

describe('commit.mjs', { concurrency: true }, () => {
  test('1. without a remote, master mirrors locally; any other branch is refused', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    a.write('a.txt', 'one\n');
    expectCode(a.commit('add a', 'a.txt'), 0);
    assert.match(a.git('log', '-1', '--format=%B'), /^add a\n[\s\S]*\[lore 2 \| [0-9a-f]{64}\]$/);
    assert.deepEqual(a.git('ls-tree', '--name-only', 'HEAD').split('\n'), ['a.txt']);
    assert.equal(a.git('remote'), '');

    a.git('checkout', '-q', '-b', 'feature');
    a.write('b.txt', 'two\n');
    expectCode(a.commit('add b', 'b.txt'), 2);
    a.git('checkout', '-q', 'master');
    a.git('remote', 'add', 'origin', path.join(w.root, 'nowhere.git'));
    expectCode(a.commit('add b', 'b.txt'), 2); // master is the remote-less lifeboat only
    assert.equal(w.server().rev, 2);
  });

  test('1b. a remote under another name is named, not silently ignored', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'main' });
    a.git('remote', 'add', 'public', path.join(w.root, 'nowhere.git'));
    a.write('a.txt', 'one\n');
    const r = a.commit('add a', 'a.txt');
    expectCode(r, 0);
    assert.match(r.out, /remote\(s\) public but no 'origin'/);
  });

  test('2. two workspaces alternating keep origin/main linear', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    a.write(UNRELATED, 'half-finished\n');
    for (let round = 1; round <= 3; round++) {
      a.write('a.txt', `A${round}\n`);
      expectCode(a.commit(`a round ${round}`, 'a.txt'), 0);
      b.write('b.txt', `B${round}\n`);
      expectCode(b.commit(`b round ${round}`, 'b.txt'), 0);
    }
    assert.equal(assertLinearMirror(w), 7);
    assert.equal(remoteFile(w, 'a.txt'), 'A3');
    assert.equal(remoteFile(w, 'b.txt'), 'B3');
    assert.equal(remoteFile(w, 'README.md'), 'Ludion test world');
    assertNeverPublished(w, UNRELATED);
  });

  test('3. an offline mirror commit is carried by the next run', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    a.write(UNRELATED, 'half-finished\n');
    b.git('remote', 'set-url', 'origin', path.join(w.root, 'missing.git'));
    b.write('c.txt', 'C\n');
    const offline = b.commit('add c', 'c.txt');
    expectCode(offline, 1);
    assert.match(offline.out, /unreachable/);
    assert.match(offline.out, /git said:\n(commit: {3}.+\n)*commit: {3}.*missing\.git/);
    assert.equal(w.server().log.at(-1).message, 'add c');

    a.write('d.txt', 'D\n');
    expectCode(a.commit('add d', 'd.txt'), 0);
    const aTip = w.remote('rev-parse', 'main');
    assert.throws(() => remoteFile(w, 'c.txt'));

    b.git('remote', 'set-url', 'origin', w.bare);
    b.write('e.txt', 'E\n');
    expectCode(b.commit('add e', 'e.txt'), 0);
    assert.equal(w.remote('rev-parse', 'main~1'), aTip);
    const [c, d, e] = ['c.txt', 'd.txt', 'e.txt'].map((f) => remoteFile(w, f));
    assert.deepEqual([c, d, e], ['C', 'D', 'E']);
    const carried = w.server().log.find((l) => l.message === 'add c');
    assert.ok(w.remote('log', '-1', '--format=%B', 'main').includes(`Also carries: [lore ${carried.rev} | ${carried.sig}]`));
    assertLinearMirror(w);
    assertNeverPublished(w, UNRELATED);
  });

  test('4. a contribution on the remote refuses a normal commit before Lore stages', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write(UNRELATED, 'half-finished\n');
    pushContribution(w, 'f.txt', 'F\n');
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    expectCode(r, 2);
    assert.match(r.out, /--import/);
    assert.equal(w.server().rev, 1);
    assert.deepEqual(JSON.parse(readFileSync(path.join(a.dir, '.lore', 'state.json'), 'utf8')).staged, {});
    assertNeverPublished(w, UNRELATED);
  });

  test('5. --import round-trips a contribution into Lore and marks it', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    a.write(UNRELATED, 'half-finished\n');
    const bytes = Buffer.from([0x68, 0x69, 0x0d, 0x0a, 0xff, 0x00, 0x0a]);
    const sha = pushContribution(w, 'f.txt', bytes);
    expectCode(a.commit('add x', 'x.txt'), 2);

    expectCode(a.commit('--import'), 0);
    assert.ok(a.read('f.txt').equals(bytes));
    const imported = w.server().log.at(-1);
    assert.deepEqual(imported.paths, ['f.txt']);
    const lines = imported.message.split('\n');
    assert.equal(lines[0], 'Merge pull request #1: add f.txt');
    assert.ok(lines.includes('Co-Authored-By: contributor <contributor@example.test>'));
    assert.equal(lines.at(-1), `[git ${sha}]`);
    assert.equal(w.remote('rev-parse', 'main~1'), sha);
    assert.equal(w.remote('rev-parse', 'main^{tree}'), w.remote('rev-parse', 'main~1^{tree}'));
    assert.ok(w.remote('log', '-1', '--format=%B', 'main').includes(`[lore ${imported.rev} | ${imported.sig}]`));

    b.write('g.txt', 'G\n');
    expectCode(b.commit('add g', 'g.txt'), 0);
    assert.ok(b.read('f.txt').equals(bytes));
    assert.equal(remoteFile(w, 'g.txt'), 'G');
    assert.equal(w.remote('rev-parse', 'main~2'), sha);
    assertLinearMirror(w, [sha]);
    assertNeverPublished(w, UNRELATED);
  });

  test('6. --import refuses a touched path that differs from the last mirror commit', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    pushContribution(w, 'h.txt', 'contributed\n');
    a.write('h.txt', 'local edit\n');
    const r = a.commit('--import');
    expectCode(r, 2);
    assert.match(r.out, /h\.txt/);
    assert.equal(a.read('h.txt').toString(), 'local edit\n');
    assert.equal(w.server().rev, 1);
    assert.equal(w.server().log.length, 0);
  });

  test('7. another instance\'s uncommitted file never reaches the remote', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    for (const ws of [a, b]) ws.write(UNRELATED, 'half-finished\n');
    a.write('a.txt', 'A\n');
    expectCode(a.commit('add a', 'a.txt'), 0);
    b.git('remote', 'set-url', 'origin', path.join(w.root, 'missing.git'));
    b.write('b.txt', 'B\n');
    expectCode(b.commit('add b', 'b.txt'), 1);
    b.git('remote', 'set-url', 'origin', w.bare);
    const sha = pushContribution(w, 'f.txt', 'F\n');
    expectCode(a.commit('--import'), 0);
    b.write('c.txt', 'C\n');
    expectCode(b.commit('add c', 'c.txt'), 0);
    a.write('a.txt', 'A\n');
    a.write('d.txt', 'D\n');
    expectCode(a.commit('add d', 'd.txt'), 0);
    assertLinearMirror(w, [sha]);
    assertNeverPublished(w, UNRELATED);
    assert.deepEqual(['a.txt', 'b.txt', 'c.txt', 'f.txt'].map((f) => remoteFile(w, f)), ['A', 'B', 'C', 'F']);
  });

  test('8. --import carries a mirror commit held while a contribution was pending', (t) => {
    const w = makeWorld(t);
    const b = w.workspace('b');
    b.git('remote', 'set-url', 'origin', path.join(w.root, 'missing.git'));
    b.write('b.txt', 'B\n');
    expectCode(b.commit('add b', 'b.txt'), 1);
    b.git('remote', 'set-url', 'origin', w.bare);
    const sha = pushContribution(w, 'f.txt', 'F\n');
    expectCode(b.commit('add c', 'c.txt'), 2);
    expectCode(b.commit('--import'), 0);
    assert.equal(w.remote('rev-parse', 'main~1'), sha);
    assert.equal(remoteFile(w, 'b.txt'), 'B');
    const held = w.server().log.find((l) => l.message === 'add b');
    assert.ok(w.remote('log', '-1', '--format=%B', 'main').includes(`Also carries: [lore ${held.rev} | ${held.sig}]`));
    assertLinearMirror(w, [sha]);
  });

  test('9. a deleted directory named by its path leaves the mirror too', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    a.write('spike/src/main.rs', 'fn main() {}\n');
    a.write('spike/Cargo.toml', '[package]\n');
    a.write('keep.txt', 'kept\n');
    expectCode(a.commit('add spike', 'spike', 'keep.txt'), 0);
    rmSync(path.join(a.dir, 'spike'), { recursive: true });
    expectCode(a.commit('delete spike', 'spike'), 0);
    assert.deepEqual(a.git('ls-files').split('\n'), ['keep.txt']);
    assert.equal(a.git('status', '--porcelain', '--', 'spike'), '');
  });

  test('15. over 500 staged files is refused and unstaged', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    for (let i = 0; i < 501; i++) a.write(`bulk/f${i}.txt`, `${i}\n`);
    const r = a.commit('add bulk', 'bulk');
    expectCode(r, 2);
    assert.match(r.out, /over the 500-file guard/);
    assert.equal(w.server().rev, 1);
    assert.deepEqual(a.lore().staged, {});
    assert.ok(a.lore().unstageCalls.includes('bulk'));
    assert.ok(!a.lore().unstageCalls.includes('.'));
  });

  test('16. a failed local mirror commit exits 1 and names the repair', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    const hook = path.join(a.dir, '.git', 'hooks', 'pre-commit');
    mkdirSync(path.dirname(hook), { recursive: true });
    writeFileSync(hook, '#!/bin/sh\nexit 1\n');
    chmodSync(hook, 0o755);
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    expectCode(r, 1);
    assert.match(r.out, /--mirror-only "<message>" "x\.txt"/);
    assert.equal(w.server().rev, 2);
  });

  test('17. mirror-gap fails when lore fails', (t) => {
    const w = makeWorld(t, { remote: false });
    const a = w.workspace('a', { init: 'master' });
    a.git('add', '-A');
    a.git('commit', '-q', '-m', 'seed');
    w.setServer({ failDump: true });
    const r = a.script('mirror-gap.mjs');
    expectCode(r, 2);
    assert.match(r.out, /failed/);
  });

  test('18. a failed mirror build against a remote names the repair, not a held local commit', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const hook = path.join(a.dir, '.git', 'hooks', 'pre-commit');
    mkdirSync(path.dirname(hook), { recursive: true });
    writeFileSync(hook, '#!/bin/sh\nexit 1\n');
    chmodSync(hook, 0o755);
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    expectCode(r, 1);
    assert.match(r.out, /--mirror-only "<message>" "x\.txt"/);
    assert.doesNotMatch(r.out, /collapses/);
    assert.doesNotMatch(r.out, /held locally/);
  });

  test('30. a file name with brackets is a name, not a pattern', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('r[id].txt', 'bracketed\n');
    a.write('ri.txt', 'another instance\n');
    expectCode(a.commit('add bracketed', 'r[id].txt'), 0);
    assert.equal(remoteFile(w, 'r[id].txt'), 'bracketed');
    assertNeverPublished(w, 'ri.txt');
  });

  test('38. a public commit whose first push is rejected keeps its own message', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const other = w.workspace('other');
    other.write('o.txt', 'O\n');
    other.git('add', 'o.txt');
    other.git('commit', '-q', '-m', `add o\n\n[lore 1 | ${hex('8')}]`);
    // origin/main moves between this run's fetch and its push, once.
    const hook = path.join(a.dir, '.git', 'hooks', 'pre-commit');
    const moved = path.join(w.root, 'moved').replaceAll('\\', '/');
    mkdirSync(path.dirname(hook), { recursive: true });
    writeFileSync(
      hook,
      `#!/bin/sh\n[ -e "${moved}" ] && exit 0\n: > "${moved}"\nunset $(git rev-parse --local-env-vars)\ngit -C "${other.dir.replaceAll('\\', '/')}" push -q origin HEAD:main\n`,
    );
    chmodSync(hook, 0o755);
    a.write('x.txt', 'X\n');
    const r = a.commit('add x', 'x.txt');
    expectCode(r, 0);
    assert.match(r.out, /push rejected/);
    assert.match(w.remote('log', '-1', '--format=%B', 'main'), /^add x\n/);
    assert.deepEqual(['o.txt', 'x.txt'].map((f) => remoteFile(w, f)), ['O', 'X']);
    assertLinearMirror(w);
  });

  test('39. a Lore reply without a signature names lore push and --mirror-only, never git', (t) => {
    const { w, a } = trackedPrivateWorld(t);
    w.setServer({ noSignature: true });
    const repair = (r) => {
      expectCode(r, 1);
      assert.match(r.out, /lore push/);
      assert.doesNotMatch(r.out, /git (add|commit)/);
      return r.out.split('\n').filter((l) => l.includes('commit.mjs --mirror-only'));
    };
    a.write('x.txt', 'X\n');
    a.write('ci/private/n.md', 'edit1\n');
    assert.match(repair(a.commit('add x', 'x.txt', 'ci/private/n.md')).join(), /--mirror-only "<message>" "x\.txt"$/);
    a.write('ci/private/n.md', 'edit2\n');
    assert.deepEqual(repair(a.commit('edit private', 'ci/private/n.md', '--offline')), []);
    a.write('x.txt', 'X2\n');
    assert.match(repair(a.commit('sweep', '--all', '--offline')).join(), /--mirror-only "<message>" --paths-file <file>/);
  });

  test('40. an origin without main refuses to publish an unchecked local history', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('.gitignore', '.lore/\n/ci/private/\n');
    expectCode(a.commit('declare private', '.gitignore'), 0);
    w.remote('update-ref', '-d', 'refs/heads/main');
    const rev = w.server().rev;
    const head = a.git('rev-parse', 'HEAD');
    a.write('x.txt', 'X\n');
    for (const args of [['add x', 'x.txt'], ['add x', 'x.txt', '--no-push'], ['--mirror-only', 'm', 'README.md']]) {
      const r = a.commit(...args);
      expectCode(r, 2);
      assert.match(r.out, /has no main/);
      assert.match(r.out, /a person must review/);
    }
    assert.equal(w.server().rev, rev);
    assert.deepEqual(a.lore().staged, {});
    assert.equal(a.git('rev-parse', 'HEAD'), head);
    assert.equal(w.remote('for-each-ref'), '');

    a.write('ci/private/n.md', 'notes\n');
    expectCode(a.commit('edit private', 'ci/private/n.md'), 0);
    assert.equal(w.remote('for-each-ref'), '');
  });

  test('41. an empty origin and an unborn HEAD publish the first mirror commit', (t) => {
    const w = makeWorld(t);
    w.remote('update-ref', '-d', 'refs/heads/main');
    const a = w.workspace('a', { init: 'main' });
    a.git('remote', 'add', 'origin', w.bare);
    a.write('x.txt', 'X\n');
    expectCode(a.commit('add x', 'x.txt'), 0);
    assert.equal(remoteFile(w, 'x.txt'), 'X');
    assert.equal(assertLinearMirror(w), 1);
  });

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
  function commitPrivate(w, a, args) {
    a.write('ci/private/n.md', 'notes\n');
    expectCode(a.commit('private words', ...args), 0);
    assert.equal(remoteFile(w, 'ci/tools/b.sh'), 'B');
    assert.doesNotMatch(w.remote('log', '--all', '--format=%B'), /private words/);
    assert.match(w.remote('log', '-1', '--format=%B', 'main'), /^Mirror catch-up: earlier changes/);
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
