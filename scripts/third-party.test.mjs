// `node --test scripts/third-party.test.mjs`: the notices generator's logic, and `--check` on this
// repository, so a new npm package under a licence `deny.toml` refuses fails the gate scripts. Needs
// neither `node_modules` nor cargo.

import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  checkNpm, chooseLicenses, denyAllow, heldLicences, htmlToText, isLicenceFile, isNativeFile, libraryLicenceFiles, licenceTexts,
  nativeEntries, npmPackages, parseLicense, parseNativeTable, render, repositoryUrl, standardText, treeCrates,
} from './third-party-lib.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const ALLOW = ['MIT', 'Apache-2.0', 'Apache-2.0 WITH LLVM-exception', 'Unicode-3.0', 'MPL-2.0', 'BSD-3-Clause'];
const DENY = `[licenses]\nallow = [\n    "MIT",\n    # "GPL-3.0",\n    "ISC",\n]\n\n[bans]\nallow = ["GPL-2.0"]\n`;
const LOCK = {
  packages: {
    '': { name: 'app', version: '0.0.0' },
    'node_modules/react': { version: '1.0.0', license: 'MIT' },
    'node_modules/@scope/kit': { version: '2.0.0', license: 'ISC' },
    'node_modules/react/node_modules/helper': { version: '3.0.0', license: 'MIT' },
    'node_modules/vite': { version: '4.0.0', license: 'MIT', dev: true },
    'node_modules/vitest': { version: '4.0.0', license: 'MIT', dev: true },
    'node_modules/types': { version: '1.0.0', license: 'MIT', devOptional: true },
  },
};

test('the npm list is what is no dev dependency, nested copies included, and vite', () => {
  assert.deepEqual(npmPackages(LOCK).map((p) => `${p.name} ${p.version}`), ['react 1.0.0', '@scope/kit 2.0.0', 'helper 3.0.0', 'vite 4.0.0']);
});

test('licence expressions', () => {
  const chosen = (expression) => chooseLicenses(parseLicense(expression), ALLOW);
  assert.deepEqual(chosen('Apache-2.0 OR MIT'), ['MIT']);
  assert.deepEqual(chosen('Apache-2.0/MIT'), ['MIT']);
  assert.deepEqual(chosen('Apache-2.0 / MIT'), ['MIT']);
  assert.deepEqual(chosen('BSD-3-Clause OR Apache-2.0'), ['Apache-2.0']);
  assert.deepEqual(chosen('GPL-3.0 OR Apache-2.0 WITH LLVM-exception'), ['Apache-2.0 WITH LLVM-exception']);
  assert.deepEqual(chosen('(MIT OR Apache-2.0) AND Unicode-3.0'), ['MIT', 'Unicode-3.0']);
  assert.deepEqual(chosen('MIT OR Apache-2.0 AND Unicode-3.0'), ['MIT']);
  assert.equal(chosen('MIT AND GPL-3.0'), null);
  assert.equal(chosen('GPL-2.0'), null);
  for (const broken of ['', 'MIT OR', '(MIT', 'MIT Apache-2.0', 'SEE LICENSE IN x']) {
    assert.throws(() => parseLicense(broken), /not a licence expression/, broken);
  }
});

test('the allow list is the one of `[licenses]`, comments left out', () => {
  assert.deepEqual(denyAllow(DENY), ['MIT', 'ISC']);
  assert.throws(() => denyAllow('[bans]\nallow = []\n'), /deny\.toml/);
});

test('a licence deny.toml does not accept, and a missing one, are refused by name', () => {
  const lock = { packages: { 'node_modules/bad': { version: '1.0.0', license: 'GPL-3.0' }, 'node_modules/mute': { version: '2.0.0' } } };
  const { errors, count } = checkNpm(lock, DENY);
  assert.equal(count, 2);
  assert.match(errors[0], /`bad` 1\.0\.0 is under `GPL-3\.0`.*deny\.toml/);
  assert.match(errors[1], /`mute` 2\.0\.0 names no licence/);
});

test('this repository ships only accepted npm licences', () => {
  const run = spawnSync(process.execPath, [path.join(ROOT, 'scripts', 'third-party.mjs'), '--check'], { encoding: 'utf8' });
  assert.equal(run.status, 0, run.stderr);
  assert.equal(run.stdout.trim().split('\n').length, 1);
});

