#!/usr/bin/env node
// scripts/third-party.mjs — write the licences of everything the installed editor carries.
//
// Usage: node scripts/third-party.mjs [--out <file>] [--target <triple>]
//        node scripts/third-party.mjs --check
//   --out <file>       the text file to write; default target/editor-bundle/THIRD-PARTY-LICENSES.txt.
//   --target <triple>  the platform the editor is built for; default this computer's.
//   --check            only tell whether every npm package that ships has a licence `deny.toml`
//                      accepts, and that the table in `licenses/third-party/` is whole. Runs nothing.
//   --help, -h         print this text.
//
// Writing needs `npm ci` in `editor/app`, cargo, and the toolchain's copyright notices. Crates not
// yet downloaded are fetched by cargo. The logic is in `scripts/third-party-lib.mjs`; the standard
// texts for packages that carry none are in `licenses/spdx/`, and those of the code that crates
// bring along in `licenses/third-party/`.

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { writeFileAtomic } from './atomic-write.mjs';
import {
  checkNpm, denyAllow, htmlToText, isLicenceFile, isNativeFile, libraryLicenceFiles, licenceTexts, nativeEntries, npmPackages,
  normalizeText, parseNativeTable, render, repositoryUrl, treeCrates,
} from './third-party-lib.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const APP = path.join(ROOT, 'editor', 'app');
const HOST_MANIFEST = 'editor/app/src-tauri/Cargo.toml';
const SKIPPED_FOLDERS = ['node_modules', 'target', 'tests'];
// Not built into a program either, so their code is not carried.
const NOT_BUILT = [...SKIPPED_FOLDERS, 'benches', 'examples'];
const NATIVE_DIR = path.join(ROOT, 'licenses', 'third-party');

const read = (...parts) => fs.readFileSync(path.join(...parts), 'utf8');
const readLock = () => JSON.parse(read(APP, 'package-lock.json'));
const run = (command, args) => execFileSync(command, args, { cwd: ROOT, encoding: 'utf8', maxBuffer: 256 << 20 });

function help() {
  const lines = [];
  for (const line of fs.readFileSync(fileURLToPath(import.meta.url), 'utf8').split('\n')) {
    if (line.startsWith('#!')) continue;
    if (line.startsWith('//')) lines.push(line.slice(3));
    else if (lines.length) break;
  }
  console.log(lines.join('\n'));
}

// The licence files under `folder`, `{ file, text }` with `file` relative to it.
function licenceFiles(folder, relative = '') {
  return fs.readdirSync(path.join(folder, relative), { withFileTypes: true })
    .sort((a, b) => (a.name < b.name ? -1 : 1))
    .flatMap((entry) => {
      const file = relative ? `${relative}/${entry.name}` : entry.name;
      if (entry.isDirectory()) return SKIPPED_FOLDERS.includes(entry.name) ? [] : licenceFiles(folder, file);
      return entry.isFile() && isLicenceFile(file) ? [{ file, text: read(folder, file) }] : [];
    });
}

// The files of compiled code under `folder`, relative to it.
function nativeFiles(folder, relative = '') {
  return fs.readdirSync(path.join(folder, relative), { withFileTypes: true })
    .sort((a, b) => (a.name < b.name ? -1 : 1))
    .flatMap((entry) => {
      const file = relative ? `${relative}/${entry.name}` : entry.name;
      if (entry.isDirectory()) return NOT_BUILT.includes(entry.name) ? [] : nativeFiles(folder, file);
      return isNativeFile(entry.name) ? [file] : [];
    });
}

const readNativeTable = () => parseNativeTable(read(NATIVE_DIR, 'index.json'), (file) => fs.existsSync(path.join(NATIVE_DIR, file)));

function npmPackage({ key, name, version, license }, shared) {
  const folder = path.join(APP, key);
  const manifestFile = path.join(folder, 'package.json');
  const manifest = fs.existsSync(manifestFile) ? JSON.parse(read(manifestFile)) : undefined;
  if (manifest?.version !== version) {
    throw new Error(`\`${name}\` ${version} is not installed in editor/app — run \`npm ci\` in editor/app`);
  }
  const author = typeof manifest.author === 'string' ? manifest.author : manifest.author?.name;
  return {
    name,
    version,
    license,
    source: repositoryUrl(manifest.repository) ?? `https://www.npmjs.com/package/${name}/v/${version}`,
    ...licenceTexts({ name, version, license, authors: author ? [author] : [] }, licenceFiles(folder), shared),
  };
}

// The crates of both workspaces that are built into the editor, Ludion's own left out.
function shippedCrates(target) {
  const tree = (...select) => treeCrates(run('cargo', ['tree', '--locked', '-e', 'normal', '--target', target, '--prefix', 'none', '-f', '{p}', ...select]));
  const metadata = (...select) => {
    const { packages } = JSON.parse(run('cargo', ['metadata', '--locked', '--format-version', '1', ...select]));
    return new Map(packages.map((p) => [`${p.name} ${p.version}`, p]));
  };
  const shipped = new Map();
  for (const [treeSelect, workspace] of [
    [['-p', 'ludion-cli', '-p', 'ludion-mcp'], []],
    [['--manifest-path', HOST_MANIFEST], ['--manifest-path', HOST_MANIFEST]],
  ]) {
    const known = metadata('--filter-platform', target, ...workspace);
    // A proc macro runs on the building computer, so the tree lists what it needs there, which the
    // target's metadata leaves out.
    let everywhere;
    for (const { name, version } of tree(...treeSelect)) {
      const key = `${name} ${version}`;
      const found = known.get(key) ?? (everywhere ??= metadata(...workspace)).get(key);
      if (!found) throw new Error(`cargo tree lists \`${name}\` ${version}, which cargo metadata does not — run the command again, and report it if it stays`);
      const vendored = path.relative(path.join(ROOT, 'vendor'), found.manifest_path);
      const own = !found.source && (vendored.startsWith('..') || path.isAbsolute(vendored));
      if (!own) shipped.set(key, found);
    }
  }
  return [...shipped.values()];
}

