#!/usr/bin/env node
// Tests for scripts/commit.mjs and scripts/privacy-canary.mjs: a wrong or missing answer is never an
// empty one, and the ignore files that decide what is public are Lore's.
// The scratch worlds and the fake `lore` come from commit-test-world.mjs. Nothing touches this
// checkout.
//
// Usage:  node --test scripts/commit-answers.test.mjs
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import assert from 'node:assert/strict';
import { existsSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';
import { byHand, makeWorld, expectCode, remoteFile, pushContribution, assertMirrorIsLore, assertNeverPublished, published, pending, breakOrigin, mendOrigin } from './commit-test-world.mjs';

// The workspace's copy of a script, made to spoil the answers of the commands that `CUT` matches:
// no output (or the part before `CUT_KEEP`), with `CUT_CODE` as the exit code. `TOUCH` empties a file
// when a command matches, and `DROP_BEFORE` takes the private rule out just before it. A copy of the script, because `git` cannot be replaced on PATH on Windows.
function rig(ws, script, anchor, code) {
  const file = path.join(ws.dir, 'scripts', script);
  const text = readFileSync(file, 'utf8');
  assert.ok(text.includes(anchor), `${script} no longer has: ${anchor}`);
  writeFileSync(file, text.replace(anchor, () => `${anchor}\n${code}`));
}
function spoiled(w, name) {
  const ws = w.workspace(name);
  rig(
    ws,
    'commit.mjs',
    'const r = spawnSync(cmd, argv, { cwd: REPO_ROOT, encoding: \'utf8\', input, maxBuffer: MAX_BUFFER, env, timeout });',
    `  if (process.env.CUT && new RegExp(process.env.CUT).test(args.join(' '))) {
    r.stdout = process.env.CUT_KEEP ? r.stdout.split(process.env.CUT_KEEP)[0] : '';
    r.stderr = '';
    if (process.env.CUT_CODE) r.status = Number(process.env.CUT_CODE);
  }
  if (process.env.TOUCH && args.includes(process.env.TOUCH)) writeFileSync(path.join(REPO_ROOT, '.gitignore'), '');
  // Fails every listing of a tree from the second on: the first is of the mirror's own rules.
  if (process.env.LS_FAIL && args.includes('ls-tree') && (globalThis.listings = (globalThis.listings ?? 0) + 1) >= 2) {
    r.stdout = '';
    r.status = 128;
  }`,
  );
  rig(
    ws,
    'commit.mjs',
    'const argv = cmd === \'git\' ? [...GIT_SSH_ARGS, ...args] : args;',
    `  if (process.env.DROP_BEFORE && args.includes(process.env.DROP_BEFORE)) writeFileSync(path.join(REPO_ROOT, '.gitignore'), '.lore/\\nscripts/\\n');`,
  );
  rig(
    ws,
    'privacy-canary.mjs',
    'const r = spawnSync(\'git\', args, { cwd: REPO_ROOT, input, maxBuffer });',
    `  if (process.env.CANARY_CUT && args.join(' ').includes(process.env.CANARY_CUT)) r.stdout = r.stdout.subarray(0, Number(process.env.CANARY_KEEP ?? 0));`,
  );
  return ws;
}

const RULES = '.lore/\nscripts/\n*.tmp\n/ci/private/\n';

describe('commit.mjs: a wrong or missing answer is never an empty one', { concurrency: true }, () => {
  const go = (ws, env, ...args) => ws.start(args, env).done;
  const staged = (ws) => Object.keys(ws.lore().staged);
  const onMirror = (w, f) => (published(w).includes(f) ? remoteFile(w, f) : null);
  const refused = (r, w, ws, code = 2) => {
    expectCode(r, code);
    assert.deepEqual(staged(ws), [], r.out);
    assert.equal(pending(ws), '', r.out);
    assert.doesNotMatch(r.out, /\n\s+at .+:\d+/, 'a stack was printed');
  };
  // A world whose `ci/private` is declared private, and committed as such.
  const privateWorld = async (t) => {
    const w = makeWorld(t);
    const a = spoiled(w, 'a');
    a.write('.gitignore', RULES);
    expectCode(await go(a, {}, 'rules', '.gitignore'), 0);
    return { w, a };
  };

  for (const [number, how, spoil] of [
    [125, 'emptied', (a) => a.write('.gitignore', '')],
    [126, 'gone', (a) => rmSync(path.join(a.dir, '.gitignore'))],
  ]) {
    test(`${number}. a .gitignore ${how} on disk alone stops the commit`, async (t) => {
      const { w, a } = await privateWorld(t);
      spoil(a);
      a.write('ci/private/n.md', 'SECRET\n');
      const r = await go(a, {}, 'notes', 'ci/private/n.md');
      refused(r, w, a);
      assert.match(r.out, /`\.gitignore` on disk is not what Lore holds/);
      assertNeverPublished(w, 'ci/private/n.md');
    });
  }

  test('127. a nested .gitignore edited and not named stops a commit, and passes when named', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    a.write('sub/.gitignore', 'x\n');
    expectCode(await go(a, {}, 'nested', 'sub'), 0);
    a.write('sub/.gitignore', 'y\n');
    a.write('f.txt', 'f\n');
    refused(await go(a, {}, 'f', 'f.txt'), w, a);
    expectCode(await go(a, {}, 'nested again', 'sub/.gitignore'), 0);
    expectCode(await go(a, {}, 'f', 'f.txt'), 0);
    assertMirrorIsLore(w);
  });

  test('128. --mirror-only and --import ask for the ignore files too', async (t) => {
    const { w, a } = await privateWorld(t);
    a.write('x.txt', 'x\n');
    expectCode(await go(a, {}, 'x', 'x.txt'), 0);
    a.write('.gitignore', '');
    const m = await go(a, {}, '--mirror-only', 'again', 'x.txt');
    refused(m, w, a);
    pushContribution(w, 'pr.txt', 'PR\n');
    const i = await go(a, {}, '--import');
    refused(i, w, a);
    assert.match(i.out, /on disk is not what Lore holds/);
    assert.equal(existsSync(path.join(a.dir, 'pr.txt')), false);
  });

  test('129. a .gitignore emptied while the run prepares is caught before lore commit', async (t) => {
    const { w, a } = await privateWorld(t);
    a.write('x.txt', 'x\n');
    const tip = w.remote('rev-parse', 'main');
    const r = await go(a, { TOUCH: 'add' }, 'x', 'x.txt');
    refused(r, w, a);
    assert.equal(w.remote('rev-parse', 'main'), tip);
    assert.equal(w.server().rev, 2);
  });

  for (const [number, how, file, text] of [
    [130, 'dropping a rule', '.gitignore', '.lore/\nscripts/\n*.tmp\n'],
    [131, 'an emptied .gitignore', '.gitignore', ''],
    [132, 'a .loreignore rule', '.loreignore', '/ci/private/\n'],
  ]) {
    test(`${number}. a commit that makes private paths public (${how}) needs --make-public`, async (t) => {
      const { w, a } = await privateWorld(t);
      a.write(file, text);
      const r = await go(a, {}, 'open', file);
      refused(r, w, a);
      assert.match(r.out, /makes private paths public: \/ci\/private/);
      expectCode(await go(a, {}, 'open', file, '--make-public'), 0);
    });
  }

  test('133. a contribution that makes private paths public needs --import --make-public', async (t) => {
    const { w, a } = await privateWorld(t);
    pushContribution(w, '.gitignore', '.lore/\nscripts/\n');
    const r = await go(a, {}, '--import');
    refused(r, w, a);
    assert.match(r.out, /makes private paths public: \/ci\/private/);
    assert.equal(a.read('.gitignore').toString(), RULES);
    expectCode(await go(a, {}, '--import', '--make-public'), 0);
  });

  // The canary, with a token list of made-up words.
  const canaryWorld = async (t) => {
    const w = makeWorld(t);
    const a = spoiled(w, 'a');
    a.write('ci/teamcity/privacy-tokens.txt', 'hushword\n');
    a.write('.gitignore', '.lore/\nscripts/\n/ci/teamcity/\n');
    expectCode(await go(a, {}, 'rules', '.gitignore'), 0);
    a.write('x.txt', 'the hushword is here\n');
    return { w, a };
  };
  for (const [number, how, env] of [
    [134, 'cat-file answering nothing', { CANARY_CUT: 'cat-file' }],
    [135, 'cat-file answering half', { CANARY_CUT: 'cat-file', CANARY_KEEP: '60' }],
    [136, 'a tree listing nothing', { CANARY_CUT: '-tree' }],
    [137, 'a tree listing cut in a record', { CANARY_CUT: '-tree', CANARY_KEEP: '20' }],
  ]) {
    test(`${number}. the canary refuses on ${how}`, async (t) => {
      const { w, a } = await canaryWorld(t);
      const r = await go(a, env, 'x', 'x.txt');
      expectCode(r, 2);
      assert.deepEqual(staged(a), []);
      assertNeverPublished(w, 'x.txt');
    });
  }

  // --import must neither delete nor skip what a contribution holds.
  for (const [number, how, env] of [
    [138, 'answers nothing', {}],
    [139, 'fails', { CUT_CODE: '128' }],
  ]) {
    test(`${number}. --import stops when git diff ${how}`, async (t) => {
      const w = makeWorld(t);
      const a = spoiled(w, 'a');
      const pr = pushContribution(w, 'pr.txt', 'PR\n');
      const r = await go(a, { CUT: '\\bdiff --(raw|name-only)', ...env }, '--import');
      assert.notEqual(r.code, 0, r.out);
      assert.equal(w.remote('rev-parse', 'main'), pr, r.out);
      expectCode(await go(a, {}, '--import'), 0);
      assert.equal(w.server().files['pr.txt'] !== undefined, true);
    });
  }

  test('140. --import deletes nothing when git ls-tree fails', async (t) => {
    const w = makeWorld(t);
    const a = spoiled(w, 'a');
    pushContribution(w, 'README.md', 'better readme\n');
    const r = await go(a, { LS_FAIL: '1' }, '--import');
    assert.equal(existsSync(path.join(a.dir, 'README.md')), true, r.out);
    assert.notEqual(w.server().files['README.md'], undefined, r.out);
  });

  test('141. check-ignore answering nothing publishes no file ignored since it was held', async (t) => {
    const w = makeWorld(t);
    const a = spoiled(w, 'a');
    breakOrigin(w, a);
    a.write('b.tmp', 'IGNORED BY NOW\n');
    await go(a, {}, 'held', 'b.tmp');
    mendOrigin(w, a);
    a.write('.gitignore', '.lore/\n*.tmp\n');
    const r = await go(a, { CUT: 'check-ignore' }, 'rules', '.gitignore');
    refused(r, w, a);
    assertNeverPublished(w, 'b.tmp');
    expectCode(await go(a, {}, 'rules', '.gitignore'), 0);
    assertNeverPublished(w, 'b.tmp');
  });

  test('142. a failing log of contributions stops the commit', async (t) => {
    const w = makeWorld(t);
    const a = spoiled(w, 'a');
    pushContribution(w, 'pr.txt', 'PR\n');
    a.write('x.txt', 'x\n');
    refused(await go(a, { CUT: 'log --format=%H%x00%an', CUT_CODE: '128' }, 'x', 'x.txt'), w, a);
    expectCode(await go(a, {}, '--import'), 0);
    assert.equal(w.server().files['pr.txt'] !== undefined, true);
  });

  for (const [number, how, spoil] of [
    [143, 'log of the held commits', { CUT: 'log --topo-order --no-renames', CUT_CODE: '128' }],
    [144, 'listing of a tree', { LS_FAIL: '1' }],
  ]) {
    test(`${number}. a failing ${how} loses no held file`, async (t) => {
      const w = makeWorld(t);
      const a = spoiled(w, 'a');
      breakOrigin(w, a);
      a.write('h.txt', 'H\n');
      await go(a, {}, 'h', 'h.txt');
      mendOrigin(w, a);
      a.write('x.txt', 'x\n');
      const r = await go(a, spoil, 'x', 'x.txt');
      expectCode(r, 1);
      assert.match(r.out, /the next run/);
      a.write('y.txt', 'y\n');
      expectCode(await go(a, {}, 'y', 'y.txt'), 0);
      assert.deepEqual(['h.txt', 'x.txt', 'y.txt'].map((f) => onMirror(w, f)), ['H', 'x', 'y']);
      assertMirrorIsLore(w);
    });
  }

  test('145. a status cut before its staged list stages nothing', async (t) => {
    const w = makeWorld(t);
    const a = spoiled(w, 'a');
    a.write('x.txt', 'x\n');
    const r = await go(a, { CUT: 'status$', CUT_KEEP: 'Changes staged' }, 'x', 'x.txt');
    expectCode(r, 2);
    assert.deepEqual(staged(a), []);
    assertNeverPublished(w, 'x.txt');
  });

  test('146. an empty mirror listing is not a mirror with no files', async (t) => {
    const w = makeWorld(t);
    const a = spoiled(w, 'a');
    a.write('q.txt', 'q\n');
    expectCode(await go(a, {}, 'q', 'q.txt'), 0);
    rmSync(path.join(a.dir, 'q.txt'));
    const files = { ...a.lore().files };
    delete files['q.txt'];
    a.setLore({ files });
    const r = await go(a, { CUT: 'ls-tree -r -z (--name-only|--full-tree)' }, '--all', 'sweep');
    assert.notEqual(r.code, 0, r.out);
    assert.doesNotMatch(r.out, /both match/);
  });

  test('147. a status without its revision stops every mode', async (t) => {
    const w = makeWorld(t);
    const a = spoiled(w, 'a');
    a.write('x.txt', 'x\n');
    for (const args of [['x', 'x.txt'], ['--mirror-only', 'x', 'README.md'], ['--all', 'x']]) {
      const r = await go(a, { CUT: 'status$', CUT_CODE: '1' }, ...args);
      refused(r, w, a);
      assert.equal(r.out.split('\n').filter((l) => l.startsWith('commit:')).length, 1, r.out);
    }
  });

  test('148. a failing git step before lore commit leaves nothing staged', async (t) => {
    const w = makeWorld(t);
    const a = spoiled(w, 'a');
    a.write('x.txt', 'x\n');
    const r = await go(a, { CUT: 'write-tree', CUT_CODE: '128' }, 'x', 'x.txt');
    refused(r, w, a);
    assert.match(r.out, /git write-tree failed/);
    assert.equal(w.server().rev, 1);
  });

  test('149. a failing git step after lore commit keeps the record, and the next run finishes', async (t) => {
    const w = makeWorld(t);
    const a = spoiled(w, 'a');
    a.write('x.txt', 'x\n');
    const r = await go(a, { CUT: 'stripspace', CUT_CODE: '128' }, 'x', 'x.txt');
    expectCode(r, 1);
    assert.notEqual(pending(a), '', r.out);
    a.write('y.txt', 'y\n');
    expectCode(await go(a, {}, 'y', 'y.txt'), 0);
    assert.equal(onMirror(w, 'x.txt'), 'x');
    assertMirrorIsLore(w);
  });

  test('150. a recovery that gets no answer keeps its record', async (t) => {
    const w = makeWorld(t);
    const a = spoiled(w, 'a');
    a.write('x.txt', 'x\n');
    const killed = await go(a, { LUDION_COMMIT_KILL_AT: 'after-lore-commit' }, 'x', 'x.txt');
    assert.notEqual(killed.code, 0);
    a.write('y.txt', 'y\n');
    const r = await go(a, { CUT: 'revision info' }, 'y', 'y.txt');
    expectCode(r, 1);
    assert.notEqual(pending(a), '', r.out);
    expectCode(await go(a, {}, 'y', 'y.txt'), 0);
    assert.equal(onMirror(w, 'x.txt'), 'x');
    assertMirrorIsLore(w);
  });

  test('151. a recovery whose canary gets no answer keeps its record', async (t) => {
    const { w, a } = await canaryWorld(t);
    a.write('x.txt', 'x\n');
    const killed = await go(a, { LUDION_COMMIT_KILL_AT: 'after-lore-commit' }, 'x', 'x.txt');
    assert.notEqual(killed.code, 0);
    a.write('y.txt', 'y\n');
    const r = await go(a, { CANARY_CUT: 'cat-file' }, 'y', 'y.txt');
    expectCode(r, 1);
    assert.notEqual(pending(a), '', r.out);
    expectCode(await go(a, {}, 'y', 'y.txt'), 0);
    assert.equal(onMirror(w, 'x.txt'), 'x');
  });

  test('152. the first commit of a repository with no revision yet', async (t) => {
    const w = makeWorld(t, { remote: false });
    w.setServer({ rev: 0, sig: '0'.repeat(64), files: {} });
    const a = w.workspace('a', { init: 'master' });
    a.write('x.txt', 'x\n');
    expectCode(await go(a, {}, 'first', 'x.txt', 'README.md', '.gitignore'), 0);
    assert.deepEqual(a.git('ls-files').split('\n').sort(), ['.gitignore', 'README.md', 'x.txt']);
  });

  const OPEN = '.lore/\nscripts/\n';
  const NAMED = /makes private paths public: \/ci\/private/;
  // `ci/private` is declared private and holds a file the mirror never had.
  const guarded = async (t) => {
    const { w, a } = await privateWorld(t);
    a.write('ci/private/n.md', 'SECRET\n');
    expectCode(await go(a, {}, 'note', 'ci/private/n.md'), 0);
    return { w, a };
  };
  const bulk = (a) => {
    for (let i = 0; i < 501; i++) a.write(`bulk/${i}.txt`, `${i}\n`);
    a.write('.gitignore', OPEN);
  };

  test('153. --force for 501 files does not drop a private rule', async (t) => {
    const { w, a } = await guarded(t);
    bulk(a);
    const r = await go(a, {}, 'bulk', 'bulk', '.gitignore', '--force');
    refused(r, w, a);
    assert.match(r.out, NAMED);
    assert.equal(w.server().rev, 3);
  });

  test('154. --import takes no --force', async (t) => {
    const { w, a } = await privateWorld(t);
    pushContribution(w, '.gitignore', OPEN);
    const r = await go(a, {}, '--import', '--force');
    refused(r, w, a);
    assert.equal(a.read('.gitignore').toString(), RULES);
  });

  test('155. --make-public publishes, and names what it opens', async (t) => {
    const { w, a } = await guarded(t);
    a.write('.gitignore', OPEN);
    a.write('ci/private/n.md', 'OPEN NOW\n');
    const r = await go(a, {}, 'open', '.gitignore', 'ci/private/n.md', '--make-public');
    expectCode(r, 0);
    assert.match(r.out, /--make-public: this run makes private paths public: \/ci\/private/);
    assert.equal(onMirror(w, 'ci/private/n.md'), 'OPEN NOW');
  });

  test('156. --make-public lifts no other guard', async (t) => {
    const { w, a } = await guarded(t);
    bulk(a);
    const r = await go(a, {}, 'bulk', 'bulk', '.gitignore', '--make-public');
    refused(r, w, a);
    assert.match(r.out, /over the 500-file guard/);
    assert.match(r.out, NAMED);
  });

  // The rule goes by a plain `lore commit`, which asks nothing.
  const dropped = async (t) => {
    const world = await guarded(t);
    byHand(world.a, { '.gitignore': OPEN });
    return world;
  };
  for (const [number, how, args] of [
    [157, 'the catch-up', ['again', 'ci/private/n.md']],
    [158, 'the catch-up of the whole tree', ['again', '--all']],
    [159, '--mirror-only', ['--mirror-only', 'again', 'ci/private/n.md']],
    [160, 'a commit of the covered file', ['note', 'ci/private/n.md']],
  ]) {
    test(`${number}. after a rule went by a plain lore commit, ${how} asks`, async (t) => {
      const { w, a } = await dropped(t);
      if (number === 160) a.write('ci/private/n.md', 'SECRET 2\n');
      const r = await go(a, {}, ...args);
      refused(r, w, a);
      assert.match(r.out, NAMED);
      assertNeverPublished(w, 'ci/private/n.md');
      expectCode(await go(a, {}, ...args, '--make-public'), 0);
      assert.notEqual(onMirror(w, 'ci/private/n.md'), null);
    });
  }

  test('161. after that lore commit, a commit of another file goes through', async (t) => {
    const { w, a } = await dropped(t);
    a.write('x.txt', 'x\n');
    expectCode(await go(a, {}, 'x', 'x.txt'), 0);
    assert.equal(onMirror(w, 'x.txt'), 'x');
    assertNeverPublished(w, 'ci/private/n.md');
  });

  test('162. a run refused for held deletions says how its own files reach the mirror', async (t) => {
    const w = makeWorld(t);
    const a = w.workspace('a');
    const b = w.workspace('b');
    const each = (f) => { for (let i = 0; i < 60; i++) f(`d/${i}.txt`, i); };
    each((f, i) => a.write(f, `${i}\n`));
    expectCode(await go(a, {}, 'add d', 'd'), 0);
    b.sync();
    breakOrigin(w, a);
    each((f, i) => a.write(f, `${i} more\n`));
    await go(a, {}, 'change d', 'd');
    b.sync();
    breakOrigin(w, b);
    rmSync(path.join(b.dir, 'd'), { recursive: true });
    await go(b, {}, 'drop d', 'd');
    mendOrigin(w, a);
    a.write('x.txt', 'X\n');
    const r = await go(a, {}, 'x', 'x.txt');
    expectCode(r, 1);
    const line = r.out.split('\n').find((l) => l.includes('commit.mjs --mirror-only') && l.includes('--force'));
    assert.ok(line, r.out);
    const named = [...line.replace('"<message>"', '').matchAll(/"([^"]*)"/g)].map((m) => m[1]);
    assert.ok(named.includes('x.txt'), line);
    expectCode(await go(a, {}, '--mirror-only', 'repair', ...named, '--force'), 0);
    assert.equal(onMirror(w, 'x.txt'), 'X');
    assertMirrorIsLore(w);
  });

  test('163. a private rule dropped before lore stage is asked about with --all', async (t) => {
    const { w, a } = await guarded(t);
    a.write('x.txt', 'x\n');
    const r = await go(a, { DROP_BEFORE: 'stage' }, 'sweep', '--all');
    refused(r, w, a);
    assert.match(r.out, NAMED);
    assert.equal(w.server().rev, 3);
  });
});
