// Pure helpers for commit.mjs's shared-checkout safety (which staged entries a commit owns, which
// are foreign, how many files `lore stage` reported) and for what a mirror commit may carry, which
// privacy-canary.mjs checks too. No I/O: scripts/commit-guards.test.mjs drives them with fixtures.

import { overlaps } from './mirror-lib.mjs';

// Every trailer in a mirror commit's message, a collapsed commit's `Also carries:` lines included.
export const TRAILER = /\[lore (\d+) \| ([0-9a-f]{64})\]/g;

// The only addresses this project's own mirror commits may carry: GitHub's private ones.
export const isNoreply = (email) => email.toLowerCase().endsWith('@users.noreply.github.com');

// `.`, `./` and the empty string all name the whole tree: `''`.
const norm = (p) => p.replaceAll('\\', '/').replace(/^\.(?:\/|$)/, '').replace(/\/+$/, '');

// The `Changes staged for commit:` block of `lore status`: `A path ` lines (a trailing space; a
// directory ends in `/`), up to the first line that is not one. A move is `V old -> new` and parses
// to `{ kind, path: new, from: old }` (` -> ` cannot occur in a Windows file name).
export function parseStagedSet(statusText) {
  const staged = [];
  let inBlock = false;
  for (const line of statusText.split(/\r?\n/)) {
    if (!inBlock) {
      inBlock = /^Changes staged for commit:\s*$/.test(line);
      continue;
    }
    const m = line.trimEnd().match(/^([A-Z]) (.+?)(?: -> (.+))?$/);
    if (!m) break;
    staged.push(m[3] === undefined ? { kind: m[1], path: m[2] } : { kind: m[1], path: m[3], from: m[2] });
  }
  return staged;
}

// A file is owned when it is a named path or lies under one; `.` names everything.
const fileOwned = (p, named) => {
  const a = norm(p);
  return named.some((q) => {
    const b = norm(q);
    return b === '' || a === b || a.startsWith(`${b}/`);
  });
};

// A staged directory entry is owned when it is a named path, lies under one, or is an ancestor of
// one (staging `n/q.txt` stages the new directory `n/` with it). A move is owned only when both of
// its ends are.
const endOwned = (p, named) => (p.endsWith('/') ? overlaps(p, named) : fileOwned(p, named));
const entryOwned = (e, named) => endOwned(e.path, named) && (e.from === undefined || endOwned(e.from, named));

// Staged entries this commit did not make. `named === null` is `--all`, which owns everything.
export function foreignStaged(staged, named) {
  return named === null ? [] : staged.filter((e) => !entryOwned(e, named));
}

// What to `lore unstage` to undo only this commit's staging: the named paths plus every staged
// directory entry that is an ancestor of one (unstaging the file alone leaves `A n/` behind).
export function ownUnstageTargets(staged, named) {
  if (named === null) return ['.'];
  const dirs = staged
    .filter((e) => e.path.endsWith('/'))
    .map((e) => norm(e.path))
    .filter((d) => named.some((q) => norm(q).startsWith(`${d}/`)));
  return [...new Set([...named, ...dirs])];
}

// How many files `lore stage` staged, or null for output this does not recognise — so the
// bulk-staging guard fails closed rather than reading an unknown shape as zero.
export function parseStagedCount(stageOutput) {
  if (/^No changes staged/m.test(stageOutput)) return 0;
  const m = stageOutput.match(/^Staging (?:\d+ directories \([^)]*\),\s+)?(\d+) files/m);
  return m ? Number(m[1]) : null;
}

// Where this workspace stands against the Lore server, from `lore --json status`: `in-sync`,
// `behind`, `ahead`, `diverged`, `unavailable`, or `unknown` for anything else, output without the
// record included.
export function parseSyncState(jsonText) {
  let data;
  for (const line of jsonText.split(/\r?\n/)) {
    if (!line.includes('"repositoryStatusRevision"')) continue;
    try {
      data = JSON.parse(line).data;
    } catch {
      return 'unknown';
    }
  }
  if (data?.remoteAvailable === 0) return 'unavailable';
  if (data?.remoteAvailable !== 1) return 'unknown';
  if (data.isLocalAhead) return data.isRemoteAhead ? 'diverged' : 'ahead';
  if (data.isRemoteAhead) return 'behind';
  return data.revisionLocal && data.revisionLocal === data.revisionRemote ? 'in-sync' : 'unknown';
}

// The `data` of every record named `tag` in `lore --json` output. The records are picked by name:
// error `log` and `complete` records can follow good ones.
export function loreRecords(jsonText, tag) {
  const records = [];
  for (const line of jsonText.split(/\r?\n/)) {
    if (!line.includes(`"${tag}"`)) continue;
    try {
      const record = JSON.parse(line);
      if (record.tagName === tag) records.push(record.data);
    } catch {
      // Not a record.
    }
  }
  return records;
}
