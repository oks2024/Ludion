// The scratch world of the commit wrapper's tests: a bare repository standing in for the public
// remote, workspaces holding copies of commit.mjs + privacy-canary.mjs (no token list, so the
// canary skips), and a Lore shim (LUDION_COMMIT_LORE_SHIM) backed by a JSON "server" file that
// emulates exactly the `lore` output shapes commit.mjs parses.

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

export const SCRIPTS = path.dirname(fileURLToPath(import.meta.url));
export const UNRELATED = 'wip-other-instance.txt';

// The fake Lore: a server JSON file (revision, signature, committed files as base64, a commit log)
// and per-workspace state in `.lore/state.json`.
const SHIM = `
import { createHash, randomBytes } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync, writeSync } from 'node:fs';
import path from 'node:path';

const serverFile = process.env.FAKE_LORE_SERVER;
const wsFile = path.join(process.cwd(), '.lore', 'state.json');
const load = (f) => JSON.parse(readFileSync(f, 'utf8'));
const save = (f, v) => writeFileSync(f, JSON.stringify(v, null, 1));
let server = load(serverFile);
let ws = load(wsFile);
// A call that changes nothing writes nothing: a run that polls must not undo a commit made meanwhile.
const loaded = [JSON.stringify(ws), JSON.stringify(server)];
const [verb, ...args] = process.argv.slice(2);
const sleep = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
// A slow commit holds its run mid-flight while another starts.
if (verb === 'commit' && server.commitDelayMs) { sleep(server.commitDelayMs); server = load(serverFile); ws = load(wsFile); }
const SKIP = new Set(['.git', '.lore', 'scripts']);
// Names .loreignore excludes by suffix (*.local): Lore never sees them.
const ignoreFile = path.join(process.cwd(), '.loreignore');
const ignoredSuffixes = (existsSync(ignoreFile) ? readFileSync(ignoreFile, 'utf8') : '').split('\\n').filter((l) => l.startsWith('*.')).map((l) => l.slice(1).trim());

function walk(rel, out) {
  const abs = path.join(process.cwd(), rel);
  if (!existsSync(abs)) return;
  if (statSync(abs).isDirectory()) {
    for (const e of readdirSync(abs)) if (!(rel === '' && SKIP.has(e))) walk(rel ? rel + '/' + e : e, out);
  } else if (!ignoredSuffixes.some((x) => rel.endsWith(x))) out.add(rel);
}

const sha = (base64) => createHash('sha256').update(Buffer.from(base64, 'base64')).digest('hex');
// The committed files of a revision. The current one is the workspace's, which a test may edit to
// stand for a commit made by hand.
const filesAt = (sig) => (sig === ws.sig ? ws.files : server.revisions?.[sig]?.files ?? server.files);
const record = (tagName, data) => JSON.stringify({ tagName, data }) + '\\n';
// The real client can follow good records with an error and a failed complete.
const NOISE = record('log', { level: 'error', message: 'authentication requires a configured auth endpoint' }) + record('complete', { status: 18 });
const targets = () => readFileSync(args[args.indexOf('--targets') + 1], 'utf8').split('\\n').filter(Boolean);

if (verb === '--json' && args[0] === 'file' && args[1] === 'hash') {
  let out = '';
  for (const f of targets()) {
    if (!existsSync(path.join(process.cwd(), f))) exit(1, out + record('complete', { status: 1 }));
    const bytes = readFileSync(path.join(process.cwd(), f));
    out += record('fileHash', { path: f, size: bytes.length, hash: sha(bytes.toString('base64')) });
  }
  if (server.cutHash) exit(0, half(out.split('\\n').filter(Boolean)).join('\\n'));
  exit(0, out + record('complete', { status: 0 }));
}
if (verb === '--json' && args[0] === 'file' && args[1] === 'info') {
  const files = filesAt(args[args.indexOf('--revision') + 1]);
  // Another order than asked for, and a path the revision does not hold is left out.
  // A test's failed answer: success, and not a record.
  // The flags that fail an answer leave the revision spare alone: what is asked of it before a commit.
  const spared = server.spare === args[args.indexOf('--revision') + 1];
  if ((server.failInfo && !spared) || server.failRevision === args[args.indexOf('--revision') + 1]) exit(0, record('complete', { status: 18 }));
  const out = targets().reverse().filter((f) => f in files).map((f) => record('fileInfo', { path: f, hash: sha(files[f]), isFile: true })).join('');
  if (server.cutInfo) exit(0, half(out.split('\\n').filter(Boolean)).join('\\n'));
  exit(0, out + record('complete', { status: 0 }));
}
if (verb === '--json' && args[0] === 'revision' && args[1] === 'info') {
  const sig = args[2];
  const r = server.revisions?.[sig];
  let out = record('revisionInfo', { revision: sig, revisionNumber: r?.rev ?? server.rev, parent: [r?.parent ?? '0'.repeat(64), '0'.repeat(64)] });
  out += record('metadata', { key: 'message', value: { tagName: 'string', data: r?.message ?? '' } });
  if (args.includes('--delta')) {
    out += record('revisionInfoDelta', { path: 'scripts', action: 'keep', flagFile: false });
    for (const d of r?.delta ?? []) out += record('revisionInfoDelta', { ...d, flagFile: !d.path.endsWith('/') });
  }
  // Cut before the files it changed.
  if (server.cutRevisionInfo) exit(0, out.split('\\n').filter((l) => l && !l.includes('"revisionInfoDelta"')).join('\\n'));
  exit(0, out + record('complete', { status: 0 }) + NOISE);
}

// To the descriptor and in full: a pipe is asynchronous on macOS, and process.exit would cut it.
function writeAll(text) {
  let rest = Buffer.from(text);
  while (rest.length) {
    try {
      rest = rest.subarray(writeSync(1, rest));
    } catch (err) {
      if (err.code !== 'EAGAIN') throw err;
    }
  }
}
// A test's answer cut short, the exit code still 0.
const half = (lines) => lines.slice(0, Math.floor(lines.length / 2));
function exit(code, text) { if (text) writeAll(text + '\\n'); if (JSON.stringify(ws) !== loaded[0]) save(wsFile, ws); if (JSON.stringify(server) !== loaded[1]) save(serverFile, server); process.exit(code); }

// The files under the named paths (none means the whole tree) whose disk bytes differ from the
// committed ones, with the lore change kind: M modified, A added, D deleted.
function changesUnder(targets) {
  const files = new Set();
  for (const t of targets.length ? targets : ['.']) {
    const rel = t === '.' ? '' : t;
    walk(rel, files);
    for (const known of Object.keys(ws.files)) if (!rel || known === rel || known.startsWith(rel + '/')) files.add(known);
  }
  const changes = [];
  for (const f of [...files].sort()) {
    if ((ws.silent ?? []).includes(f)) continue;
    const abs = path.join(process.cwd(), f);
    const now = existsSync(abs) ? readFileSync(abs).toString('base64') : null;
    if (now === (ws.files[f] ?? null)) continue;
    changes.push({ path: f, now, kind: now === null ? 'D' : f in ws.files ? 'M' : 'A' });
  }
  return changes;
}

// A deletion shows as one line for the topmost folder that is gone from disk.
function stagedEntry(f, c) {
  if (c !== null) return (f in ws.files ? 'M ' : 'A ') + f;
  const parts = f.split('/');
  for (let i = 1; i < parts.length; i++) {
    const dir = parts.slice(0, i).join('/');
    if (!existsSync(path.join(process.cwd(), dir))) return 'D ' + dir + '/';
  }
  return 'D ' + f;
}

// A staged file keeps the case its name has on disk.
function onDisk(rel) {
  let dir = process.cwd();
  return rel.split('/').map((part) => {
    const real = existsSync(dir) && statSync(dir).isDirectory() ? readdirSync(dir).find((e) => e.toLowerCase() === part.toLowerCase()) : null;
    dir = path.join(dir, real ?? part);
    return real ?? part;
  }).join('/');
}
function commit(message) {
  if (server.failCommit) exit(1, 'commit failed: injected');
  if (!Object.keys(ws.staged).length) exit(1, 'Nothing staged for commit');
  if (server.mutateBeforeCommit) writeFileSync(server.mutateBeforeCommit.file, server.mutateBeforeCommit.content);
  // Lore takes a file's bytes at commit, not at stage.
  for (const [f, c] of Object.entries(ws.staged)) {
    if (c === null) continue;
    const abs = path.join(process.cwd(), f);
    if (!existsSync(abs)) exit(255, 'commit failed: staged file is missing: ' + f);
    ws.staged[f] = readFileSync(abs).toString('base64');
  }
  if (server.mutateOnCommit) writeFileSync(server.mutateOnCommit.file, server.mutateOnCommit.content);
  const rev = ws.rev + 1;
  const sig = createHash('sha256').update(rev + message + randomBytes(8).toString('hex')).digest('hex');
  const delta = Object.entries(ws.staged).map(([f, c]) => ({ path: f, action: c === null ? 'delete' : f in ws.files ? 'keep' : 'add' }));
  const parent = ws.sig;
  // The workspace's files are the parent's, even after a test's commit by hand.
  server.revisions ??= {};
  server.revisions[parent] = { ...server.revisions[parent], files: { ...ws.files } };
  const changes = { ...ws.staged };
  for (const f of ws.silent ?? []) { delete ws.files[f]; changes[f] = null; }
  ws.silent = [];
  for (const [f, c] of Object.entries(ws.staged)) { if (c === null) delete ws.files[f]; else ws.files[f] = c; }
  (server.revisions ??= {})[sig] = { rev, parent, message, files: { ...ws.files }, delta };
  ws.unpushed.push({ rev, sig, message, changes });
  ws.staged = {}; ws.rev = rev; ws.sig = sig;
  return 'Revision : ' + rev + (server.noSignature ? '' : '\\nSignature : ' + sig);
}

if (verb === '--json' && args[0] === 'status') {
  const ahead = ws.unpushed.length > 0;
  const behind = ahead ? server.rev >= ws.unpushed[0].rev : server.rev > ws.rev;
  const data = server.offline
    ? { revisionLocal: ws.sig, revisionRemote: '0'.repeat(64), isLocalAhead: 0, isRemoteAhead: 0, remoteAvailable: 0 }
    : { revisionLocal: ws.sig, revisionRemote: server.sig, isLocalAhead: Number(ahead), isRemoteAhead: Number(behind), remoteAvailable: 1, ...server.statusData };
  exit(0, JSON.stringify({ tagName: 'repositoryStatusRevision', data }) + '\\n' + JSON.stringify({ tagName: 'complete', data: { status: 0 } }));
}
if (verb === 'status') {
  if (args.includes('--scan')) {
    ws.scanCalls = (ws.scanCalls ?? 0) + 1;
    // A scan turns a staged move into an addition: the old name is listed nowhere afterwards, and
    // the commit drops it all the same.
    for (const [from, to] of server.moves ?? []) {
      if (!(server.scanRewrites && to in ws.staged && from in ws.staged)) continue;
      delete ws.staged[from];
      (ws.silent ??= []).push(from);
    }
    if (server.scanRewrites) server.moves = [];
  }
  let out = 'Repository ' + '0'.repeat(32) + '\\nOn branch main revision ' + ws.rev + ' -> ' + ws.sig + '\\nRemote revision ' + server.rev + ' -> ' + server.sig + '\\n';
  if (ws.pendingMerge) out += 'Pending merge, incoming revision ' + server.rev + ' -> ' + server.sig + '\\n';
  const moves = (server.moves ?? []).filter(([, to]) => to in ws.staged);
  const moved = new Set(moves.flat());
  const entries = Object.entries(ws.staged).filter(([f]) => !moved.has(f)).map(([f, c]) => stagedEntry(f, c));
  const stagedLines = [...new Set(entries)].map((e) => e + ' \\n');
  stagedLines.push(...moves.map(([from, to]) => 'V ' + from + ' -> ' + to + ' \\n'));
  if (stagedLines.length) stagedLines.push(...(server.stagedDirs ?? []).map((d) => 'A ' + d + ' \\n'));
  if (stagedLines.length) out += 'Changes staged for commit:\\n' + stagedLines.join('');
  out += 'Local branch in sync with remote\\n';
  // What is staged as it stands on disk is not listed a second time.
  const changes = changesUnder(args.filter((a) => a !== '--scan' && a !== '-P')).filter((c) => ws.staged[c.path] !== c.now);
  if (changes.length) {
    out += 'Changes not staged for commit:\\n' + changes.map((c) => c.kind + ' ' + c.path + '\\n').join('');
    out += 'Tracked changes: ' + changes.length + ' modified\\n';
  }
  exit(0, out);
}
if (verb === 'stage' && args[0] === 'move') {
  const [, from, to] = args;
  mkdirSync(path.dirname(path.join(process.cwd(), to)), { recursive: true });
  renameSync(path.join(process.cwd(), from), path.join(process.cwd(), to));
  ws.staged[from] = null;
  ws.staged[to] = readFileSync(path.join(process.cwd(), to)).toString('base64');
  (server.moves ??= []).push([from, to]);
  server.scanRewrites = true;
  exit(0);
}
if (verb === 'stage') {
  if (server.failStage) exit(255, server.failStage);
  const changes = changesUnder(args.filter((a) => a !== '--scan').map((a) => (a === '.' ? a : onDisk(a))));
  for (const c of changes) ws.staged[c.path] = c.now;
  // Another clone pushes between this run's staging and its commit.
  if (server.moveAfterStage) {
    const { file, content } = server.moveAfterStage;
    delete server.moveAfterStage;
    server.rev += 1;
    server.sig = createHash('sha256').update('moved' + server.rev).digest('hex');
    server.files[file] = Buffer.from(content).toString('base64');
    server.log.push({ rev: server.rev, sig: server.sig, message: 'moved', paths: [file] });
    (server.revisions ??= {})[server.sig] = { rev: server.rev, message: 'moved', files: { ...server.files }, delta: [] };
  }
  const count = (k) => changes.filter((c) => c.kind === k).length;
  exit(0, server.stageSummary ?? 'Staging file system changes\\nStaging ' + changes.length + ' files (' + count('M') + ' modified, ' + count('A') + ' added, ' + count('D') + ' deleted, 0 moved)\\nStaged repository state ' + '0'.repeat(64));
}
if (verb === 'repository' || (verb === '--json' && args[0] === 'repository')) {
  if ((server.failDump && !(server.spare && args.includes(server.spare))) || (server.failRevision && args.includes(server.failRevision))) exit(1, 'repository dump failed');
  const at = args.indexOf('--revision');
  if (at >= 0 && /^0+$/.test(args[at + 1])) exit(1, '[Error] revision not found: ' + args[at + 1]);
  const files = Object.keys(at < 0 ? ws.files : filesAt(args[at + 1]));
  // Only the current revision's answer is cut, so that it reads as files gone.
  const cut = (lines) => (server.cutDump && args[at + 1] === ws.sig && ws.sig !== server.spare ? half(lines) : lines);
  if (verb !== '--json') exit(0, cut(files.map((f) => f + ' id 1 parent 0 addr 0')).join('\\n'));
  const node = (name, typeData) => record('repositoryStateDumpNode', { name, flags: 1, typeData }).trim();
  const folders = [...new Set(files.filter((f) => f.includes('/')).map((f) => f.slice(0, f.lastIndexOf('/') + 1)))];
  const nodes = [...folders.map((d) => node(d, 'child 0')), ...files.map((f) => node(f, 'addr 0'))];
  const lines = [record('repositoryDumpBegin', {}).trim(), ...nodes, record('repositoryDumpEnd', { unused: 0 }).trim(), record('complete', { status: 0 }).trim()];
  exit(0, cut(lines).join('\\n'));
}
if (verb === 'unstage') {
  // A lore commit that outlived its killed run lands here.
  if (server.orphanOnUnstage) {
    const message = server.orphanOnUnstage;
    delete server.orphanOnUnstage;
    commit(message);
  }
  (ws.unstageCalls ??= []).push(...args);
  for (const f of Object.keys(ws.staged)) if (args.some((a) => a === '.' || f === a || f.startsWith(a + '/'))) delete ws.staged[f];
  exit(0);
}
if (verb === 'commit') exit(0, commit(args[0]));
if (verb === 'push') {
  if (server.failPush || server.offline) exit(1, 'push failed: server unreachable');
  if (!ws.unpushed.length) exit(0);
  if (ws.unpushed[0].rev !== server.rev + 1) exit(1, 'push failed: diverged');
  for (const c of ws.unpushed) {
    for (const [f, v] of Object.entries(c.changes)) { if (v === null) delete server.files[f]; else server.files[f] = v; }
    server.rev = c.rev; server.sig = c.sig;
    server.log.push({ rev: c.rev, sig: c.sig, message: c.message, paths: Object.keys(c.changes) });
  }
  ws.unpushed = [];
  exit(0, 'Pushed');
}
if (verb === 'sync') {
  ws.syncCalls = (ws.syncCalls ?? 0) + 1;
  if (server.failSync) exit(1, server.failSync);
  // A branch that is only ahead of the server keeps its unpushed revisions.
  if (ws.unpushed.length && ws.unpushed[0].rev === server.rev + 1) exit(0, 'Already up to date');
  for (const f of new Set([...Object.keys(server.files), ...Object.keys(ws.files)])) {
    const abs = path.join(process.cwd(), f);
    const disk = existsSync(abs) ? readFileSync(abs).toString('base64') : null;
    if (disk !== (ws.files[f] ?? null)) continue; // a local edit is forwarded, not overwritten
    if (f in server.files) { mkdirSync(path.dirname(abs), { recursive: true }); writeFileSync(abs, Buffer.from(server.files[f], 'base64')); }
    else rmSync(abs, { force: true });
  }
  ws.files = { ...server.files }; ws.rev = server.rev; ws.sig = server.sig;
  exit(0, 'Synced to revision ' + server.rev);
}
exit(2, 'fake lore: unknown verb ' + verb);
`;