test('a package without its own licence text gets the standard one', () => {
  const shared = { allow: ALLOW, spdx: (id) => (id === 'MIT' ? 'MIT License\n\nCopyright (c) <year> <copyright holders>\n' : undefined) };
  const pkg = { name: 'bare', version: '1.0.0', license: 'Apache-2.0 OR MIT', authors: ['Ann', 'Bo'] };
  const files = [{ file: 'NOTICE', text: 'notice' }, { file: 'COPYRIGHT', text: 'held' }, { file: 'vendored/LICENSE', text: 'of C code' }];
  const filled = licenceTexts(pkg, files, shared);
  assert.deepEqual(filled.standard, ['MIT']);
  assert.deepEqual(filled.texts.map((t) => t.file), ['NOTICE', 'COPYRIGHT', 'vendored/LICENSE', 'standard MIT text']);
  assert.match(filled.texts[3].text, /^Copyright \(c\) Ann, Bo$/m);

  const own = licenceTexts(pkg, [{ file: 'LICENSE-MIT', text: `${MIT}\r\n` }], shared);
  assert.deepEqual(own, { texts: [{ file: 'LICENSE-MIT', text: MIT }], standard: [] });

  assert.match(licenceTexts({ ...pkg, authors: [] }, [], shared).texts[0].text, /Copyright \(c\) the bare authors/);
  assert.throws(() => licenceTexts({ ...pkg, license: 'Unicode-3.0' }, [], shared), /`bare` 1\.0\.0 .*licenses\/spdx\/Unicode-3\.0\.txt/);
  assert.throws(() => licenceTexts({ ...pkg, license: undefined }, [], shared), /neither a licence text nor a licence name/);
  assert.deepEqual(licenceTexts({ ...pkg, license: undefined }, [{ file: 'TERMS', text: 'x' }], shared).standard, []);
});

const MIT = [
  'Permission is hereby granted, free of charge, to any person obtaining a copy of this software.',
  'The above copyright notice and this permission notice shall be included.',
].join('\n');
const APACHE = 'TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION';
const texts = { allow: ALLOW, spdx: (id) => `standard ${id}` };
const standardFor = (license, ...files) =>
  licenceTexts({ name: 'p', version: '1.0.0', license, authors: [] }, files.map(([file, text]) => ({ file, text })), texts).standard;

test('a file that only points elsewhere covers nothing, and stays', () => {
  const pointer = ['COPYING', 'This project is MIT or Apache-2.0, see .licenses/ for the terms.'];
  assert.deepEqual(standardFor('MIT OR Apache-2.0', pointer), ['MIT']);
  const filled = licenceTexts({ name: 'p', version: '1', license: 'MIT', authors: [] }, [{ file: pointer[0], text: pointer[1] }], texts);
  assert.deepEqual(filled.texts.map((t) => t.file), ['COPYING', 'standard MIT text']);
});

test('the folders `licenses` and `.licenses` hold texts under any name, and count', () => {
  for (const file of ['.licenses/APACHE', 'licenses/second.txt', 'a/licenses/third']) assert.ok(isLicenceFile(file), file);
  assert.ok(!isLicenceFile('licenses/build.rs'));
  assert.deepEqual(standardFor('Apache-2.0', ['.licenses/APACHE', APACHE]), []);
  assert.deepEqual(standardFor('Apache-2.0', ['vendored/LICENSE', APACHE]), ['Apache-2.0']);
});

test('an `AND` needs every text, and gets only the missing one', () => {
  assert.deepEqual(standardFor('(MIT OR Apache-2.0) AND Unicode-3.0', ['LICENSE-APACHE', APACHE]), ['Unicode-3.0']);
  assert.deepEqual(standardFor('MIT AND Apache-2.0', ['LICENSE', MIT]), ['Apache-2.0']);
});

test('a sentence is found wherever the lines break', () => {
  assert.deepEqual(heldLicences(MIT.replaceAll(' ', '\n   ')), ['MIT']);
  assert.deepEqual(heldLicences('Licensed under the Apache License, Version 2.0'), []);
});

test('native code needs an entry for the version that ships', () => {
  assert.ok(['a.c', 'b.ispc', 'w.lib', 'x.m', 'y.S'].every(isNativeFile));
  assert.ok(!['a.rs', 'README.md', 'c.cargo'].some(isNativeFile));
  const text = { crate: 'a', version: '1.0.0', what: 'w', file: 'w.txt', from: 'u' };
  const own = { crate: 'b', version: '1.0.0', own: 'why' };
  const crate = (name, version, native) => ({ name, version, native });
  const found = nativeEntries(
    [crate('a', '1.0.0', []), crate('b', '1.0.0', ['b.c']), crate('c', '1.0.0', []), crate('a', '2.0.0', []), crate('d', '1.0.0', ['d.c'])],
    [text, own],
  );
  assert.deepEqual(found.texts.get('a 1.0.0'), [text]);
  assert.deepEqual(found.texts.get('b 1.0.0'), []);
  assert.equal(found.errors.length, 2);
  assert.match(found.errors[0], /`a` ships as 2\.0\.0.*look at the new one/);
  assert.match(found.errors[1], /`d` 1\.0\.0 .*d\.c/);
});

test('the table must parse, be whole and have its texts; the committed one does', () => {
  assert.throws(() => parseNativeTable('{', () => true), /not JSON/);
  assert.throws(() => parseNativeTable('[{"crate":"a","version":"1"}]', () => true), /lacks what, file, from/);
  assert.throws(() => parseNativeTable('[{"crate":"a","version":"1","what":"w","file":"f","from":"u"}]', () => false), /no licenses\/third-party\/f/);
  const folder = path.join(ROOT, 'licenses', 'third-party');
  const table = parseNativeTable(readFileSync(path.join(folder, 'index.json'), 'utf8'), (file) => existsSync(path.join(folder, file)));
  assert.ok(table.length > 0);
});

