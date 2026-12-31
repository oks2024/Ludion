// Two prunes of a cargo target folder, both under cargo's own lock: the loose objects of `deps` (below)
// and old incremental caches (`pruneIncremental`; rules in dev-docs/test-box-failures.md). check.mjs
// removes the incremental ones unless `LUDION_INCREMENTAL_PRUNE=off`; by hand they are only listed
// without `--remove`: node scripts/deps-prune.mjs --incremental <target> [--list | --remove]
//
// The deps prune removes the loose `.o` objects that macOS's unpacked split-debuginfo leaves in `target/<profile>/deps`.
// Cargo never collects them, and every entry slows each process's Metal device lookup by ~2 ms per 1000
// (dev-docs/test-box-failures.md). Only a directory past the threshold is touched.
//
// Each rustc run names its objects with a new suffix, and incremental rustc hard-links a reused codegen
// unit's object under the new name, so many names share one inode and no timestamp tells live from dead.
// The exact record of what a binary reads is its OSO stab entries (`nm -ap`): an object no OSO entry in
// any executable or dylib names is dead, and deleting it costs no backtrace line numbers.
//
// A build in flight would write objects the OSO scan has not seen, so the prune runs holding cargo's own
// lock on the artifact directory (`target/<profile>/.cargo-lock`): no cargo build can run rustc meanwhile.
// Node can lock no file, so a child holds it (perl's flock; on Windows PowerShell's `FileStream.Lock`) and
// lets go when its stdin closes, even if this process dies.
//
// Never throws: a file that vanishes or refuses deletion mid-walk is skipped.
import { closeSync, existsSync, lstatSync, openSync, readdirSync, realpathSync, renameSync, rmdirSync, unlinkSync } from 'node:fs';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';

const OSO = ' OSO ';
function entries(dir) {
  try {
    return readdirSync(dir);
  } catch {
    return null;
  }
}

/** The basename of the loose object an `nm -ap` OSO line names, or `null` (archive member, other line). */
export function parseOsoLine(line) {
  const at = line.indexOf(OSO);
  if (at < 0) return null;
  const target = line.slice(at + OSO.length).trimEnd();
  if (target.includes('(')) return null;
  return path.basename(target) || null;
}

/** Whether `name` is an executable (`<crate>-<16 hex>`) or a dylib: the files whose OSO entries count. */
export function isLinkedOutput(name) {
  return /-[0-9a-f]{16}$/.test(name) || name.endsWith('.dylib');
}

/** The `<crate>-<hash>.` prefix the objects of linked output `name` carry. */
export function ownerPrefix(name) {
  return `${name.replace(/^lib/, '').replace(/\.dylib$/, '')}.`;
}

function scan(file, referenced) {
  return new Promise((resolve) => {
    let child;
    try {
      child = spawn('nm', ['-ap', file], { stdio: ['ignore', 'pipe', 'ignore'] });
    } catch {
      resolve(false);
      return;
    }
    let done = false;
    const finish = (ok) => {
      if (!done) {
        done = true;
        resolve(ok);
      }
    };
    createInterface({ input: child.stdout }).on('line', (line) => {
      const object = parseOsoLine(line);
      if (object) referenced.add(object);
    });
    child.on('error', () => finish(false));
    child.on('close', (code) => finish(code === 0));
  });
}

/**
 * Collects the objects named by an OSO entry in any of `names` (files of `dir`). `unreadable` holds the
 * owner prefixes of outputs `nm` could not read: their objects must be kept.
 */
export async function referencedObjects(dir, names, { concurrency = 6 } = {}) {
  const referenced = new Set();
  const unreadable = [];
  let next = 0;
  const worker = async () => {
    while (next < names.length) {
      const name = names[next++];
      if (!(await scan(path.join(dir, name), referenced))) unreadable.push(ownerPrefix(name));
    }
  };
  await Promise.all(Array.from({ length: Math.min(concurrency, names.length) }, worker));
  return { referenced, unreadable };
}