function crate(found, shared) {
  const { name, version, authors } = found;
  const folder = path.dirname(found.manifest_path);
  const files = licenceFiles(folder);
  const named = found.license_file?.replaceAll('\\', '/').replace(/^\.\//, '');
  if (named && !files.some(({ file }) => file === named)) files.push({ file: named, text: read(folder, named) });
  return {
    name,
    version,
    license: found.license ?? `see ${named}`,
    source: found.repository || `https://crates.io/crates/${name}/${version}`,
    ...licenceTexts({ name, version, license: found.license, authors }, files, shared),
  };
}

function standardLibrary() {
  const doc = path.join(run('rustc', ['--print', 'sysroot']).trim(), 'share', 'doc', 'rust');
  const notices = path.join(doc, 'COPYRIGHT-library.html');
  const folder = path.join(doc, 'licenses');
  if (!fs.existsSync(notices) || !fs.existsSync(folder)) {
    throw new Error('the Rust toolchain has no copyright notices (share/doc/rust in its sysroot) — run `rustup component add rustc`, or reinstall the toolchain with rustup');
  }
  const page = read(notices);
  return [
    { title: 'Copyright notices', text: htmlToText(page) },
    ...libraryLicenceFiles(fs.readdirSync(folder).sort(), page).map((file) => ({ title: file, text: read(folder, file) })),
  ];
}

// Every failing package at once, not one per run.
function each(items, errors, build) {
  return items.flatMap((item) => {
    try {
      return [build(item)];
    } catch (error) {
      errors.push(error.message);
      return [];
    }
  });
}

function fail(errors) {
  for (const error of errors) console.error(`third-party: ${error}`);
  process.exit(1);
}

function write(out, target) {
  const shared = {
    allow: denyAllow(read(ROOT, 'deny.toml')),
    spdx: (id) => {
      const file = path.join(ROOT, 'licenses', 'spdx', `${id}.txt`);
      return fs.existsSync(file) ? read(file) : undefined;
    },
  };
  const errors = [];
  const npm = each(npmPackages(readLock()), errors, (entry) => npmPackage(entry, shared));
  const host = /^host: (.+)$/m.exec(run('rustc', ['-vV']))[1].trim();
  const shipped = shippedCrates(target ?? host);
  const crates = each(shipped, errors, (found) => crate(found, shared));
  const native = nativeEntries(
    shipped.map(({ name, version, manifest_path: manifest }) => ({ name, version, native: nativeFiles(path.dirname(manifest)) })),
    readNativeTable(),
  );
  errors.push(...native.errors);
  for (const found of crates) {
    found.notes = native.notes.get(`${found.name} ${found.version}`);
    for (const { what, file } of native.texts.get(`${found.name} ${found.version}`) ?? []) {
      found.texts.push({ file: `${what}: ${file}`, text: normalizeText(read(NATIVE_DIR, file)) });
    }
  }
  const std = standardLibrary();
  if (errors.length > 0) fail(errors);
  const text = render({ npm, crates, std });
  writeFileAtomic(out, text);

  const standard = [...npm, ...crates].filter((p) => p.standard.length > 0).map((p) => `${p.name} ${p.version} (${p.standard.join(', ')})`);
  const mpl = crates.filter((p) => p.license.includes('MPL')).map((p) => `${p.name} ${p.version} ${p.source}`);
  console.log(`third-party: ${npm.length} npm packages, ${crates.length} crates and the Rust standard library for ${target ?? host}, ${Buffer.byteLength(text)} bytes in ${out}`);
  console.log(`Given a standard text (${standard.length}): ${standard.sort().join('; ') || 'none'}`);
  const copyright = [...npm, ...crates].filter((p) => p.texts.some(({ file }) => /(^|\/)copyright[^/]*$/i.test(file)));
  console.log(`With a COPYRIGHT file (${copyright.length}): ${copyright.map((p) => `${p.name} ${p.version}`).sort().join('; ') || 'none'}`);
  console.log(`Standard library licence files: ${std.slice(1).map(({ title }) => title).join(', ')}`);
  console.log(`Under the MPL (${mpl.length}):\n${mpl.sort().map((line) => `  ${line}`).join('\n')}`);
}

function main() {
  let values;
  try {
    ({ values } = parseArgs({
      options: { out: { type: 'string' }, target: { type: 'string' }, check: { type: 'boolean' }, help: { type: 'boolean', short: 'h' } },
    }));
  } catch (error) {
    fail([`${error.message} — see \`node scripts/third-party.mjs --help\``]);
  }
  if (values.help) return help();
  try {
    if (values.check) {
      const { errors, count } = checkNpm(readLock(), read(ROOT, 'deny.toml'));
      if (errors.length > 0) fail(errors);
      readNativeTable();
      console.log(`third-party: the licences of all ${count} npm packages that ship are accepted`);
      return;
    }
    write(values.out ? path.resolve(values.out) : path.join(ROOT, 'target', 'editor-bundle', 'THIRD-PARTY-LICENSES.txt'), values.target);
  } catch (error) {
    fail([error.message]);
  }
}

main();
