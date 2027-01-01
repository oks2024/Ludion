#!/usr/bin/env node
// Tests for scripts/commit.mjs: a held or recovered commit is published only as Lore's current revision has it.
// The scratch worlds and the fake `lore` come from commit-test-world.mjs. Nothing touches this
// checkout.
//
// Usage:  node --test scripts/commit-held.test.mjs
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import assert from 'node:assert/strict';
import { chmodSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';
import { hex, times, makeWorld, expectCode, assertLinearMirror, remoteFile, assertNeverPublished, pushContribution, assertMirrorIsLore, published, breakOrigin, mendOrigin, killed, until } from './commit-test-world.mjs';

describe('commit.mjs: nothing reaches the mirror that Lore does not hold now', { concurrency: true }, () => {
  const go = (ws, ...args) => ws.start(args).done;
  const onMirror = (w, f) => (published(w).includes(f) ? remoteFile(w, f) : null);

  test('88. two clones hold versions of a file through an outage: the older one is not published', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    breakOrigin(w, a);
    breakOrigin(w, b);
    a.write('f.txt', 'v5\n');
    await go(a, 'f5', 'f.txt');
    b.sync();
    b.write('f.txt', 'v7\n');
    await go(b, 'f7', 'f.txt');
    mendOrigin(w, a);
    mendOrigin(w, b);
    a.sync();
    a.write('g.txt', 'g\n');
    const r = await go(a, 'g', 'g.txt');
    expectCode(r, 0);
    assert.match(r.out, /left out, Lore holds something else there now: f\.txt/);
    assert.equal(onMirror(w, 'f.txt'), null);
    b.sync();
    b.write('h.txt', 'h\n');
    expectCode(await go(b, 'h', 'h.txt'), 0);
    assert.equal(onMirror(w, 'f.txt'), 'v7');
    assertMirrorIsLore(w);
  });

  test('89. a held change that was reverted since is not published', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    a.write('x.txt', 'one\n');
    await go(a, 'x1', 'x.txt');
    b.sync();
    breakOrigin(w, b);
    b.write('x.txt', 'two\n');
    await go(b, 'x2', 'x.txt');
    mendOrigin(w, b);
    a.sync();
    a.write('x.txt', 'one\n');
    await go(a, 'revert', 'x.txt');
    b.sync();
    b.write('h.txt', 'h\n');
    expectCode(await go(b, 'h', 'h.txt'), 0);
    assert.equal(onMirror(w, 'x.txt'), 'one');
    assertMirrorIsLore(w);
  });

  test('90. a held file that was deleted since is not published', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    breakOrigin(w, b);
    b.write('n.txt', 'new\n');
    await go(b, 'n', 'n.txt');
    mendOrigin(w, b);
    a.sync();
    rmSync(path.join(a.dir, 'n.txt'));
    await go(a, 'del n', 'n.txt');
    b.sync();
    b.write('h.txt', 'h\n');
    expectCode(await go(b, 'h', 'h.txt'), 0);
    assert.equal(onMirror(w, 'n.txt'), null);
    assertMirrorIsLore(w);
  });

  test('91. a file added by a killed run and deleted since is not published', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    b.write('n.txt', 'new\n');
    await killed(b, 'after-lore-push', 'n', 'n.txt');
    a.sync();
    rmSync(path.join(a.dir, 'n.txt'));
    await go(a, 'del n', 'n.txt');
    b.sync();
    b.write('h.txt', 'h\n');
    expectCode(await go(b, 'h', 'h.txt'), 0);
    assert.equal(onMirror(w, 'n.txt'), null);
    assertMirrorIsLore(w);
  });

  test('92. a revert the stale tip already shows, during an outage, is said with its repair', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    a.write('x.txt', 'one\n');
    await go(a, 'x1', 'x.txt');
    b.sync();
    b.write('x.txt', 'two\n');
    await go(b, 'x2', 'x.txt');
    a.sync();
    breakOrigin(w, a);
    a.write('x.txt', 'one\n');
    const r = await go(a, 'revert', 'x.txt');
    expectCode(r, 1);
    assert.match(r.out, /its last known state already has these files[\s\S]*--mirror-only "<message>" "x\.txt"/);
    assert.doesNotMatch(r.out, /held locally/);
  });

  // x.txt is at 'two' on the mirror and reverted to 'one' while origin is unreachable for clone a.
  const revertUnseen = async (w) => {
    const a = w.workspace('a');
    const b = w.workspace('b');
    a.write('x.txt', 'one\n');
    await go(a, 'x1', 'x.txt');
    b.sync();
    b.write('x.txt', 'two\n');
    await go(b, 'x2', 'x.txt');
    a.sync();
    return a;
  };
  const warned = /its last known state already has these files[\s\S]*--mirror-only "<message>" "x\.txt"\r?\n/;

  test('108. such a revert is said when the same commit changes another file', async (t) => {
    const w = makeWorld(t);
    const a = await revertUnseen(w);
    breakOrigin(w, a);
    a.write('x.txt', 'one\n');
    a.write('y.txt', 'y\n');
    const r = await go(a, 'revert', 'x.txt', 'y.txt');
    expectCode(r, 1);
    assert.match(r.out, /held locally/);
    assert.match(r.out, warned);
  });

  test('109. such a revert is said over a commit already held', async (t) => {
    const w = makeWorld(t);
    const a = await revertUnseen(w);
    breakOrigin(w, a);
    a.write('z.txt', 'z\n');
    await go(a, 'z', 'z.txt');
    a.write('x.txt', 'one\n');
    const r = await go(a, 'revert', 'x.txt');
    expectCode(r, 1);
    assert.match(r.out, /held locally/);
    assert.match(r.out, warned);
  });

  test('110. a recovery says such a revert before it drops its record', async (t) => {
    const w = makeWorld(t);
    const a = await revertUnseen(w);
    // Unreachable already for the killed run, which would otherwise have fetched the newer tip.
    breakOrigin(w, a);
    a.write('x.txt', 'one\n');
    await killed(a, 'after-lore-push', 'revert', 'x.txt');
    a.write('y.txt', 'y\n');
    const r = await go(a, 'y', 'y.txt');
    assert.match(r.out, warned);
  });

  test('111. a held revision Lore cannot answer for leaves its paths out, with a repair that works', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    breakOrigin(w, a);
    a.write('f.txt', 'f\n');
    await go(a, 'f', 'f.txt');
    const sig = a.lore().sig;
    mendOrigin(w, a);
    // Another clone commits, so the held revision is not the next commit's parent.
    const b = w.workspace('b');
    b.sync();
    b.write('g.txt', 'g\n');
    await go(b, 'g', 'g.txt');
    w.setServer({ failRevision: sig });
    a.write('h.txt', 'h\n');
    const r = await go(a, 'h', 'h.txt');
    expectCode(r, 1);
    assert.match(r.out, /could not be compared[^\n]*f\.txt[\s\S]*--mirror-only "<message>" "f\.txt"/);
    assert.equal(onMirror(w, 'f.txt'), null);
    assert.equal(onMirror(w, 'g.txt'), 'g');
    assert.equal(onMirror(w, 'h.txt'), 'h');
    w.setServer({ failRevision: null });
    expectCode(await go(a, '--mirror-only', 'repair', 'f.txt'), 0);
    assert.equal(onMirror(w, 'f.txt'), 'f');
    assertMirrorIsLore(w);
  });

  test('93. a path made private after a killed run is not published', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('notes/s.txt', 'secret\n');
    await killed(a, 'after-lore-commit', 'add notes', 'notes/s.txt');
    a.write('.gitignore', '.lore/\nscripts/\n/notes/\n');
    expectCode(await go(a, 'make notes private', '.gitignore'), 0);
    assertNeverPublished(w, 'notes/s.txt');
  });

  test('94. a privacy rule that arrives with the sync applies to a held file', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    breakOrigin(w, a);
    a.write('notes/s.txt', 'secret\n');
    await go(a, 'add notes', 'notes/s.txt');
    mendOrigin(w, a);
    b.sync();
    b.write('.gitignore', '.lore/\nscripts/\n/notes/\n');
    await go(b, 'make notes private', '.gitignore');
    a.write('z.txt', 'z\n');
    const r = await go(a, 'z', 'z.txt');
    expectCode(r, 0);
    assert.match(r.out, /left out, private now: 1 path\(s\)/);
    assert.doesNotMatch(r.out, /left out[^\n]*notes/);
    assertNeverPublished(w, 'notes/s.txt');
  });

  test('95. --import run again after a failed push pushes Lore before it marks', (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    pushContribution(w, 'pr.txt', 'PR\n');
    w.setServer({ failPush: true });
    expectCode(a.commit('--import'), 1);
    const tip = w.remote('rev-parse', 'main');
    expectCode(a.commit('--import'), 1);
    assert.equal(w.remote('rev-parse', 'main'), tip);
    w.setServer({ failPush: false });
    expectCode(a.commit('--import'), 0);
    assert.ok('pr.txt' in w.server().files);
    assert.equal(a.lore().unpushed.length, 0);
  });

  for (const [number, label, args] of [
    [96, '--mirror-only', ['--mirror-only', 'readme', 'README.md']],
    [97, '--all on a clean tree', ['sweep', '--all']],
  ]) {
    test(`${number}. ${label} over an unpushed revision holds the mirror commit`, async (t) => {
      const w = makeWorld(t);
      const a = w.workspace('a');
      a.write('.gitignore', '.lore/\nscripts/\n');
      await go(a, 'ignore', '.gitignore');
      a.write('np.txt', 'np\n');
      await go(a, 'np', 'np.txt', '--no-push');
      const r = await go(a, ...args);
      expectCode(r, 1);
      assert.match(r.out, /revision 3 is not on the server/);
      assert.equal(onMirror(w, 'np.txt'), null);
    });
  }

  test('98. a move a scan rewrote drops the old name', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('.gitignore', '.lore/\nscripts/\n');
    a.write('x.txt', 'x\n');
    await go(a, 'add x', '.gitignore', 'x.txt');
    a.loreRun('stage', 'move', 'x.txt', 'pub/y.txt');
    expectCode(await go(a, 'move x', '--all'), 0);
    assert.equal(onMirror(w, 'x.txt'), null);
    assert.equal(onMirror(w, 'pub/y.txt'), 'x');
  });

  test('99. such a move into a private folder drops the old name and publishes no message', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('.gitignore', '.lore/\nscripts/\n/priv/\n');
    a.write('x.txt', 'x\n');
    await go(a, 'add x', '.gitignore', 'x.txt');
    a.loreRun('stage', 'move', 'x.txt', 'priv/x.txt');
    a.loreRun('status', '--scan');
    expectCode(await go(a, 'secret words', 'priv/x.txt'), 0);
    assert.equal(onMirror(w, 'x.txt'), null);
    assert.doesNotMatch(w.remote('log', '--all', '--format=%B'), /secret words/);
    assertNeverPublished(w, 'priv/x.txt');
  });

  test('100. a path written in another case is named as it is, and nothing stays staged', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('x.txt', 'one\n');
    await go(a, 'add x', 'x.txt');
    a.write('x.txt', 'two\n');
    const r = await go(a, 'edit', 'X.TXT');
    expectCode(r, 2);
    assert.match(r.out, /write the path as `x\.txt`/);
    assert.doesNotMatch(r.out, /another instance/);
    assert.deepEqual(a.lore().staged, {});
  });

  test('101. a failed Lore push holds the mirror commit, and the next good run carries it', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const tip = w.remote('rev-parse', 'main');
    w.setServer({ failPush: true });
    a.write('x.txt', 'X\n');
    expectCode(await go(a, 'add x', 'x.txt'), 1);
    assert.equal(w.remote('rev-parse', 'main'), tip);
    w.setServer({ failPush: false });
    a.loreRun('push');
    a.write('y.txt', 'Y\n');
    expectCode(await go(a, 'add y', 'y.txt'), 0);
    assert.equal(onMirror(w, 'x.txt'), 'X');
    assert.equal(onMirror(w, 'y.txt'), 'Y');
    assertMirrorIsLore(w);
    assertLinearMirror(w);
  });

  test('102. --mirror-only from a clone behind the server is refused', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    a.write('x.txt', 'one\n');
    await go(a, 'x1', 'x.txt');
    b.sync();
    b.write('x.txt', 'two\n');
    await go(b, 'x2', 'x.txt');
    const tip = w.remote('rev-parse', 'main');
    for (const flags of [[], ['--no-push']]) {
      const r = await go(a, '--mirror-only', 'x', 'x.txt', ...flags);
      expectCode(r, 2);
      assert.match(r.out, /run `lore sync` first/);
    }
    assert.equal(w.remote('rev-parse', 'main'), tip);
  });

  test('103. a `lore commit` that outlived its run and lands during the wait is taken up', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('x.txt', 'X\n');
    await killed(a, 'before-lore-commit', 'first change', 'x.txt');
    a.write('y.txt', 'Y\n');
    const run = a.start(['second change', 'y.txt'], { LUDION_COMMIT_ORPHAN_WAIT_MS: '120000' });
    await until('the run to wait', () => /waiting up to/.test(run.out()) || run.child.exitCode !== null);
    a.loreRun('commit', 'first change');
    expectCode(await run.done, 0);
    assert.equal(onMirror(w, 'x.txt'), 'X');
    assert.equal(onMirror(w, 'y.txt'), 'Y');
    assert.equal(w.remote('log', '--format=%B', 'main').split('Also carries: [lore 2 |').length, 2);
    assertMirrorIsLore(w);
  });

  test('104. one that lands between the unstage and the second read is taken up too', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('x.txt', 'X\n');
    await killed(a, 'before-lore-commit', 'first change', 'x.txt');
    w.setServer({ orphanOnUnstage: 'first change' });
    a.write('y.txt', 'Y\n');
    expectCode(await go(a, 'second change', 'y.txt'), 0);
    assert.equal(onMirror(w, 'x.txt'), 'X');
    assertMirrorIsLore(w);
  });

  test('105. a dump that fails deletes nothing from the mirror', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('k.txt', 'K\n');
    await go(a, 'add k', 'k.txt');
    w.setServer({ failDump: true, spare: a.lore().sig });
    a.write('e.txt', 'E\n');
    expectCode(await go(a, 'add e', 'e.txt'), 1);
    // The record of that run stays while its revision cannot be listed.
    expectCode(await go(a, 'sweep', '--all'), 1);
    assert.equal(onMirror(w, 'k.txt'), 'K');
    assert.equal(onMirror(w, 'README.md'), 'Ludion test world');
  });

  test('106. an empty answer to `file info` is a failure, never a file that is gone', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('.gitignore', '.lore/\nscripts/\n/priv/\n');
    a.write('f.txt', 'v1\n');
    await go(a, 'add f', '.gitignore', 'f.txt');
    breakOrigin(w, a);
    a.write('f.txt', 'v2\n');
    await go(a, 'f2', 'f.txt');
    mendOrigin(w, a);
    const tip = w.remote('rev-parse', 'main');
    w.setServer({ failInfo: true, spare: a.lore().sig });
    a.write('priv/n.md', 'n\n');
    const r = await go(a, 'note', 'priv/n.md');
    expectCode(r, 1);
    assert.match(r.out, /gave no hash for/);
    assert.equal(w.remote('rev-parse', 'main'), tip);
    assert.equal(onMirror(w, 'f.txt'), 'v1');
  });

  test('107. a file Lore holds with CRLF line ends is named', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('.gitattributes', '* text=auto eol=lf\n');
    a.write('crlf.txt', 'a\r\nb\r\n');
    const r = await go(a, 'add crlf', '.gitattributes', 'crlf.txt');
    expectCode(r, 0);
    assert.match(r.out, /LF line ends, Lore as they are: crlf\.txt/);
  });

  // Git's own words for a refusal differ between versions; these are nobody's.
  const updateHook = (w, body) => {
    const hook = path.join(w.bare, 'hooks', 'update');
    const slash = (p) => p.replaceAll('\\', '/');
    mkdirSync(path.dirname(hook), { recursive: true });
    writeFileSync(hook, `#!/bin/sh\nunset $(git rev-parse --local-env-vars)\nbare="${slash(w.bare)}"\nlog="${slash(path.join(w.root, 'hook.log'))}"\necho call >> "$log"\n${body}\n`);
    chmodSync(hook, 0o755);
  };
  const hookCalls = (w) => readFileSync(path.join(w.root, 'hook.log'), 'utf8').split('call').length - 1;
  const REFUSE = 'echo "qzx jvk" >&2\nexit 1';
  const MEANWHILE = `new=$(printf 'meanwhile\\n\\n[lore 1 | ${hex('8')}]\\n' | git --git-dir="$bare" -c user.name=o -c user.email=o@users.noreply.github.com commit-tree 'main^{tree}' -p main)\ngit --git-dir="$bare" update-ref refs/heads/main "$new"`;

  test('112. a push refused in unknown words while origin moved is rebuilt on its new tip', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    updateHook(w, `[ "$(wc -l < "$log")" -gt 1 ] && exit 0\n${MEANWHILE}\n${REFUSE}`);
    a.write('x.txt', 'X\n');
    const r = await go(a, 'add x', 'x.txt');
    expectCode(r, 0);
    assert.match(r.out, /push rejected/);
    assert.equal(onMirror(w, 'x.txt'), 'X');
    assert.equal(times(w, 'meanwhile'), 1);
  });

  test('113. a push refused while origin did not move is not tried again', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    updateHook(w, REFUSE);
    a.write('x.txt', 'X\n');
    const r = await go(a, 'add x', 'x.txt');
    expectCode(r, 1);
    assert.match(r.out, /the mirror push failed/);
    assert.equal(hookCalls(w), 1);
  });

  test('114. a push that landed although git exits non-zero is a push', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    updateHook(w, `git --git-dir="$bare" update-ref "$1" "$3"\n${REFUSE}`);
    a.write('x.txt', 'X\n');
    const r = await go(a, 'add x', 'x.txt');
    expectCode(r, 0);
    assert.match(r.out, /git mirror: \w+ \(pushed\)/);
    assert.equal(hookCalls(w), 1);
  });

  const FILES = ['k1.txt', 'k2.txt', 'k3.txt', 'k4.txt', 'k5.txt', 'k6.txt'];
  const seeded = async (w) => {
    const a = w.workspace('a');
    for (const f of FILES) a.write(f, f);
    await go(a, 'add k', ...FILES);
    return a;
  };
  const keeps = (w) => assert.deepEqual(FILES.filter((f) => !published(w).includes(f)), []);

  test('115. a dump cut short deletes nothing, after a commit', async (t) => {
    const w = makeWorld(t);
    const a = await seeded(w);
    const tip = w.remote('rev-parse', 'main');
    w.setServer({ cutDump: true, spare: a.lore().sig });
    a.write('e.txt', 'E\n');
    expectCode(await go(a, 'add e', 'e.txt'), 1);
    assert.equal(w.remote('rev-parse', 'main'), tip);
  });

  test('116. a dump cut short deletes nothing, under a held commit', async (t) => {
    const w = makeWorld(t);
    const a = await seeded(w);
    breakOrigin(w, a);
    a.write('k1.txt', 'changed\n');
    await go(a, 'k1', 'k1.txt');
    mendOrigin(w, a);
    const tip = w.remote('rev-parse', 'main');
    w.setServer({ cutDump: true, spare: a.lore().sig });
    a.write('e.txt', 'E\n');
    expectCode(await go(a, 'add e', 'e.txt'), 1);
    assert.equal(w.remote('rev-parse', 'main'), tip);
  });

  test('117. a dump cut short deletes nothing, with --mirror-only', async (t) => {
    const w = makeWorld(t);
    const a = await seeded(w);
    w.setServer({ cutDump: true });
    expectCode(await go(a, '--mirror-only', 'again', ...FILES), 1);
    keeps(w);
  });

  for (const [number, cut] of [[118, 'cutHash'], [119, 'cutInfo'], [120, 'cutRevisionInfo']]) {
    test(`${number}. an answer cut short (${cut}) publishes nothing`, async (t) => {
      const w = makeWorld(t);
      const a = await seeded(w);
      const tip = w.remote('rev-parse', 'main');
      w.setServer({ [cut]: true });
      for (const f of FILES) a.write(f, 'new');
      const r = await go(a, 'change k', ...FILES);
      assert.notEqual(r.code, 0, r.out);
      assert.equal(w.remote('rev-parse', 'main'), tip);
    });
  }

  test('121. a name that reads like a dump line is kept', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const name = 'a id 3 parent 4 .txt';
    a.write(name, 'n\n');
    await go(a, 'add it', name);
    await go(a, '--mirror-only', 'again', name);
    assert.equal(onMirror(w, name), 'n');
  });

  const many = (dir, count) => Array.from({ length: count }, (_, i) => `${dir}/f${i}.txt`);
  const withFolder = async (w, dir, count) => {
    const a = w.workspace('a');
    for (const f of many(dir, count)) a.write(f, f);
    expectCode(await go(a, 'add folder', dir), 0);
    return a;
  };
  const under = (w, dir) => published(w).filter((f) => f.startsWith(`${dir}/`)).length;

  test('122. a folder of 60 files deleted by name, or renamed, needs no --force', async (t) => {
    const w = makeWorld(t);
    const a = await withFolder(w, 'big', 60);
    renameSync(path.join(a.dir, 'big'), path.join(a.dir, 'moved'));
    expectCode(await go(a, 'rename', 'big', 'moved'), 0);
    assert.deepEqual([under(w, 'big'), under(w, 'moved')], [0, 60]);
    rmSync(path.join(a.dir, 'moved'), { recursive: true });
    expectCode(await go(a, 'drop', 'moved'), 0);
    assert.equal(under(w, 'moved'), 0);
  });

  test('123. 51 deletions nobody announced are refused by --mirror-only, and pass with --force', async (t) => {
    const w = makeWorld(t);
    const a = await withFolder(w, 'big', 51);
    for (const f of many('big', 51)) rmSync(path.join(a.dir, f));
    a.setLore({ files: Object.fromEntries(Object.entries(a.lore().files).filter(([f]) => !f.startsWith('big/'))) });
    const r = await go(a, '--mirror-only', 'drop', 'big');
    expectCode(r, 1);
    assert.match(r.out, /51 files would leave the mirror[\s\S]*--mirror-only "<message>" "big"[^\n]* --force/);
    assert.equal(under(w, 'big'), 51);
    expectCode(await go(a, '--mirror-only', 'drop', 'big', '--force'), 0);
    assert.equal(under(w, 'big'), 0);
  });

  test('124. 51 deletions a scan hid leave the mirror alone, and the printed repair works', async (t) => {
    const w = makeWorld(t);
    const a = await withFolder(w, 'pub', 51);
    for (const f of many('pub', 51)) a.loreRun('stage', 'move', f, f.replace('pub', 'new'));
    a.loreRun('status', '--scan');
    const tip = w.remote('rev-parse', 'main');
    const r = await go(a, 'move', 'new');
    expectCode(r, 1);
    assert.match(r.out, /51 files would leave the mirror/);
    assert.equal(w.remote('rev-parse', 'main'), tip);
    const line = r.out.split('\n').find((l) => l.includes('commit.mjs --mirror-only') && l.includes('--force'));
    const named = [...line.replace('"<message>"', '').matchAll(/"([^"]*)"/g)].map((m) => m[1]);
    expectCode(await go(a, '--mirror-only', 'repair', ...named, '--force'), 0);
    assert.deepEqual([under(w, 'pub'), under(w, 'new')], [0, 51]);
    assertMirrorIsLore(w);
  });
});