// Both children take the path and the wait from the environment, so no path is ever read as code. They
// say `locked`, `busy` or `cannot <why>`; while holding, `held` to every line read and `lost` when
// ending for any reason but a closed stdin.
const PERL_LOCK = `use Fcntl qw(:flock); $| = 1;
open(my $f, '+<', $ENV{LUDION_LOCK_PATH}) or do { print "cannot $!\\n"; exit };
my $end = time + int(($ENV{LUDION_LOCK_WAIT_MS} + 999) / 1000);
until (flock($f, LOCK_EX | LOCK_NB)) {
  unless ($!{EWOULDBLOCK} || $!{EAGAIN}) { print "cannot $!\\n"; exit }
  if (time >= $end) { print "busy\\n"; exit }
  select(undef, undef, undef, 0.25);
}
$SIG{TERM} = $SIG{INT} = $SIG{HUP} = sub { print "lost\\n"; exit 1 };
print "locked\\n";
while (<STDIN>) { print "held\\n" }`;

// The whole range, which is what cargo's `LockFileEx` covers.
const POWERSHELL_LOCK = `$ErrorActionPreference = 'Stop'
try {
  $f = [System.IO.File]::Open($env:LUDION_LOCK_PATH, [System.IO.FileMode]::Open, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]'ReadWrite, Delete')
  $end = [DateTime]::UtcNow.AddMilliseconds([double]$env:LUDION_LOCK_WAIT_MS)
  while ($true) {
    try { $f.Lock(0, [long]::MaxValue); break }
    catch [System.IO.IOException] {
      if ([DateTime]::UtcNow -ge $end) { [Console]::Out.WriteLine('busy'); exit 0 }
      Start-Sleep -Milliseconds 250
    }
  }
} catch { [Console]::Out.WriteLine('cannot ' + $_.Exception.Message); exit 0 }
$asked = $false
try {
  [Console]::Out.WriteLine('locked')
  while ($null -ne [Console]::In.ReadLine()) { [Console]::Out.WriteLine('held') }
  $asked = $true
} finally {
  if (-not $asked) { [Console]::Out.WriteLine('lost') }
}`;

const WINDOWS = process.platform === 'win32';
const LOCK_PROGRAM = WINDOWS ? path.join(process.env.SystemRoot ?? 'C:/Windows', 'System32', 'WindowsPowerShell', 'v1.0', 'powershell.exe') : '/usr/bin/perl';
const LOCK_ARGS = WINDOWS ? ['-NoProfile', '-NonInteractive', '-Command', POWERSHELL_LOCK] : ['-e', PERL_LOCK];

/**
 * Takes cargo's exclusive lock on the existing file `lockPath`, waiting up to `waitMs`. Resolves to
 * `{ status: 'held', pid, held(), release() }`, `{ status: 'busy' }` or `{ status: 'cannot', reason }`.
 * `held()` asks the child and is `false` once the lock is lost.
 */
export function holdCargoLock(lockPath, waitMs, { program = LOCK_PROGRAM } = {}) {
  return new Promise((resolve) => {
    const env = { ...process.env, LUDION_LOCK_PATH: path.resolve(lockPath), LUDION_LOCK_WAIT_MS: String(Math.ceil(waitMs)) };
    let child;
    try {
      child = spawn(program, LOCK_ARGS, { env, stdio: ['pipe', 'pipe', 'pipe'] });
    } catch (error) {
      resolve({ status: 'cannot', reason: error.message });
      return;
    }
    let lost = false;
    let failure = '';
    let waiter = null;
    const answer = (line) => {
      const waiting = waiter;
      waiter = null;
      waiting?.(line);
    };
    const next = (ms) =>
      new Promise((r) => {
        const timer = setTimeout(() => answer(null), ms);
        waiter = (line) => {
          clearTimeout(timer);
          r(line);
        };
      });
    const closed = new Promise((r) => child.on('close', r));
    closed.then(() => {
      lost = true;
      answer(null);
    });
    child.on('error', (error) => (failure = error.message));
    child.stdin.on('error', () => {});
    child.stderr.on('data', (data) => (failure ||= String(data).trim().split('\n')[0]));
    createInterface({ input: child.stdout }).on('line', (line) => {
      if (line === 'lost') lost = true;
      answer(line);
    });
    const held = async () => {
      if (lost || child.exitCode !== null || child.signalCode !== null) return false;
      const reply = next(30_000);
      child.stdin.write('ping\n');
      return (await reply) === 'held' && !lost;
    };
    const release = async () => {
      lost = true;
      child.stdin.end();
      const timer = setTimeout(() => child.kill(), 10_000);
      await closed;
      clearTimeout(timer);
    };
    next(waitMs + 60_000).then((line) => {
      if (line === 'locked') {
        resolve({ status: 'held', pid: child.pid, held, release });
        return;
      }
      child.kill();
      if (line === 'busy') resolve({ status: 'busy' });
      else resolve({ status: 'cannot', reason: (line?.startsWith('cannot ') && line.slice(7)) || failure || 'the lock program gave no answer' });
    });
  });
}

