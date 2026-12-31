#!/usr/bin/env node
// Tests for scripts/privacy-canary.mjs: what it scans, and `--history`.
// The scratch worlds and the fake `lore` come from commit-test-world.mjs. Nothing touches this
// checkout.
//
// Usage:  node --test scripts/privacy-canary.test.mjs
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import assert from 'node:assert/strict';
import { rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { describe, test } from 'node:test';
import { hex, noreply, makeWorld, expectCode, FOREIGN } from './commit-test-world.mjs';

describe('commit.mjs', { concurrency: true }, () => {
  describe('privacy-canary --history', () => {
    const TOKEN = 'zzsecretzz';
    const KNOWN = 'ci/teamcity/privacy-known-commits.txt';
    const trailer = `[lore 9 | ${hex('9')}]`;

    function historyWorld(t) {
      const w = makeWorld(t);
      const author = w.workspace('author');
      const commit = (message, ...args) => {
        author.git('commit', '-q', '--allow-empty', '-m', message, ...args);
        return author.git('rev-parse', 'HEAD');
      };
      const scan = (...args) => {
        author.git('push', '-q', 'origin', 'HEAD:main');
        author.git('fetch', '-q', 'origin');
        return author.script('privacy-canary.mjs', '--history', ...args);
      };
      author.write('ci/teamcity/privacy-tokens.txt', `# comment\n\nunused\n${TOKEN}\n`);
      return { author, commit, scan };
    }

    test('35. reports commits and token numbers, never the text, and passes the known ones', (t) => {
      const { author, commit, scan } = historyWorld(t);
      const inMessage = commit(`subject words\n\nabout ${TOKEN.toUpperCase()}\n\n${trailer}`);
      const inName = commit(`named\n\n${trailer}`, `--author=Some ${TOKEN} <${noreply('x')}>`);
      const foreign = commit(`foreign\n\n${trailer}`, `--author=Somebody <${FOREIGN}>`);
      author.git('config', 'user.email', FOREIGN);
      const contribution = commit('a contribution');
      author.git('config', 'user.email', noreply('author'));
      commit(`clean\n\n${trailer}`);

      const r = scan();
      expectCode(r, 1);
      const lines = r.out.split('\n');
      const line = (sha) => lines.find((l) => l.startsWith(sha));
      assert.equal(line(inMessage), `${inMessage}: message token #4`);
      assert.equal(line(inName), `${inName}: author name token #4`);
      assert.equal(line(foreign), `${foreign}: author address not noreply`);
      assert.equal(line(contribution), undefined);
      assert.match(r.out, /3 with hits \(0 known, 3 new\)/);
      for (const secret of [TOKEN, TOKEN.toUpperCase(), FOREIGN, 'Somebody', 'subject words']) {
        assert.ok(!r.out.includes(secret), `printed ${secret}:\n${r.out}`);
      }

      author.write(KNOWN, `# known hits\n\n${[inMessage, inName, foreign].join('\n')}\n`);
      const known = scan();
      expectCode(known, 0);
      assert.ok(known.out.includes(`${inMessage}: message token #4 (known)`));
      assert.match(known.out, /3 with hits \(3 known, 0 new\)/);

      const fresh = commit(`again ${TOKEN}`);
      const again = scan();
      expectCode(again, 1);
      assert.ok(again.out.split('\n').includes(`${fresh}: message token #4`));
      assert.match(again.out, /4 with hits \(3 known, 1 new\)/);
    });

    test('36. needs origin/main and no other mode', (t) => {
      const { author } = historyWorld(t);
      for (const args of [['--staged'], ['--message', 'm'], ['--message-file', 'README.md']]) {
        expectCode(author.script('privacy-canary.mjs', '--history', ...args), 2);
      }
      author.git('update-ref', '-d', 'refs/remotes/origin/main');
      const r = author.script('privacy-canary.mjs', '--history');
      expectCode(r, 2);
      assert.match(r.out, /origin\/main/);
    });
  });

  describe('privacy-canary: what is scanned', () => {
    const TOKEN = 'zzsecretzz';
    // `abcde` is under the length a binary or a UTF-16 search takes.
    function scanWorld(t) {
      const w = makeWorld(t, { remote: false });
      const a = w.workspace('a', { init: 'master' });
      const tokens = path.join(w.root, 'tokens.txt');
      writeFileSync(tokens, `# tokens\n${TOKEN}\nabcde\n`);
      const scan = (...args) => {
        const r = a.script('privacy-canary.mjs', '--tokens', tokens, ...args);
        assert.ok(!r.out.toLowerCase().replaceAll('\0', '').includes(TOKEN), `printed the token:\n${r.out}`);
        return r;
      };
      return { w, a, scan };
    }
    const lines = (r) => r.out.split('\n');
    const binary = (text) => Buffer.concat([Buffer.from([0x89, 0x50, 0, 0, 0xff]), Buffer.from(text), Buffer.from([0, 0xfe])]);

    test('47. a token in a file or folder name is found, and masked in the report', (t) => {
      const { a, scan } = scanWorld(t);
      a.write('notes/ZZSecretZZ-plan.txt', 'clean\n');
      a.write(`${TOKEN}/abcde.bin`, binary('clean'));
      const r = scan();
      expectCode(r, 1);
      assert.ok(lines(r).includes('notes/***-plan.txt: token #2'), r.out);
      assert.ok(lines(r).includes('***/***.bin: token #2'), r.out);
      assert.ok(lines(r).includes('***/***.bin: token #3'), r.out);
    });

    test('48. a token in a binary is found, plain and as UTF-16; a short one is not looked for', (t) => {
      const { a, scan } = scanWorld(t);
      a.write('plain.png', binary(`x${TOKEN.toUpperCase()}x`));
      a.write('wide.dat', binary(Buffer.from(TOKEN, 'utf16le')));
      a.write('short.png', binary('abcde'));
      const r = scan();
      expectCode(r, 1);
      assert.ok(lines(r).includes('plain.png: token #2'), r.out);
      assert.ok(lines(r).includes('wide.dat: token #2'), r.out);
      assert.doesNotMatch(r.out, /short\.png/);
    });

    test('49. a UTF-16 token is found in a UTF-16 file and past the sniffed head of a text file', (t) => {
      const { a, scan } = scanWorld(t);
      a.write('bom.txt', Buffer.from(`\ufeffhello ${TOKEN}\n`, 'utf16le'));
      a.write('late.txt', Buffer.concat([Buffer.from('a\n'.repeat(5000)), Buffer.from(TOKEN, 'utf16le')]));
      const r = scan();
      expectCode(r, 1);
      assert.ok(lines(r).includes('bom.txt: token #2'), r.out);
      assert.ok(lines(r).includes('late.txt: token #2'), r.out);
    });

    test('50. a text hit names the line and the token number, in the tree and in a message', (t) => {
      const { a, scan } = scanWorld(t);
      a.write('x.txt', `one\ntwo ${TOKEN}\n`);
      const tree = scan();
      expectCode(tree, 1);
      assert.ok(lines(tree).includes('x.txt:2: token #2'), tree.out);
      const message = scan('--message', `subject\n\n${TOKEN}`);
      expectCode(message, 1);
      assert.ok(lines(message).includes('message:3: token #2'), message.out);
    });

    test('51. --staged reads what is staged, not the file on disk', (t) => {
      const { a, scan } = scanWorld(t);
      a.write('x.txt', `${TOKEN}\n`);
      a.write('b.png', binary(TOKEN));
      a.git('add', 'x.txt', 'b.png');
      a.write('x.txt', 'clean\n');
      rmSync(path.join(a.dir, 'b.png'));
      const dirty = scan('--staged');
      expectCode(dirty, 1);
      assert.ok(lines(dirty).includes('x.txt:1: token #2'), dirty.out);
      assert.ok(lines(dirty).includes('b.png: token #2'), dirty.out);

      a.git('rm', '-q', '--cached', 'b.png');
      a.git('add', 'x.txt');
      a.write('x.txt', `${TOKEN}\n`);
      expectCode(scan('--staged'), 0);
    });

    test('52. --tree scans a tree, or what it changes against another', (t) => {
      const { a, scan } = scanWorld(t);
      const commit = () => {
        a.git('commit', '-q', '--allow-empty', '-m', 'c');
        return a.git('rev-parse', 'HEAD');
      };
      a.write('old.txt', `${TOKEN}\n`);
      a.write('gone.txt', `${TOKEN}\n`);
      a.git('add', 'old.txt', 'gone.txt');
      const first = commit();
      a.git('rm', '-q', 'gone.txt');
      a.write('new.txt', 'clean\n');
      a.git('add', 'new.txt');
      a.git('update-index', '--add', '--cacheinfo', `160000,${first},sub`);
      const second = commit();
      a.write('new.txt', `${TOKEN} on disk only\n`);

      const whole = scan('--tree', second);
      expectCode(whole, 1);
      assert.ok(lines(whole).includes('old.txt:1: token #2'), whole.out);
      assert.doesNotMatch(whole.out, /new\.txt|gone\.txt/);

      const change = scan('--tree', second, '--against', first);
      expectCode(change, 0);
      assert.match(change.out, /2 listed, 1 scanned, 1 not searchable \(submodules, links\), clean/);

      for (const args of [['--against', first], ['--tree', second, '--staged'], ['--tree', second, '--history'], ['--tree', second, '--message', 'm'], ['--tree', 'no-such-tree']]) {
        expectCode(scan(...args), 2);
      }
    });
  });
});