test('a note stands below its crate in the list, and an empty one is refused', () => {
  const entry = { crate: 'b', version: '1.0.0', own: 'why', note: 'used under BSD' };
  const { notes } = nativeEntries([{ name: 'b', version: '1.0.0', native: [] }], [entry]);
  const pkg = (name) => ({ name, version: '1.0.0', license: 'MIT', source: 's', texts: [], notes: notes.get(`${name} 1.0.0`) });
  const out = render({ npm: [], crates: [pkg('a'), pkg('b'), pkg('c')], std: [] });
  assert.match(out, /^b 1\.0\.0 {2}\|.*\n {2}used under BSD\nc 1\.0\.0 /m);
  assert.throws(() => parseNativeTable('[{"crate":"a","version":"1","own":"o","note":""}]', () => true), /note/);
});

test('every committed standard text is recognised as itself', () => {
  for (const file of readdirSync(path.join(ROOT, 'licenses', 'spdx'))) {
    const id = file.replace(/\.txt$/, '');
    assert.ok(heldLicences(readFileSync(path.join(ROOT, 'licenses', 'spdx', file), 'utf8')).includes(id), id);
  }
});

test('the committed standard texts take the authors', () => {
  for (const id of ['MIT', 'BSD-3-Clause']) {
    const text = standardText(readFileSync(path.join(ROOT, 'licenses', 'spdx', `${id}.txt`), 'utf8'), 'Ann');
    assert.match(text, /^Copyright \(c\) Ann\r?$/m, id);
    assert.doesNotMatch(text, /<year>/, id);
  }
});

test('licence files are texts, not sources with such a name', () => {
  for (const name of ['LICENSE', 'license.md', 'LICENSE.MIT', 'LICENCE-APACHE', 'COPYING', 'UNLICENSE', 'NOTICE.txt', 'Copyright']) {
    assert.ok(isLicenceFile(name), name);
  }
  for (const name of ['license.rs', 'notice.js', 'license.h', 'copyright.rs', 'README.md']) assert.ok(!isLicenceFile(name), name);
});

test('the toolchain licences the standard library page names', () => {
  const files = ['Apache-2.0.txt', 'GPL-2.0-only.txt', 'LLVM-exception.txt', 'MIT.txt', 'NCSA.txt'];
  const page = 'Apache-2.0 WITH LLVM-exception OR MIT. GPLv2, LGPL-2.0-only, NCSA-like';
  assert.deepEqual(libraryLicenceFiles(files, page), ['Apache-2.0.txt', 'LLVM-exception.txt', 'MIT.txt']);
  assert.deepEqual(libraryLicenceFiles(files, 'the LLVM-exception. Also NCSA.'), ['NCSA.txt']);
});

test('cargo tree and repository fields', () => {
  assert.deepEqual(treeCrates('a v1.0.0 (C:\\x\\a)\nb v2.0.0+c (proc-macro)\n\nb v2.0.0+c (*)\n'), [
    { name: 'a', version: '1.0.0' },
    { name: 'b', version: '2.0.0+c' },
  ]);
  assert.equal(repositoryUrl({ type: 'git', url: 'git+https://github.com/a/b.git', directory: 'x' }), 'https://github.com/a/b');
  assert.equal(repositoryUrl('git@github.com:a/b.git'), 'https://github.com/a/b');
  assert.equal(repositoryUrl('a/b'), 'https://github.com/a/b');
  assert.equal(repositoryUrl(undefined), undefined);
});

test('the copyright page becomes text, the licences in it as they are', () => {
  const html = '<html><head><title>t</title></head><body>\n    <h3>dep</h3>\n    <pre>\n   &#34;You&#34; &lt;x&gt;\n</pre>\n</body></html>';
  assert.equal(htmlToText(html), 'dep\n\n   "You" <x>');
});

test('equal texts once, and the same file for any input order, with no path of a computer', () => {
  const pkg = (name, version, texts) => ({ name, version, license: 'MIT', source: `https://example.org/${name}`, texts });
  const same = [{ file: 'LICENSE', text: 'shared text' }];
  const crates = [pkg('b', '1.0.0', same), pkg('a', '2.0.0', same), pkg('a', '1.0.0', [{ file: 'LICENSE', text: 'other' }, ...same])];
  const npm = [pkg('z', '1.0.0', same)];
  const std = [{ title: 'MIT.txt', text: 'std\r\n' }];
  const out = render({ npm, crates, std });
  assert.equal(out.split('shared text').length, 2);
  assert.match(out, /Used by:\n {2}z 1\.0\.0 \(LICENSE\)\n {2}a 1\.0\.0 \(LICENSE\)\n {2}a 2\.0\.0 \(LICENSE\)\n {2}b 1\.0\.0 \(LICENSE\)\n\nshared text/);
  const shuffled = render({ npm, crates: [...crates].reverse().map((p) => ({ ...p, texts: [...p.texts].reverse() })), std });
  assert.equal(shuffled, out);
  assert.doesNotMatch(out, /\r|[A-Za-z]:\\|\/Users\/|\/home\//);
});