/**
 * The cargo locks of one run: `acquire(lockPath)` answers as `holdCargoLock` and keeps what it holds
 * until `releaseAll()`. All waits together stay within `waitMs`.
 */
export function cargoLocks(waitMs, options) {
  const holds = new Map();
  let waited = 0;
  return {
    get waitedMs() {
      return waited;
    },
    get remainingMs() {
      return Math.max(0, waitMs - waited);
    },
    async acquire(lockPath) {
      const key = path.resolve(lockPath);
      const have = holds.get(key);
      if (have && (await have.held())) return have;
      const start = Date.now();
      const hold = await holdCargoLock(key, this.remainingMs, options);
      waited += Date.now() - start;
      if (hold.status === 'held') holds.set(key, hold);
      return hold;
    },
    async releaseAll() {
      for (const hold of holds.values()) await hold.release();
      holds.clear();
    },
  };
}

function liveLinkedOutputs(dir, names) {
  return names.filter((name) => {
    if (!isLinkedOutput(name)) return false;
    try {
      return lstatSync(path.join(dir, name)).isFile();
    } catch {
      return false;
    }
  });
}

/**
 * Returns `{ before, removed, after, busy }` entry counts for `dir` (`null` when it cannot be listed).
 * `busy` means cargo's lock was not had within `lockWaitMs` and nothing was removed; `cannot` then says
 * why when no wait would have helped. `locks` (`cargoLocks`) shares a lock and its wait with a caller.
 */
export async function pruneDeps(dir, { threshold, lockWaitMs = 120000, locks }) {
  const first = entries(dir);
  if (!first) return null;
  const before = first.length;
  if (before <= threshold) return { before, removed: 0, after: before, busy: false };
  const lockPath = path.join(path.dirname(dir), '.cargo-lock');
  try {
    closeSync(openSync(lockPath, 'a'));
  } catch {
    // the lock then says why it cannot be taken
  }
  const own = locks ? null : cargoLocks(lockWaitMs);
  const hold = await (locks ?? own).acquire(lockPath);
  if (hold.status !== 'held') return { before, removed: 0, after: before, busy: true, ...(hold.status === 'cannot' && { cannot: hold.reason }) };
  let removed = 0;
  try {
    const names = entries(dir) ?? [];
    const { referenced, unreadable } = await referencedObjects(dir, liveLinkedOutputs(dir, names));
    for (const name of names) {
      if (!name.endsWith('.o') || referenced.has(name) || unreadable.some((p) => name.startsWith(p))) continue;
      const file = path.join(dir, name);
      try {
        if (!lstatSync(file).isFile()) continue;
        unlinkSync(file);
        removed += 1;
      } catch {
        // vanished or undeletable: skipped
      }
    }
  } catch {
    // a scan failure leaves the directory as it was
  } finally {
    await own?.releaseAll();
  }
  return { before, removed, after: entries(dir)?.length ?? before - removed, busy: false };
}

// ── incremental folders ──

const GIB = 2 ** 30;
const DAY_MS = 86_400_000;
const OLD_MS = 3 * DAY_MS;
const RECENT_MS = 10 * 60_000;
// `<crate>-<stable crate id in base 36>`, as rustc names them.
const FOLDER = /^([A-Za-z0-9_]+)-[0-9a-z]{13}$/;
const LEFTOVER = /^\.pruned-\d+-[A-Za-z0-9_]+-[0-9a-z]{13}$/;

const samePath = (a, b) => path.relative(a, b) === '';

