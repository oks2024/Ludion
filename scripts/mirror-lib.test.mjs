#!/usr/bin/env node
// Tests for scripts/mirror-lib.mjs against fixture strings.
//
// Usage:  node --test scripts/mirror-lib.test.mjs
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { isPrivate, overlaps, parseLoreDumpFiles, parseLoreStatus, privatePaths } from './mirror-lib.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

describe('privatePaths', () => {
  test('anchored gitignore rules absent from loreignore, directories without the slash', () => {
    const git = '# c\n/.exarch/\n/infra/\n/CLAUDE.local.md\n/target\n.build/\n**/x\n*.pdb\n';
    const lore = '/target\n.build/\n*.pdb\n';
    assert.deepEqual(privatePaths(git, lore), ['.exarch', 'infra', 'CLAUDE.local.md']);
  });

  test('a missing loreignore makes every anchored rule private; globs never are', () => {
    assert.deepEqual(privatePaths('/a/\n/b/*.txt\n', undefined), ['a']);
  });

  test('the real ignore files yield the six known private paths', () => {
    const read = (f) => (existsSync(path.join(ROOT, f)) ? readFileSync(path.join(ROOT, f), 'utf8') : '');
    assert.deepEqual(privatePaths(read('.gitignore'), read('.loreignore')).sort(), [
      '.exarch', 'CLAUDE.local.md', 'Plan-Private', 'ci/teamcity', 'games/vigil', 'infra',
    ]);
  });
});

// Each path is private (Lore-only), noise (in neither VCS) or public. git answers from the real
// .gitignore in a scratch repository, so a tree with no git work tree runs this too.
test('the real ignore files sort sample paths into private, noise and public', (t) => {
  const read = (f) => readFileSync(path.join(ROOT, f), 'utf8');
  const samples = {
    private: ['.exarch/a.md', 'infra/a/b.sh', 'ci/teamcity/a.mjs', 'CLAUDE.local.md', 'Plan-Private/a.md', 'games/vigil/src/lib.rs'],
    noise: [
      'target/debug/a', 'crates/a/target/debug/a', 'fuzz/target/a', 'node_modules/a/i.js', 'scripts/node_modules/a/i.js',
      'editor/app/node_modules/a/i.js', 'a.local', 'editor/app/.env.local', '.build/a.log', 'crates/a/.build/a.log',
    ],
    public: [
      'README.md', 'crates/a/src/target.rs', 'docs/targets/a.md', 'a/my_node_modules/b.js', 'docs/local.md',
      'deeper/infra/a', 'a/CLAUDE.local.md',
    ],
  };
  const dir = mkdtempSync(path.join(os.tmpdir(), 'ludion-ignore-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith('GIT_')));
  const git = (args, input) => spawnSync('git', ['-c', 'core.excludesFile=', ...args], { cwd: dir, env, input, encoding: 'utf8' });
  assert.equal(git(['init', '-q']).status, 0);
  writeFileSync(path.join(dir, '.gitignore'), read('.gitignore'));
  const all = Object.values(samples).flat();
  const r = git(['check-ignore', '--no-index', '--stdin', '-z'], all.join('\0'));
  assert.equal(r.status, 0, r.stderr);
  const ignored = new Set(r.stdout.split('\0'));
  const priv = privatePaths(read('.gitignore'), read('.loreignore'));
  const answer = (p) => (!ignored.has(p) ? 'public' : isPrivate(p, priv) ? 'private' : 'noise');
  for (const [want, paths] of Object.entries(samples)) {
    assert.deepEqual(paths.map((p) => [p, answer(p)]), paths.map((p) => [p, want]));
  }
});

test('isPrivate matches the path and anything under it, not a sibling prefix', () => {
  const priv = ['infra', 'ci/teamcity'];
  assert.ok(isPrivate('infra/x/y', priv));
  assert.ok(isPrivate('infra', priv));
  assert.ok(isPrivate(String.raw`ci\teamcity\a`, priv));
  assert.ok(!isPrivate('infrastructure/x', priv));
  assert.ok(!isPrivate('ci/scripts/a', priv));
});

test('parseLoreStatus reads change lines and ignores headers', () => {
  const text = 'Repository abc\nOn branch main revision 5 -> ff\nChanges not staged for commit:\nM a/b.rs\nD gone/\nA new.txt\nUntracked files:\nTracked changes: 1 added\n';
  assert.deepEqual(parseLoreStatus(text), [
    { kind: 'M', path: 'a/b.rs' },
    { kind: 'D', path: 'gone/' },
    { kind: 'A', path: 'new.txt' },
  ]);
});

test('parseLoreDumpFiles keeps files (addr) and drops directories', () => {
  const text = [
    'Repository r',
    'scripts/ id 462 parent 0 sibling 437 mode 00 size 3 flags 0 child 2351',
    'scripts/a b.mjs id 2351 parent 462 sibling 0 mode 00 size 4 flags 1 addr 4ff9-01a1',
  ].join('\n');
  assert.deepEqual(parseLoreDumpFiles(text), ['scripts/a b.mjs']);
});

test('overlaps relates a path to a named file or directory in both directions', () => {
  assert.ok(overlaps('a/b.rs', ['a']));
  assert.ok(overlaps('a/', ['a/b.rs']));
  assert.ok(!overlaps('ab/c', ['a']));
});

test('overlaps treats `.` (the whole tree) as covering every path', () => {
  assert.ok(overlaps('a/b.rs', ['.']));
  assert.ok(overlaps('a/', ['./']));
  assert.ok(overlaps('README.md', ['']));
  assert.ok(overlaps('.', ['a/b.rs']));
});