export const gitEnv = () => {
  const env = { ...process.env };
  for (const k of Object.keys(env)) if (k.startsWith('GIT_')) delete env[k];
  env.LUDION_COMMIT_ORPHAN_WAIT_MS = '0';
  return env;
};

export function git(cwd, args, input) {
  const r = spawnSync('git', args, { cwd, input, encoding: 'utf8', env: gitEnv() });
  assert.equal(r.status, 0, `git ${args.join(' ')} failed in ${cwd}:\n${r.stdout}${r.stderr}`);
  return r.stdout.trim();
}

export const hex = (c) => c.repeat(64);

export const noreply = (name) => `${name}@users.noreply.github.com`;

export function configure(dir, name, email = noreply(name)) {
  for (const [k, v] of [['user.name', name], ['user.email', email], ['commit.gpgsign', 'false'], ['core.autocrlf', 'false']]) {
    git(dir, ['config', k, v]);
  }
}

// A world: the bare remote seeded with a fresh-root mirror commit, and the Lore server at rev 1.
export function makeWorld(t, { remote = true } = {}) {
  const root = mkdtempSync(path.join(os.tmpdir(), 'ludion-commit-test-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const shim = path.join(root, 'lore-shim.mjs');
  writeFileSync(shim, SHIM);
  const serverFile = path.join(root, 'server.json');
  const seedFiles = { 'README.md': 'Ludion test world\n', '.gitignore': '.lore/\n' };
  const server = { rev: 1, sig: hex('1'), files: {}, log: [], failPush: false };
  for (const [f, c] of Object.entries(seedFiles)) server.files[f] = Buffer.from(c).toString('base64');
  server.revisions = { [hex('1')]: { rev: 1, message: 'seed', files: { ...server.files }, delta: [] } };
  writeFileSync(serverFile, JSON.stringify(server));
  const bare = path.join(root, 'origin.git');
  if (remote) {
    git(root, ['init', '-q', '--bare', '-b', 'main', bare]);
    const seed = path.join(root, 'seed');
    git(root, ['init', '-q', '-b', 'main', seed]);
    configure(seed, 'seed');
    for (const [f, c] of Object.entries(seedFiles)) writeFileSync(path.join(seed, f), c);
    git(seed, ['add', '-A']);
    git(seed, ['commit', '-q', '-m', `Initial public import\n\n[lore 1 | ${hex('1')}]`]);
    git(seed, ['push', '-q', bare, 'HEAD:main']);
  }
  const world = {
    root,
    bare,
    server: () => JSON.parse(readFileSync(serverFile, 'utf8')),
    setServer: (patch) => writeFileSync(serverFile, JSON.stringify({ ...world.server(), ...patch })),
    workspace(name, { init } = {}) {
      const dir = path.join(root, name);
      if (init) {
        git(root, ['init', '-q', '-b', init, dir]);
        for (const [f, c] of Object.entries(seedFiles)) writeFileSync(path.join(dir, f), c);
      } else {
        git(root, ['clone', '-q', '-c', 'core.autocrlf=false', bare, dir]);
      }
      configure(dir, name);
      mkdirSync(path.join(dir, 'scripts'));
      for (const s of ['commit.mjs', 'commit-lib.mjs', 'check-lock.mjs', 'mirror-lib.mjs', 'privacy-canary.mjs', 'atomic-write.mjs']) copyFileSync(path.join(SCRIPTS, s), path.join(dir, 'scripts', s));
      mkdirSync(path.join(dir, '.lore'));
      const s = world.server();
      writeFileSync(path.join(dir, '.lore', 'state.json'), JSON.stringify({ rev: s.rev, sig: s.sig, files: s.files, staged: {}, unpushed: [] }));
      return {
        dir,
        write: (f, c) => {
          mkdirSync(path.dirname(path.join(dir, f)), { recursive: true });
          writeFileSync(path.join(dir, f), c);
        },
        read: (f) => readFileSync(path.join(dir, f)),
        lore: () => JSON.parse(readFileSync(path.join(dir, '.lore', 'state.json'), 'utf8')),
        setLore: (patch) => {
          const file = path.join(dir, '.lore', 'state.json');
          writeFileSync(file, JSON.stringify({ ...JSON.parse(readFileSync(file, 'utf8')), ...patch }));
        },
        git: (...args) => git(dir, args),
        script: (name, ...args) => {
          copyFileSync(path.join(SCRIPTS, name), path.join(dir, 'scripts', name));
          const r = spawnSync(process.execPath, [path.join(dir, 'scripts', name), ...args], {
            cwd: dir,
            encoding: 'utf8',
            env: { ...gitEnv(), LUDION_COMMIT_LORE_SHIM: shim, FAKE_LORE_SERVER: serverFile },
          });
          return { code: r.status, out: `${r.stdout}${r.stderr}` };
        },
        // `lore sync`, as a person runs it between two commits.
        sync: () => {
          const r = spawnSync(process.execPath, [shim, 'sync'], { cwd: dir, encoding: 'utf8', env: { ...gitEnv(), FAKE_LORE_SERVER: serverFile } });
          assert.equal(r.status, 0, r.stdout + r.stderr);
        },
        // The stand-in `lore`, as a person or a left-over process runs it.
        loreRun: (...args) => {
          const r = spawnSync(process.execPath, [shim, ...args], { cwd: dir, encoding: 'utf8', env: { ...gitEnv(), FAKE_LORE_SERVER: serverFile } });
          assert.equal(r.status, 0, r.stdout + r.stderr);
        },
        // A commit that runs beside the test: `done` settles with its exit code and output.
        start(args, env = {}) {
          const child = spawn(process.execPath, [path.join(dir, 'scripts', 'commit.mjs'), ...args], {
            cwd: dir,
            env: { ...gitEnv(), LUDION_COMMIT_LORE_SHIM: shim, FAKE_LORE_SERVER: serverFile, ...env },
          });
          let out = '';
          child.stdout.on('data', (d) => (out += d));
          child.stderr.on('data', (d) => (out += d));
          const done = new Promise((resolve) => child.on('close', (code) => resolve({ code, out })));
          return { child, done, out: () => out };
        },
        commit(...args) {
          const r = spawnSync(process.execPath, [path.join(dir, 'scripts', 'commit.mjs'), ...args], {
            cwd: dir,
            encoding: 'utf8',
            env: { ...gitEnv(), LUDION_COMMIT_LORE_SHIM: shim, FAKE_LORE_SERVER: serverFile },
          });
          return { code: r.status, out: `${r.stdout}${r.stderr}` };
        },
      };
    },
    remote: (...args) => git(bare, args),
  };
  return world;
}

export const expectCode = (r, code) => assert.equal(r.code, code, `expected exit ${code}, got ${r.code}:\n${r.out}`);

// origin/main is one chain with no merges, and its tip is a mirror commit. `contributions` names
// the trailer-less commits allowed in it; every other commit carries a trailer.
export function assertLinearMirror(world, contributions = []) {
  const lines = world.remote('log', '--format=%H %P', 'main').split('\n');
  for (let i = 0; i < lines.length; i++) {
    const [, ...parents] = lines[i].split(' ');
    assert.equal(parents.length, i === lines.length - 1 ? 0 : 1, `merge or extra root in origin/main:\n${lines.join('\n')}`);
    if (parents.length) assert.equal(parents[0], lines[i + 1].split(' ')[0]);
  }
  for (const line of lines) {
    const sha = line.split(' ')[0];
    if (contributions.includes(sha)) continue;
    assert.match(world.remote('log', '-1', '--format=%B', sha), /\[lore \d+ \| [0-9a-f]{64}\]/, `mirror commit ${sha} without a trailer`);
  }
  return lines.length;
}

export const remoteFile = (world, f) => world.remote('show', `main:${f}`);

export function assertNeverPublished(world, file) {
  const everyPath = world.remote('log', '--all', '--name-only', '--format=');
  assert.ok(!everyPath.split('\n').includes(file), `${file} reached the remote`);
}

// A third clone merges a PR on the remote without a trailer.
export function pushContribution(world, file, content, subject = `Merge pull request #1: add ${file}`) {
  const dir = path.join(world.root, `contributor-${file}`);
  git(world.root, ['clone', '-q', '-c', 'core.autocrlf=false', world.bare, dir]);
  // A contributor's address is their own business: only this project's identity is checked.
  configure(dir, 'contributor', 'contributor@example.test');
  writeFileSync(path.join(dir, file), content);
  git(dir, ['add', file]);
  git(dir, ['commit', '-q', '-m', subject]);
  git(dir, ['push', '-q', 'origin', 'HEAD:main']);
  return git(dir, ['rev-parse', 'HEAD']);
}

// A world where `ci/private` is tracked by git but declared private: a normal commit must never
// publish its edits, whether it names the file, a parent directory, `.` or `--all`.
export function trackedPrivateWorld(t) {
  const w = makeWorld(t, { remote: false });
  const a = w.workspace('a', { init: 'master' });
  a.write('ci/scripts/a.sh', 'one\n');
  a.write('ci/private/n.md', 'orig\n');
  expectCode(a.commit('add ci', 'ci'), 0);
  a.write('.gitignore', '.lore/\n/ci/private/\n');
  expectCode(a.commit('declare private', '.gitignore'), 0);
  assert.ok(a.git('ls-files').split('\n').includes('ci/private/n.md'));
  return { w, a };
}
export const loreHolds = (w, f, text) => Buffer.from(w.server().files[f], 'base64').toString() === text;

export const FOREIGN = 'someone@host.example.test';
export const CONFIG_LINE = /git config user\.email "<id>\+<login>@users\.noreply\.github\.com"/;

// Every file of the mirror holds what the Lore server holds.
export function assertMirrorIsLore(w) {
  const { files } = w.server();
  for (const f of w.remote('ls-tree', '-r', '--name-only', 'main').split('\n')) {
    assert.ok(f in files, `${f} is mirrored but Lore does not hold it`);
    assert.equal(remoteFile(w, f), Buffer.from(files[f], 'base64').toString().trim(), f);
  }
}
export const times = (w, title) => w.remote('log', '--format=%B', 'main').split('\n').filter((l) => l === title).length;
export const pending = (a) => a.git('for-each-ref', 'refs/ludion');
export const published = (w) => w.remote('ls-tree', '-r', '--name-only', 'main').split('\n');
export const breakOrigin = (w, a) => a.git('remote', 'set-url', 'origin', path.join(w.root, 'missing.git'));
export const mendOrigin = (w, a) => a.git('remote', 'set-url', 'origin', w.bare);
export const byHand = (a, files) => {
  const held = { ...a.lore().files };
  for (const [f, c] of Object.entries(files)) {
    a.write(f, c);
    held[f] = Buffer.from(c).toString('base64');
  }
  a.setLore({ files: held });
};

export async function killed(a, point, ...args) {
  const r = await a.start(args, { LUDION_COMMIT_KILL_AT: point }).done;
  assert.notEqual(r.code, 0, `not killed at ${point}:\n${r.out}`);
}

export const until = async (what, predicate) => {
  for (const end = Date.now() + 60_000; !predicate(); await new Promise((r) => setTimeout(r, 25))) {
    assert.ok(Date.now() < end, `timed out waiting for ${what}`);
  }
};