/** A directory that is itself no link or junction, and lies where its name says. */
function isRealDir(dir) {
  try {
    const stat = lstatSync(dir);
    if (!stat.isDirectory() || stat.isSymbolicLink()) return false;
    return samePath(realpathSync.native(dir), path.join(realpathSync.native(path.dirname(dir)), path.basename(dir)));
  } catch {
    return false;
  }
}

function isFile(file) {
  try {
    return lstatSync(file).isFile();
  } catch {
    return false;
  }
}

/** Size and latest change of `dir`'s tree. `whole` is false when it holds a link or cannot all be read. */
function measure(dir) {
  const seen = new Set();
  const out = { bytes: 0, newest: 0, whole: true };
  const walk = (file) => {
    let stat;
    try {
      stat = lstatSync(file, { bigint: true });
    } catch {
      out.whole = false;
      return;
    }
    out.newest = Math.max(out.newest, Number(stat.mtimeMs));
    const names = stat.isDirectory() ? entries(file) : null;
    if (names) {
      for (const name of names) walk(path.join(file, name));
    } else if (stat.isFile()) {
      // rustc hard-links reused objects between sessions: count each once.
      const inode = `${stat.dev}:${stat.ino}`;
      if (!seen.has(inode)) out.bytes += Number(stat.size);
      seen.add(inode);
    } else {
      out.whole = false;
    }
  };
  walk(dir);
  return out;
}

/** The cargo folders and left-overs of one `incremental`, each with whether the rules let it go. */
function scanIncremental(incremental, now) {
  const folders = [];
  for (const name of entries(incremental) ?? []) {
    const crate = FOLDER.exec(name)?.[1];
    const leftover = LEFTOVER.test(name);
    const dir = path.join(incremental, name);
    if ((!crate && !leftover) || !isRealDir(dir)) continue;
    folders.push({ path: dir, name, crate, leftover, ...measure(dir) });
  }
  const newestOf = new Map();
  for (const f of folders) if (f.crate) newestOf.set(f.crate, Math.max(f.newest, newestOf.get(f.crate) ?? 0));
  for (const f of folders) {
    f.ageMs = now - f.newest;
    f.removable = f.whole && (f.leftover || (f.newest < newestOf.get(f.crate) && f.ageMs >= RECENT_MS));
  }
  return folders;
}

/** Why nothing at all may be done with `target`, or `null`. */
function refusal(target, checkout) {
  let stat;
  let real;
  let root;
  try {
    stat = lstatSync(target);
    real = realpathSync.native(target);
    root = realpathSync.native(checkout);
  } catch {
    return `${target} cannot be read`;
  }
  const inside = path.relative(root, real);
  if (inside === '' || inside === '..' || inside.startsWith(`..${path.sep}`) || path.isAbsolute(inside)) {
    return `${real} is not inside this checkout`;
  }
  // A checkout nested in this one answers for its own target.
  for (let dir = path.dirname(real); !samePath(dir, root); dir = path.dirname(dir)) {
    if (['.git', '.lore', 'scripts/deps-prune.mjs'].some((marker) => existsSync(path.join(dir, marker)))) {
      return `${real} belongs to another checkout, ${dir}`;
    }
  }
  return stat.isDirectory() && !stat.isSymbolicLink() ? null : `${target} is a link or not a folder`;
}

/** Deletes a tree without ever going through a link; `false` when something stayed. */
function removeTree(dir) {
  if (!isRealDir(dir)) return false;
  for (const name of entries(dir) ?? []) {
    const file = path.join(dir, name);
    try {
      const stat = lstatSync(file);
      if (stat.isDirectory()) removeTree(file);
      else if (stat.isFile()) unlinkSync(file);
    } catch {
      // the rmdir below then fails and the caller reports it
    }
  }
  try {
    rmdirSync(dir);
    return true;
  } catch {
    return false;
  }
}

/**
 * The settings of the environment: `{ maxBytes, dryRun }`, with a `warning` for a
 * `LUDION_INCREMENTAL_PRUNE` that is not understood, or `{ error }` and nothing is to be removed.
 */
