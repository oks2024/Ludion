// The editor's Tauri npm packages and Rust crates agree on major.minor, read from the two lock
// files. `tauri build` refuses when they differ, and only a packaging run would stop on it.
//
// `scripts/lists-in-step.mjs` imports `checkTauriVersions`, so `check.mjs` and CI run the same
// check, and `ci/scripts/gate-scripts.test.mjs` imports it too. Zero npm dependencies — Node
// built-ins only.

import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';

const NPM_LOCK = 'editor/app/package-lock.json';
const CARGO_LOCK = 'editor/app/src-tauri/Cargo.lock';
// Every copy, nested ones included: any of them may end up in the bundle.
const NPM_PACKAGE = /(?:^|\/)node_modules\/(@tauri-apps\/(?:api|plugin-[^/]+))$/;

const crateFor = (npmName) => (npmName === '@tauri-apps/api' ? 'tauri' : npmName.replace('@tauri-apps/', 'tauri-'));
const majorMinor = (version) => version.split('.').slice(0, 2).join('.');

/** Every locked version of each name, from a `[[package]]` list. */
function crateVersions(cargoLock) {
  const versions = new Map();
  for (const [, name, version] of cargoLock.matchAll(/^\[\[package\]\]\r?\nname = "([^"]+)"\r?\nversion = "([^"]+)"/gm)) {
    versions.set(name, [...(versions.get(name) ?? []), version]);
  }
  return versions;
}

// `{ errors, count }`: `count` is the npm packages compared.
export function checkTauriVersions(root) {
  const missing = [NPM_LOCK, CARGO_LOCK].filter((file) => !existsSync(path.join(root, file)));
  if (missing.length > 0) {
    return { errors: missing.map((file) => `tauri-versions: ${file} is missing`), count: 0 };
  }
  const errors = [];
  const packages = JSON.parse(readFileSync(path.join(root, NPM_LOCK), 'utf8')).packages ?? {};
  const crates = crateVersions(readFileSync(path.join(root, CARGO_LOCK), 'utf8'));
  let count = 0;
  let api = false;
  for (const [key, { version }] of Object.entries(packages)) {
    const npmName = NPM_PACKAGE.exec(key)?.[1];
    if (npmName === undefined) continue;
    count++;
    api ||= npmName === '@tauri-apps/api';
    const crate = crateFor(npmName);
    const locked = crates.get(crate);
    if (locked === undefined) {
      errors.push(`tauri-versions: ${NPM_LOCK} has \`${npmName}\` ${version}, but ${CARGO_LOCK} has no \`${crate}\` — add the crate or remove the package`);
      continue;
    }
    for (const other of locked.filter((v) => majorMinor(v) !== majorMinor(version))) {
      errors.push(
        `tauri-versions: \`${npmName}\` ${version} (${NPM_LOCK}) and \`${crate}\` ${other} (${CARGO_LOCK}) differ in major.minor, so \`tauri build\` refuses — ` +
          `set the range in editor/app/package.json to ~${majorMinor(other)} and run \`npm install\`, or move the crate`,
      );
    }
  }
  if (!api) errors.push(`tauri-versions: ${NPM_LOCK} has no \`@tauri-apps/api\``);
  return { errors, count };
}
