// The logic of `scripts/third-party.mjs`: which packages ship, which licence texts they get, and the
// text file made of them. Nothing here touches the disk or runs a program, so
// `scripts/third-party.test.mjs` covers it without `node_modules` or cargo.

/** The `[licenses] allow` list of `deny.toml`. */
export function denyAllow(toml) {
  const lines = toml.split(/\r?\n/).filter((line) => !line.trim().startsWith('#'));
  const section = /^\[licenses\]$([\s\S]*?)(?=^\[|(?![\s\S]))/m.exec(lines.join('\n'))?.[1] ?? '';
  const list = /^allow\s*=\s*\[([\s\S]*?)\]/m.exec(section)?.[1];
  if (list === undefined) throw new Error('deny.toml has no `[licenses] allow` list — restore it: it is the one list of accepted licences');
  return [...list.matchAll(/"([^"]+)"/g)].map((m) => m[1]);
}

/** The lock file's entries that reach the installed editor: what is not a dev dependency, and `vite`. */
export function npmPackages(lock) {
  return Object.entries(lock.packages ?? {})
    .filter(([key, entry]) => {
      if (key === '') return false;
      return /(^|\/)node_modules\/vite$/.test(key) || !(entry.dev || entry.devOptional);
    })
    .map(([key, entry]) => ({
      key,
      name: entry.name ?? key.slice(key.lastIndexOf('node_modules/') + 'node_modules/'.length),
      version: entry.version,
      license: entry.license,
    }));
}

// An SPDX expression as a tree: `{ id }` (an exception stays part of it: `X WITH Y`) or
// `{ op: 'OR' | 'AND', parts }`. `/` is the old spelling of `OR`.
export function parseLicense(expression) {
  const tokens = String(expression).replaceAll('/', ' OR ').match(/[()]|[^\s()]+/g) ?? [];
  let at = 0;
  const fail = () => {
    throw new Error(`\`${expression}\` is not a licence expression`);
  };
  const word = () => {
    const token = tokens[at++];
    if (token === undefined || ['(', ')', 'AND', 'OR', 'WITH'].includes(token)) fail();
    return token;
  };
  const atom = () => {
    if (tokens[at] === '(') {
      at++;
      const inner = or();
      if (tokens[at++] !== ')') fail();
      return inner;
    }
    let id = word();
    if (tokens[at] === 'WITH') {
      at++;
      id = `${id} WITH ${word()}`;
    }
    return { id };
  };
  const chain = (op, next) => () => {
    const parts = [next()];
    while (tokens[at] === op) {
      at++;
      parts.push(next());
    }
    return parts.length === 1 ? parts[0] : { op, parts };
  };
  const and = chain('AND', atom);
  const or = chain('OR', and);
  const tree = or();
  if (at !== tokens.length) fail();
  return tree;
}

/**
 * The licences taken to satisfy `tree` from those in `allow`: one side of an `OR` (MIT first, then
 * Apache-2.0, then as written), all of an `AND`. `null` when `allow` cannot satisfy it.
 */
export function chooseLicenses(tree, allow) {
  if (tree.id !== undefined) return allow.includes(tree.id) ? [tree.id] : null;
  const parts = tree.parts.map((part) => chooseLicenses(part, allow));
  if (tree.op === 'AND') return parts.includes(null) ? null : [...new Set(parts.flat())];
  const rank = (ids) => {
    const only = ids.length === 1 ? ['MIT', 'Apache-2.0'].indexOf(ids[0]) : -1;
    return only === -1 ? 2 : only;
  };
  return parts.filter((ids) => ids !== null).sort((a, b) => rank(a) - rank(b))[0] ?? null;
}

function choose(name, version, license, allow) {
  const where = `\`${name}\` ${version}`;
  if (typeof license !== 'string' || license === '') {
    throw new Error(`${where} names no licence — remove the package, or find out its licence and take one that says it`);
  }
  let ids;
  try {
    ids = chooseLicenses(parseLicense(license), allow);
  } catch (error) {
    throw new Error(`${where}: ${error.message} — remove the package or take one with a licence in deny.toml`);
  }
  if (ids === null) {
    throw new Error(`${where} is under \`${license}\`, which deny.toml does not accept — remove the package, or add the licence to \`[licenses] allow\` in deny.toml if it is acceptable`);
  }
  return ids;
}

// The ids whose texts are still to be added so that `held` satisfies `tree`: of an `OR` the side that
// lacks the fewest, then the one `chooseLicenses` takes. `null` when `allow` cannot satisfy it.
function missingTexts(tree, allow, held) {
  if (tree.id !== undefined) return allow.includes(tree.id) ? tree.id.split(' WITH ').filter((id) => !held.has(id)) : null;
  const parts = tree.parts.map((part) => missingTexts(part, allow, held));
  if (tree.op === 'AND') return parts.includes(null) ? null : [...new Set(parts.flat())];
  const usable = parts.filter((ids) => ids !== null);
  const fewest = Math.min(...usable.map((ids) => ids.length));
  const best = usable.filter((ids) => ids.length === fewest);
  return best.find((ids) => ids.join() === 'MIT') ?? best.find((ids) => ids.join() === 'Apache-2.0') ?? best[0] ?? null;
}

/** `--check`: every npm package that ships has an accepted licence. */
export function checkNpm(lock, denyToml) {
  const allow = denyAllow(denyToml);
  const packages = npmPackages(lock);
  const errors = [];
  for (const { name, version, license } of packages) {
    try {
      choose(name, version, license, allow);
    } catch (error) {
      errors.push(error.message);
    }
  }
  return { errors, count: packages.length };
}

const LICENCE_NAME = /^(licen[sc]e|copying|unlicense|notice|copyright)/i;
const NOT_TEXT = /\.(rs|[cm]?js|[jt]sx?|c|cc|cpp|h|hpp|py|sh|rb|go|java|json|toml|ya?ml|png|jpg|svg|map|css)$/i;

// A folder whose every file is a licence text.
const LICENCE_FOLDER = /^\.?licenses$/i;

/** Whether `file`, a path inside a package, is a licence text by its name or its folder. */
export function isLicenceFile(file) {
  const folders = file.split('/');
  const name = folders.pop();
  return !NOT_TEXT.test(name) && (LICENCE_NAME.test(name) || folders.some((folder) => LICENCE_FOLDER.test(folder)));
}

const BSD = /redistribution and use in source and binary forms/;
const ENDORSE = /may (not )?be used to endorse or promote/;
const ISC = /permission to use, copy, modify, and(\/or)? distribute this software for any purpose with or without fee is hereby granted/;
const GRANT = /permission is hereby granted, free of charge, to any person obtaining a copy of this software/;
const NOTICE_KEPT = /above copyright notices? and this permission notice/;

// What only the full text of a licence says, in lower case with white space folded.
const HELD = {
  '0BSD': (t) => ISC.test(t) && !/provided that the above copyright notice/.test(t),
  'Apache-2.0': (t) => t.includes('terms and conditions for use, reproduction, and distribution'),
  'BSD-2-Clause': (t) => BSD.test(t) && !ENDORSE.test(t),
  'BSD-3-Clause': (t) => BSD.test(t) && ENDORSE.test(t),
  'BSL-1.0': (t) => t.includes('to any person or organization obtaining a copy of the software and accompanying documentation'),
  'CC0-1.0': (t) => t.includes('affirmer hereby overtly, fully, permanently, irrevocably'),
  ISC: (t) => ISC.test(t) && /provided that the above copyright notice/.test(t),
  'LLVM-exception': (t) => t.includes('llvm exceptions to the apache 2.0 license'),
  MIT: (t) => /permission is hereby granted, free of charge/.test(t) && NOTICE_KEPT.test(t),
  'MIT-0': (t) => GRANT.test(t) && !NOTICE_KEPT.test(t),
  'MPL-2.0': (t) => t.includes('means each individual or legal entity that creates, contributes to'),
  'Unicode-3.0': (t) => t.includes('to any person obtaining a copy of data files and any associated documentation'),
  Unlicense: (t) => t.includes('this is free and unencumbered software released into the public domain'),
  Zlib: (t) => t.includes('altered source versions must be plainly marked as such'),
};

/** The ids of the licences whose text `text` holds. */
export function heldLicences(text) {
  const folded = text.replace(/\s+/g, ' ').toLowerCase();
  return Object.keys(HELD).filter((id) => HELD[id](folded));
}

export const normalizeText = (text) =>
  text
    .replace(/^﻿/, '')
    .replace(/\r\n?/g, '\n')
    .replace(/[ \t]+$/gm, '')
    .replace(/^\n+|\n+$/g, '');

/** A standard text, with `holders` on its copyright line where it has one to fill in. */
export function standardText(template, holders) {
  return template.replace(/^([ \t]*Copyright (?:\([cC]\) )?)<(?:year|yyyy)>.*$/m, (_, lead) => `${lead}${holders}`);
}

/**
 * The texts of one package. `files` are its licence files, `{ file, text }` with `file` relative to
 * the package. Where the files in its top folder and in its `licenses` folder do not hold the full
 * texts its licence asks for (a file that only points elsewhere holds none; a subfolder's covers
 * other code), it also gets the standard texts from `spdx(id)`, `undefined` when missing. A package
 * that names a licence file and no licence is covered by that file.
 */
export function licenceTexts({ name, version, license, authors }, files, { allow, spdx }) {
  if (license) choose(name, version, license, allow);
  const texts = files.map(({ file, text }) => ({ file, text: normalizeText(text) })).filter(({ text }) => text !== '');
  const own = texts.filter(({ file }) => !file.includes('/') || LICENCE_FOLDER.test(file.split('/')[0]));
  let standard;
  if (license) {
    standard = missingTexts(parseLicense(license), allow, new Set(own.flatMap(({ text }) => heldLicences(text))));
  } else if (own.some(({ file }) => !/^(notice|copyright)/i.test(file))) {
    standard = [];
  } else {
    throw new Error(`\`${name}\` ${version} has neither a licence text nor a licence name — replace the package`);
  }
  if (standard.length === 0) return { texts, standard };
  const holders = authors.length > 0 ? authors.join(', ') : `the ${name} authors`;
  for (const id of standard) {
    const template = spdx(id);
    if (template === undefined) {
      throw new Error(`\`${name}\` ${version} carries no licence text — add licenses/spdx/${id}.txt from the SPDX licence list (github.com/spdx/license-list-data, folder text)`);
    }
    texts.push({ file: `standard ${id} text`, text: standardText(normalizeText(template), holders) });
  }
  return { texts, standard };
}

/**
 * Of the toolchain's licence files (`<id>.txt`), those whose licence the standard library's
 * copyright page names; the others cover parts of the toolchain that are not shipped. An exception
 * counts only behind `WITH`.
 */
export function libraryLicenceFiles(files, page) {
  return files.filter((file) => {
    const id = file.replace(/\.txt$/, '').replaceAll('.', '\\.');
    const lead = id.endsWith('-exception') ? 'WITH ' : '';
    return new RegExp(`(?<![\\w.-])${lead}${id}(?![\\w+-]|\\.\\w)`).test(page);
  });
}

/** `cargo tree --prefix none -f '{p}'` as `name version` pairs, each once. */
export function treeCrates(output) {
  const crates = new Map();
  for (const [, name, version] of output.matchAll(/^(\S+) v(\S+)/gm)) crates.set(`${name} ${version}`, { name, version });
  return [...crates.values()];
}

/** A web address for a manifest's `repository`, `undefined` when it names none. */
export function repositoryUrl(repository) {
  const url = typeof repository === 'string' ? repository : repository?.url;
  if (!url) return undefined;
  const web = url
    .replace(/^git\+/, '')
    .replace(/^github:/, 'https://github.com/')
    .replace(/^(git|ssh):\/\/(git@)?/, 'https://')
    .replace(/^git@([^:]+):/, 'https://$1/')
    .replace(/\.git(?=$|#)/, '');
  return /^[\w.-]+\/[\w.-]+$/.test(web) ? `https://github.com/${web}` : web;
}

const ENTITIES = { lt: '<', gt: '>', amp: '&', quot: '"', apos: "'" };

/** The text of Rust's copyright page: `<pre>` blocks as they are, the markup around them removed. */
export function htmlToText(html) {
  const text = normalizeText(html)
    .replace(/<head>[\s\S]*?<\/head>|<!DOCTYPE[^>]*>/gi, '')
    .split(/<pre>([\s\S]*?)<\/pre>/)
    .map((part, index) => (index % 2 ? `\n${part}\n` : part.replace(/^[ \t]+/gm, '').replace(/<li>/g, '- ')))
    .join('')
    .replace(/<[^>]*>/g, '')
    .replace(/&(#x[0-9a-f]+|#\d+|\w+);/gi, (entity, name) => {
      if (name[0] !== '#') return ENTITIES[name] ?? entity;
      return String.fromCodePoint(Number(name[1] === 'x' ? `0x${name.slice(2)}` : name.slice(1)));
    });
  return normalizeText(text.replace(/[ \t]+$/gm, '').replace(/\n{3,}/g, '\n\n'));
}

// By UTF-16 code units, so that no computer's locale changes the order.
const compare = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
const byName = (a, b) => compare(a.name, b.name) || compare(a.version, b.version) || compare(a.source, b.source);
const RULE = '='.repeat(78);
const heading = (title) => `${RULE}\n${title}\n${RULE}`;

/**
 * The notices file. `npm` and `crates` are `{ name, version, license, source, texts, notes? }`; `std` is
 * `[{ title, text }]`, kept in the order given.
 */
export function render({ npm, crates, std }) {
  const groups = [
    ['npm packages', [...npm].sort(byName)],
    ['Rust crates', [...crates].sort(byName)],
  ];
  const index = groups.map(([title, packages]) =>
    [
      heading(`${title} (${packages.length})`),
      ...packages.flatMap((p) => [`${p.name} ${p.version}  |  ${p.license}  |  ${p.source}`, ...(p.notes ?? []).map((note) => `  ${note}`)]),
    ].join('\n'),
  );
  const users = new Map();
  for (const p of groups.flatMap(([, packages]) => packages)) {
    for (const { file, text } of [...p.texts].sort((a, b) => compare(a.file, b.file))) {
      const list = users.get(text) ?? [];
      list.push(`${p.name} ${p.version} (${file})`);
      users.set(text, list);
    }
  }
  return `${[
    'Licences of the software inside the Ludion editor',
    'The installed editor carries the packages listed below and the Rust standard\nlibrary. First comes the list, with the licence of each package and where its\nsource is; then the licence texts, each printed once with the packages using it.',
    ...index,
    heading('Rust standard library'),
    ...std.map(({ title, text }) => `--- ${title} ---\n\n${normalizeText(text)}`),
    heading('Licence texts of the packages'),
    ...[...users].map(([text, list]) => `${RULE}\nUsed by:\n${list.map((user) => `  ${user}`).join('\n')}\n\n${text}`),
  ].join('\n\n')}\n`;
}

// Compiled code a crate brings along, or sources that are compiled into it.
const NATIVE = /\.(c|cc|cpp|cxx|h|hh|hpp|hxx|inl|m|mm|s|asm|ispc|lib|a|dll|so|dylib|o|obj)$/i;

export const isNativeFile = (fileName) => NATIVE.test(fileName);

/**
 * The table of `licenses/third-party/index.json`: for crates with code that is not Rust,
 * `{ crate, version, what, file, from }` (a text beside the table, and where it came from) or
 * `{ crate, version, own }` (why the crate's own licence covers it). An entry may carry a `note`, printed
 * below the crate in the package list. `exists(file)` looks for a text.
 */
export function parseNativeTable(json, exists) {
  const where = 'licenses/third-party/index.json';
  let table;
  try {
    table = JSON.parse(json);
  } catch (error) {
    throw new Error(`${where} is not JSON (${error.message}) — repair it`);
  }
  if (!Array.isArray(table)) throw new Error(`${where} is not a list — repair it`);
  for (const entry of table) {
    const keys = entry.own === undefined ? ['crate', 'version', 'what', 'file', 'from'] : ['crate', 'version', 'own'];
    const missing = keys.filter((key) => typeof entry[key] !== 'string' || entry[key] === '');
    if (missing.length > 0) throw new Error(`${where}: the entry ${JSON.stringify(entry)} lacks ${missing.join(', ')}`);
    if (entry.note !== undefined && (typeof entry.note !== 'string' || entry.note === '')) {
      throw new Error(`${where}: the \`note\` of ${entry.crate} is not a sentence — write one, or remove it`);
    }
    if (entry.file !== undefined && !exists(entry.file)) {
      throw new Error(`${where}: there is no licenses/third-party/${entry.file} — add the text from ${entry.from}`);
    }
  }
  return table;
}

/**
 * Of the shipped `crates`, `{ name, version, native }` with `native` their files of compiled code:
 * what the table lacks (`errors`), and by `name version` the entries with a text (`texts`) and the
 * notes (`notes`).
 */
export function nativeEntries(crates, table) {
  const errors = [];
  const texts = new Map();
  const notes = new Map();
  for (const { name, version, native } of crates) {
    const named = table.filter((entry) => entry.crate === name);
    const entries = named.filter((entry) => entry.version === version);
    if (entries.length > 0) {
      texts.set(`${name} ${version}`, entries.filter((entry) => entry.own === undefined));
      notes.set(`${name} ${version}`, entries.flatMap((entry) => entry.note ?? []));
    } else if (named.length > 0) {
      errors.push(`\`${name}\` ships as ${version}, and licenses/third-party/index.json describes ${named.map((e) => e.version).join(', ')} — look at the new one and update the entry`);
    } else if (native.length > 0) {
      errors.push(`\`${name}\` ${version} carries code that is not Rust (${native.slice(0, 3).join(', ')}) — find out whose it is, and add it to licenses/third-party/index.json with its licence text, or with \`own\``);
    }
  }
  return { errors, texts, notes };
}