export function incrementalSettings(env) {
  const raw = env.LUDION_INCREMENTAL_MAX_GB ?? '';
  const gigabytes = raw === '' ? 40 : raw.trim() === '' ? NaN : Number(raw);
  if (!Number.isFinite(gigabytes) || gigabytes < 0) return { error: `LUDION_INCREMENTAL_MAX_GB is not a size in GB: '${raw}'` };
  const prune = env.LUDION_INCREMENTAL_PRUNE ?? '';
  if (prune === '' || prune === 'on') return { maxBytes: gigabytes * GIB, dryRun: false };
  // A value that is not understood may have been meant as `off`, so it removes nothing.
  const warning = prune === 'off' ? undefined : `LUDION_INCREMENTAL_PRUNE is neither 'on' nor 'off': '${prune}', taken as 'off'`;
  return { maxBytes: gigabytes * GIB, dryRun: true, ...(warning && { warning }) };
}

/**
 * Removes incremental folders of `target` (inside `checkout`) older than three days, then the oldest
 * until all that stay are at most `maxBytes`; never the newest of a crate or one changed in the last ten
 * minutes. `dryRun` takes no lock and only lists. `removed` holds `{ path, bytes, ageMs }`. Never throws.
 */
export async function pruneIncremental(target, { checkout, maxBytes, dryRun = true, lockWaitMs = 120000, locks, lockProgram, now = Date.now(), beforeEach }) {
  const result = { reason: null, removed: [], removedBytes: 0, keptFolders: 0, keptBytes: 0, overLimit: false, busy: [], cannotLock: [], lost: [], noLockFile: [], failed: [] };
  const own = locks ? null : cargoLocks(lockWaitMs, { program: lockProgram });
  try {
    result.reason = refusal(target, checkout);
    if (result.reason) return result;
    const profiles = [];
    for (const name of entries(target) ?? []) {
      const dir = path.join(target, name);
      const incremental = path.join(dir, 'incremental');
      if (!isRealDir(dir) || !isRealDir(incremental)) continue;
      const lockPath = path.join(dir, '.cargo-lock');
      const locked = isFile(lockPath);
      if (!locked) result.noLockFile.push(name);
      profiles.push({ name, dir, incremental, lockPath, locked, folders: scanIncremental(incremental, now), chosen: [] });
    }
    const found = profiles.flatMap((p) => p.folders);
    let rest = found.reduce((sum, f) => sum + f.bytes, 0);
    const total = rest;
    const removable = profiles.flatMap((p) => (p.locked ? p.folders.filter((f) => f.removable).map((f) => ({ p, f })) : []));
    removable.sort((a, b) => Number(b.f.leftover) - Number(a.f.leftover) || a.f.newest - b.f.newest);
    for (const { p, f } of removable) {
      if (!f.leftover && f.ageMs <= OLD_MS && rest <= maxBytes) continue;
      p.chosen.push(f);
      rest -= f.bytes;
    }
    const took = ({ path: at, bytes, ageMs }) => {
      result.removed.push({ path: at, bytes, ageMs });
      result.removedBytes += bytes;
    };
    for (const p of profiles.filter((p) => p.chosen.length)) {
      if (dryRun) {
        p.chosen.forEach(took);
        continue;
      }
      const hold = await (locks ?? own).acquire(p.lockPath);
      if (hold.status === 'busy') result.busy.push(p.name);
      if (hold.status === 'cannot') result.cannotLock.push({ profile: p.name, reason: hold.reason });
      if (hold.status !== 'held') continue;
      // Looked at again under the lock: a build may have run since the first look.
      if (!isRealDir(target) || !isRealDir(p.dir) || !isRealDir(p.incremental)) continue;
      const fresh = new Map(scanIncremental(p.incremental, now).map((f) => [f.name, f]));
      for (const chosen of p.chosen) {
        await beforeEach?.({ path: chosen.path, lockPid: hold.pid });
        const f = fresh.get(chosen.name);
        if (!f?.removable) continue;
        if (!(await hold.held())) {
          result.lost.push(p.name);
          break;
        }
        // Renamed first: the rename fails while a file inside is open (Windows), and a folder cut off
        // half deleted never keeps a name cargo would read.
        const doomed = f.leftover ? f.path : path.join(p.incremental, `.pruned-${process.pid}-${f.name}`);
        try {
          if (doomed !== f.path) renameSync(f.path, doomed);
        } catch {
          result.failed.push(f.path);
          continue;
        }
        if (removeTree(doomed)) took(f);
        else result.failed.push(doomed);
      }
      if (result.lost.length) break;
    }
    result.keptFolders = found.length - result.removed.length;
    result.keptBytes = total - result.removedBytes;
    result.overLimit = result.keptBytes > maxBytes;
  } catch (error) {
    result.reason = `the prune failed: ${error.message}`;
  } finally {
    await own?.releaseAll();
  }
  return result;
}

const gigabytes = (bytes) => `${(bytes / GIB).toFixed(2)} GB`;

/**
 * What a `pruneIncremental` result says: one `summary`, the `warnings`, and one `list` line per folder.
 * `remedy` ends a listing that has something to remove: how the caller's user removes it.
 */
export function describeIncremental(result, { checkout, maxBytes, dryRun, remedy = 'unset LUDION_INCREMENTAL_PRUNE to remove them' }) {
  const relative = (file) => path.relative(checkout, file).split(path.sep).join('/');
  const list = result.removed.map((f) => `${gigabytes(f.bytes).padStart(10)}  ${(f.ageMs / DAY_MS).toFixed(1).padStart(6)} days  ${relative(f.path)}`);
  if (result.reason) return { summary: `incremental prune: nothing done: ${result.reason}`, warnings: [], list };
  const warnings = [];
  if (result.busy.length) warnings.push(`cargo's lock stayed busy, so nothing was removed from ${result.busy.join(', ')}`);
  for (const c of result.cannotLock) warnings.push(`cargo's lock on ${c.profile} cannot be taken: ${c.reason}`);
  if (result.lost.length) warnings.push(`cargo's lock on ${result.lost.join(', ')} was lost, so the prune stopped`);
  if (result.noLockFile.length) warnings.push(`no .cargo-lock in ${result.noLockFile.join(', ')}: left alone`);
  if (result.failed.length) warnings.push(`${result.failed.length} incremental folder(s) in use or undeletable were left, first ${relative(result.failed[0])}`);
  if (result.overLimit) warnings.push(`${gigabytes(result.keptBytes)} of incremental caches stay, above the limit of ${gigabytes(maxBytes)}: the newest of each crate and what changed lately are kept`);
  const count = `${result.removed.length} incremental folder(s), ${result.keptFolders} folder(s) of ${gigabytes(result.keptBytes)} stay`;
  let summary = `incremental prune: ${dryRun ? 'would remove' : 'removed'} ${gigabytes(result.removedBytes)} in ${count}`;
  if (!result.removed.length && !warnings.length) summary += ' (nothing is older than 3 days and the rest is under the limit)';
  else if (dryRun && result.removed.length) summary += `; ${remedy}`;
  return { summary, warnings, list };
}

async function main(argv) {
  const checkout = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
  let values;
  try {
    ({ values } = parseArgs({ args: argv, options: { incremental: { type: 'string' }, list: { type: 'boolean' }, remove: { type: 'boolean' } } }));
  } catch {
    values = {};
  }
  const settings = incrementalSettings(process.env);
  if (!values.incremental || (values.list && values.remove) || settings.error) {
    console.error(settings.error ?? 'usage: node scripts/deps-prune.mjs --incremental <target> [--list | --remove]   (--list is the default)');
    return 2;
  }
  // By hand only the flag decides: a variable left in the shell must not turn a listing into a removal.
  const dryRun = values.remove !== true;
  const result = await pruneIncremental(path.resolve(values.incremental), { checkout, maxBytes: settings.maxBytes, dryRun });
  const said = describeIncremental(result, { checkout, maxBytes: settings.maxBytes, dryRun, remedy: '--remove removes them' });
  for (const line of [...said.list, said.summary, ...said.warnings]) console.log(line);
  return result.reason || result.busy.length || result.cannotLock.length || result.lost.length ? 1 : 0;
}

function invokedDirectly() {
  try {
    return samePath(realpathSync.native(process.argv[1]), realpathSync.native(fileURLToPath(import.meta.url)));
  } catch {
    return false;
  }
}

if (invokedDirectly()) process.exitCode = await main(process.argv.slice(2));
