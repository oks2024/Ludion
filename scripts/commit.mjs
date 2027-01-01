#!/usr/bin/env node
// ludionCommit — the one commit verb: Lore is the source of truth, git its public mirror.
//
// Lore holds everything; git is a derived, write-only snapshot mirror of the public paths, pushed
// to `origin`'s `main` (decisions 1 and 5 of the private publication plan in `Plan-Private/`; the
// Lore setup is in CLAUDE.md §Source control). Never author git by hand — no `git commit`, no
// branches; this wrapper writes every mirror commit, and each carries a `[lore <rev#> | <signature>]`
// trailer. A commit on origin/main newer than its newest trailer commit is a contribution — a
// merged PR awaiting `--import`.
//
// One run per clone: every mode takes `ludion-commit.lock` in git's common directory before the first
// Lore call. A held lock is waited for, up to 10 minutes, the holder named at once and then each
// minute; then exit 2, nothing touched. A lock whose process is gone, or older than 60 minutes, is
// taken over.
//
// Time limits: `git ls-remote` and `fetch` 60 s (the remote counts as unreachable), `git push` 5 min
// (the push failed), `lore sync` and `lore push` 15 min (the command failed). git never prompts, and
// unless the user set their own ssh command, ssh runs in batch mode.
//
// A commit, in order:
//   0. privacy canary over the message (`scripts/privacy-canary.mjs --message-file`) — the
//      commit message is published verbatim by the git mirror, so a private token in it aborts
//      before anything is staged; no token list (a public clone) is a pass
//   1. contribution check — fetch origin/main; while it holds contributions the commit is refused
//      (exit 2, nothing staged), so a snapshot never lands over a PR Lore has not seen. An
//      unreachable remote warns and proceeds: Lore is never blocked by the public host
//      An `origin` with no `main` while HEAD has commits is refused too (exit 2), unless every
//      path is private: the push would publish that history unchecked
//      identity check — the author and committer addresses git would write must end in
//      `@users.noreply.github.com` (exit 2, nothing staged). Skipped when the mirror cannot be
//      written: every path private and no mirror commit held locally. A held one counts while the
//      remote is unreachable too, so a private-only commit can then be refused. `--mirror-only`
//      checks before writing anything; `--import` before writing any file, but its Lore preflight
//      may already have synced
//   2. `lore status` preflight — refuses to touch an unresolved merge, refuses a staged set this
//      commit did not make (another instance's staging, or a failed run's leftovers: exit 2,
//      nothing touched), and syncs first when the remote has moved, so a commit is never
//      authored on a stale parent. A commit is refused too (exit 2) on an unpushed revision, a
//      diverged branch, a state it cannot tell, or an unreachable server: `--offline` lifts the
//      first and the last only
//      Every `.gitignore` and the root `.loreignore` of the current revision must be on disk as Lore
//      holds them, unless this commit names them: they decide what is public (asked again before
//      `lore commit`; --mirror-only, the catch-up and --import ask too)
//      A path private by the rules of the newest mirror commit on origin/main stays private until a
//      run says `--make-public`: a commit, catch-up, --mirror-only or --import that publishes or
//      changes a root ignore file, or a file those rules alone keep private, is refused without it
//   3. `lore stage --scan <paths>` — stage adds/mods/deletions (bulk-staging guard below; output
//      it cannot read fails the guard closed). With nothing staged, no commit is made and the
//      mirror is caught up for the named paths instead (the catch-up below)
//   4. prepare — the mirror entries of the staged public files, in a private git index: first
//      `lore file hash`, then git's copy of the bytes. The shared index is not used. git can rewrite
//      line ends on the way (.gitattributes): such a file is named, not refused
//   5. record — what is about to be published (the entries, the hashes, the deletions, the
//      message, the parent revision) under `refs/ludion/pending`, never pushed
//   6. privacy canary over the recorded files, then the staged list and the server are read again.
//      A hit, a changed list or a failure up to here leaves nothing of this commit staged and no
//      record; a server that moved means sync and start over, at most 3 times
//   7. `lore commit <message>`     — the real commit; failure aborts everything. From here on no
//      working file is read
//   8. comparison — the revision's own hashes and its changed files against the record. A file
//      edited while the run committed differs: Lore is still pushed, the mirror takes nothing,
//      exit 1 with the repair
//   9. `lore push`                 — a failure is LOUD (exit 1), because a silently unpushed
//                                    revision is what lets the next commit widen the divergence
//  10. mirror commit — written on a freshly fetched origin/main: the commits held locally first,
//      then this run's entries, but no path the parent's history holds at a later Lore revision.
//      What it deletes is what Lore's new revision no longer holds of its parent's.
//      Scanned, pushed (rebuilt on the new tip when rejected, 3 attempts), and only then are the
//      branch and the record moved, in one transaction, and the shared index read from HEAD. A
//      mirror commit that did not reach the remote is loud (exit 1); it stays local and the next
//      run carries it. The commit's message is published only when step 0 scanned it and its own
//      files change the tree; else the mirror commit has a fixed title. A held commit's path that
//      cannot be compared (Lore does not answer for its revision) is left out, named with its
//      --mirror-only repair, and exits 1; so are the files an unreachable origin's last known tip
//      already had, which another clone may have changed since
//
// More than 50 files leaving the mirror that were not staged as deleted publish nothing without
// `--force`.
//
// THE RULE of step 10, for fresh, held and recovered files alike: a path goes on the mirror only as
// the current Lore revision has it, by the privacy rules as they are now, and only once that
// revision is on the server (a failed or skipped `lore push` holds the mirror commit). What no
// longer fits is left out and named. One window of seconds stays open: a revert to what the mirror
// still has, made while another clone is between its two pushes, publishes nothing, and that
// clone's older file lands after it (`mirror-gap.mjs` shows it).
//
// A wrong or missing answer is never an empty one: a git or lore command that fails, or answers in
// part, stops the run, with nothing staged before `lore commit` and the record kept after it.
//
// A commit publishes its own staged files and the held commits, nothing else. A file some other
// revision left out of the mirror is published in full the next time it is committed, or by
// `--mirror-only` or `--all`; `node scripts/mirror-gap.mjs` lists the gap.
//
// A killed run. Every mode starts by looking for the record:
//   * killed before step 5: nothing was recorded; what it staged is committed by a run that names
//     the same paths, and refused by one that does not
//   * after step 5, before `lore commit`: that process may outlive the run, so a record younger
//     than 15 s is waited on; then the run's files are unstaged and the record dropped
//   * after `lore commit`: the revision is found by its parent and message (the latest 50),
//     compared, pushed to Lore if the run meant to push, and its mirror commit made and HELD: the
//     run that follows syncs and publishes it, under an `Also carries` line in place of its
//     message. A mirror commit that had reached the remote only moves the branch
//   * after the branch moved: at worst the shared index is behind HEAD, which the next mirror
//     commit corrects
// A record is dropped, with the repair, when Lore holds other bytes than it prepared, its revision is
// not found, the privacy canary hits its files or it cannot be read; with the refusal when it takes
// more files off the mirror than the limit. It is kept, exit 1, when git, Lore or the canary gave no
// answer, with the way out the message prints; kept too for a run with the right address. A pending
// merge leaves it alone.
//
// The catch-up and `--mirror-only` make no record, and are refused by a clone behind the server:
// they list what Lore's current revision holds
// (`lore repository dump`) against the mirror, prepare as in step 4, compare with the revision's
// hashes, and mirror as in step 10. A file Lore lists as changed is left alone. More than 500 files
// to publish need `--force`.
//
// `--import` (decision 6): the same Lore preflight; refuses unless every path the contributions
// touched is byte-identical in the working tree to the newest mirror commit's version (or already
// to the contribution's, so a re-run is safe); writes the contributed bytes; one Lore commit
// titled by origin/main's tip subject, with a `Co-Authored-By:` per contributor and a `[git <sha>]`
// line; pushes Lore; then pushes an import marker — a mirror commit on the imported tip carrying
// the new revision's trailer — so step 1 finds nothing left to import.
//
// The tree itself is not scanned here — that is `scripts/check.mjs`'s `privacy` gate.
//
// What Lore 0.8.6 does, which this script is built around:
//   * a file's bytes are taken at `lore commit`, not at `lore stage`
//   * `lore stage` skips an ignored file, or one outside the checkout, even when named, and exits 0
//   * `lore file info --revision` leaves out a path the revision does not hold, and exits 0; a
//     `--json` reply can end in an error record after good ones
//   * `lore repository dump` without `--revision` lists untracked files too
//   * a deleted folder is one staged line, `D dir/`; `revision info <sig> --delta` lists its files
//   * a change of letter case only cannot be committed: `lore stage` exits 255 ("name case
//     mismatch"), and with `--case rename` the commit fails with "Nothing staged"
//   * a staged file gone from disk makes `lore commit` exit 255, the entries staying staged
//   * `lore --json status` says where the branch stands (record `repositoryStatusRevision`:
//     `isLocalAhead`, `isRemoteAhead`, `remoteAvailable`); an unreachable server still exits 0, with
//     `remoteAvailable` 0. Its `revisionStaged` can be set with nothing staged
//
// Manual `lore commit`s (outside this wrapper) are legitimate — the wrapper is a convenience,
// not a gate — but they leave the git mirror behind. `--all` on a clean tree then creates a
// catch-up snapshot commit collapsing the manual revisions instead of failing.
//
// WHY THE PREFLIGHT AND `--all` EXIST (all four fired for real on 2026-07-29/30):
//   * No sync before staging meant every commit raced the other machine and *created* the
//     divergence its push then failed on. Syncing first is prevention instead of repair.
//   * A push failure that only warned let a second commit stack on the same stale parent, so one
//     repair became two.
//   * Staging over a pending merge cannot assert resolution (that is `lore branch merge
//     resolve`'s job) and risks burying one — a merge is repaired by hand, never through here.
//   * Path-less staging in a checkout several instances share is a footgun, not a convenience: one
//     run swept 4961 build artifacts (a nested `.build/` an anchored ignore rule missed, incl. a
//     22 MB exe) plus another instance's in-progress file into the history.
//
// WHY THE MIRROR IS BUILT IN A PRIVATE INDEX: the working tree holds other instances' uncommitted
// files and the shared index whatever they did with git, so the mirror commit is written with
// `commit-tree` from an index of its own — no merge, checkout or pull, and no hook runs for it.
// Earlier mirror commits that never reached the remote collapse into it from their own trees (`Also
// carries:` lines keep their trailers). Staging found in the shared index is named and dropped;
// the files on disk stay.
//
// Usage:  node scripts/commit.mjs "<message>" <paths...> [--no-push] [--offline] [--all] [--force]
//           [--make-public]
//         node scripts/commit.mjs --mirror-only "<message>" <paths...> [--paths-file <file>] [--no-push]
//           [--make-public]
//         node scripts/commit.mjs --import [--make-public]
//
//   <message>   commit message (multi-line ok); required first argument
//   <paths...>  stage only these repo-relative paths; REQUIRED unless --all
//   --no-push   commit locally: skip `lore push` and the mirror push
//   --offline   commit although the server is unreachable, or on top of an unpushed revision. The
//               commit may stay on this machine, seen by nobody else; if another clone commits
//               meanwhile, the branch diverges and is merged by hand. Never lifts a divergence
//   --all       scan the whole tree instead of named paths (also the mirror catch-up mode).
//               Deliberate by design: several instances share this checkout, so "everything
//               dirty" is rarely one coherent change
//   --force     proceed past the bulk guards: a staged set, or a catch-up, of more than 500 files
//               is usually an ignore-rule hole, not an intended commit. Also: more than 50 deletions
//               nobody staged
//   --make-public  publish although the rules no longer keep private what the newest mirror commit's
//               did (step 2); lifts nothing else
//   --import    bring origin/main's contributions into Lore; takes no message or paths, and no flag
//               but --make-public
//   --mirror-only  write ONLY the git mirror commit for the named paths, with the current Lore
//               revision in the trailer: no Lore stage, commit or push. For repairing a mirror
//               that lags Lore (`node scripts/mirror-gap.mjs` lists the gap). Refused when no
//               path is named, with --all, for a path under a private path (`.gitignore` minus
//               `.loreignore`), for a path `lore status --scan` lists as changed (it has no Lore
//               revision to mirror yet), or when the privacy canary hits the files or the
//               message. Files under a named path that Lore no longer holds leave the mirror
//   --paths-file <file>  with --mirror-only: more paths, one per line (a long list overflows argv)
//
// A private path is never mirrored: a named path under one is skipped, and --all or a named parent
// leaves the private content out. Only --mirror-only also removes the private paths the mirror
// still holds (the files stay on disk and in Lore).
//
// Without an `origin` remote the mirror is local: commits land on the checked-out branch (`main`,
// or `master`) and nothing is fetched or pushed.
//
// Zero npm dependencies — Node built-ins only. Runs unchanged on Windows and macOS.

import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { parseArgs } from 'node:util';
import { writeFileAtomic } from './atomic-write.mjs';
import { acquireLock } from './check-lock.mjs';
import { TRAILER, foreignStaged, isNoreply, loreRecords, ownUnstageTargets, parseStagedCount, parseStagedSet, parseSyncState } from './commit-lib.mjs';
import { isPrivate, overlaps, parseLoreStatus, privatePaths } from './mirror-lib.mjs';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const REMOTE = 'origin';
const MIRROR_BRANCH = 'main';
const REMOTE_MAIN = `refs/remotes/${REMOTE}/${MIRROR_BRANCH}`;
const PUSH_ATTEMPTS = 3;
const MAX_BUFFER = 1024 * 1024 * 1024;
const REMOTE_READ_MS = 60_000;
const GIT_PUSH_MS = 5 * 60_000;
const LORE_TRANSFER_MS = 15 * 60_000;
// Longer than any run lasts under the limits above.
const LOCK_MAX_AGE_MS = 60 * 60_000;
// The two variables shorten the wait for `scripts/commit-guards.test.mjs`.
const LOCK_WAIT_MS = Number(process.env.LUDION_COMMIT_LOCK_WAIT_MS ?? 10 * 60_000);
const LOCK_REPEAT_MS = Number(process.env.LUDION_COMMIT_LOCK_REPEAT_MS ?? 60_000);
// commit-lib's TRAILER as a POSIX ERE for `git log --grep` (bracket expressions instead of escapes).
const TRAILER_ERE = '[[]lore [0-9]+ [|] [0-9a-f]{64}[]]';

// ── args ────────────────────────────────────────────────────────────────────
let values, positionals;
try {
  ({ values, positionals } = parseArgs({
    options: {
      'no-push': { type: 'boolean', default: false },
      offline: { type: 'boolean', default: false },
      all: { type: 'boolean', default: false },
      force: { type: 'boolean', default: false },
      'make-public': { type: 'boolean', default: false },
      import: { type: 'boolean', default: false },
      'mirror-only': { type: 'boolean', default: false },
      'paths-file': { type: 'string' },
      help: { type: 'boolean', short: 'h', default: false },
    },
    allowPositionals: true,
  }));
} catch (err) {
  console.error(`commit: ${err.message}`);
  process.exit(2);
}

if (!values.help && values['mirror-only'] && positionals.length === 0) {
  console.error('commit: --mirror-only needs a message and the paths to mirror.');
  process.exit(2);
}

if (values.help || (positionals.length === 0 && !values.import)) {
  const help = [];
  for (const l of readFileSync(fileURLToPath(import.meta.url), 'utf8').split('\n')) {
    if (l.startsWith('#!')) continue;
    if (l.startsWith('//')) help.push(l.slice(3));
    else if (help.length) break;
  }
  console.log(help.join('\n'));
  process.exit(values.help ? 0 : 2);
}

if (values.import && (positionals.length || values.all || values.force || values['no-push'] || values.offline)) {
  console.error('commit: --import takes no message, paths or flags but --make-public — its paths are the ones the');
  console.error('commit: contributions touched, and its message is built from their commits.');
  process.exit(2);
}

const [message, ...paths] = positionals;

if (values['paths-file'] !== undefined) {
  if (!values['mirror-only']) {
    console.error('commit: --paths-file is only valid with --mirror-only.');
    process.exit(2);
  }
  paths.push(...readFileSync(values['paths-file'], 'utf8').split(/\r?\n/).map((l) => l.trim()).filter(Boolean));
}

if (values['mirror-only']) {
  const clash = values.import ? '--import' : values.all ? '--all' : values.offline ? '--offline' : null;
  if (clash) {
    console.error(`commit: --mirror-only cannot be combined with ${clash}.`);
    process.exit(2);
  }
  if (!paths.length) {
    console.error('commit: --mirror-only needs the paths to mirror — name them (or --paths-file).');
    process.exit(2);
  }
}

// Explicit paths, unless the whole tree is asked for by name. Several instances share this
// checkout and always have unrelated work in it, so a path-less sweep commits other people's
// half-finished edits and anything an ignore rule failed to catch.
if (!values.import && !paths.length && !values.all) {
  console.error('commit: no paths given. Name the paths this change touches:');
  console.error('commit:   node scripts/commit.mjs "<message>" <paths...>');
  console.error('commit: or pass --all to deliberately scan the whole tree (also the mode that');
  console.error('commit: catches the git mirror up after a manual `lore commit`). Path-less runs');
  console.error('commit: are refused because this checkout is shared: `lore stage --scan .` sweeps');
  console.error("commit: every instance's uncommitted work, plus anything the ignore rules miss.");
  process.exit(2);
}

// A throw ends in one line. After `lore commit` Lore holds the work, whatever failed here.
let committed = false;
const oneLine = (err) => String(err?.message ?? err).trim().replace(/\s*[\r\n]+\s*/g, ' ');
process.on('uncaughtException', (err) => {
  console.error(`commit: ${oneLine(err)}`);
  if (committed) console.error('commit: Lore holds the commit; what this run left undone, the next one finishes.');
  process.exit(committed ? 1 : 2);
});

// ── runner ──────────────────────────────────────────────────────────────────
const GIT_SSH_ARGS = [];

// No shell: the message is arbitrary text and must reach lore/git as one argv token.
// Output is echoed (unless quiet) AND captured (the Lore revision/signature are parsed from it).
// Every path handed to git is a file name: `[id]` in one must not match other files.
// A command stopped at its `timeout` fails like any other, with a line that says so.

function run(cmd, args, { quiet = false, input, timeout, env: extra } = {}) {
  const env = { ...process.env, GIT_LITERAL_PATHSPECS: '1', GIT_TERMINAL_PROMPT: '0', ...extra };
  const argv = cmd === 'git' ? [...GIT_SSH_ARGS, ...args] : args;
  const r = spawnSync(cmd, argv, { cwd: REPO_ROOT, encoding: 'utf8', input, maxBuffer: MAX_BUFFER, env, timeout });
  const timedOut = r.error?.code === 'ETIMEDOUT';
  if (r.error && !timedOut) {
    console.error(`commit: failed to spawn ${cmd}: ${r.error.message}`);
    process.exit(2);
  }
  const stdout = r.stdout ?? '';
  let output = stdout + (r.stderr ?? '');
  if (timedOut) output += `commit: no answer within ${timeout / 1000} s, so the command was stopped\n`;
  if (!quiet) process.stdout.write(output);
  return { code: timedOut ? 1 : r.status ?? 1, output, stdout };
}

// LUDION_COMMIT_LORE_SHIM names a `.mjs` that stands in for `lore` (the seam the `scripts/commit*.test.mjs` files drive).
const LORE_SHIM = process.env.LUDION_COMMIT_LORE_SHIM;
function lore(args, opts) {
  return LORE_SHIM ? run(process.execPath, [LORE_SHIM, ...args], opts) : run('lore', args, opts);
}

// A non-zero exit is a failure unless the call says it is an answer: `may` lists such codes, or is
// 'any' for a command whose every failure the caller handles.
function git(args, { may = [], ...opts } = {}) {
  const r = run('git', args, { quiet: true, ...opts });
  if (r.code !== 0 && may !== 'any' && !may.includes(r.code)) {
    const verb = args.find((a, i) => !a.startsWith('-') && args[i - 1] !== '-c');
    throw new Error(`git ${verb} failed (exit ${r.code}): ${r.output.trim()}`);
  }
  return r;
}
// A password prompt nobody sees would hang the run, so ssh is put in batch mode, unless the user
// chose their own ssh, which this would override.
if (!(process.env.GIT_SSH_COMMAND || process.env.GIT_SSH) && git(['config', '--get', 'core.sshCommand'], { may: [1] }).code === 1) {
  GIT_SSH_ARGS.push('-c', 'core.sshCommand=ssh -oBatchMode=yes');
}
const short = (sha) => sha.slice(0, 10);

function revParse(ref) {
  const r = git(['rev-parse', '--verify', '--quiet', `${ref}^{commit}`], { may: [1] });
  return r.code === 0 ? r.stdout.trim() : null;
}

// ── preflight ───────────────────────────────────────────────────────────────
for (const [dir, hint] of [
  ['.lore', 'this is not a Lore workspace — see CLAUDE.md §Source control'],
  ['.git', 'the git mirror is missing. Restore it (no file of the tree is touched):'],
]) {
  if (!existsSync(path.join(REPO_ROOT, dir))) {
    console.error(`commit: no ${dir}/ at ${REPO_ROOT}: ${hint}`);
    if (dir === '.git') {
      console.error('commit:   git init -b main');
      console.error('commit:   git remote add origin <url>');
      console.error('commit:   git fetch origin main');
      console.error('commit:   git reset origin/main');
      console.error('commit:   git config user.email "<id>+<login>@users.noreply.github.com"');
    }
    process.exit(2);
  }
}
const remotes = git(['remote']).stdout.split(/\r?\n/).filter(Boolean);
const hasOrigin = remotes.includes(REMOTE);
// The mirror pushes only to `origin`; a remote under another name would keep every mirror commit
// local without a word.
if (!hasOrigin && remotes.length) {
  console.error(`commit: WARNING: git has remote(s) ${remotes.join(', ')} but no '${REMOTE}' — the mirror only`);
  console.error(`commit: pushes to '${REMOTE}', so this mirror commit stays local. Fix: git remote rename <name> ${REMOTE}`);
}
const readPrivate = () => privatePaths(readOptional('.gitignore'), readOptional('.loreignore'));
// Read again after every `lore sync`, which can bring another rule.
let PRIVATE = readPrivate();
// symbolic-ref (not rev-parse) so a freshly `git init`ed mirror — an unborn branch with no commits
// yet — passes the check and receives its first snapshot; a fresh checkout on a new machine
// bootstraps its mirror this way instead of needing history copied over.
// 128: a detached HEAD, refused below.
const branch = git(['symbolic-ref', '--short', 'HEAD'], { may: [128] }).stdout.trim();
// `master` is the local lifeboat mirror that predates the public remote, accepted only while no
// `origin` exists; the remote's mirror is `main`.
if (branch !== MIRROR_BRANCH && !(branch === 'master' && !hasOrigin)) {
  console.error(`commit: git mirror is on branch '${branch}', not '${MIRROR_BRANCH}' — a switched branch means`);
  console.error('commit: git was authored by hand; reconcile it before mirroring (see the notebook).');
  process.exit(2);
}

// ── privacy canary over a message ───────────────────────────────────────────
// The message travels through a temp file, never an argv string: it is long, multi-line and
// arbitrary text. Spawned through this process's own node so the two scripts cannot disagree on
// the runtime; the canary's own output names the token (never the line) when it refuses.
function canaryOverMessage(text) {
  const dir = mkdtempSync(path.join(os.tmpdir(), 'ludion-commit-'));
  const messageFile = path.join(dir, 'message.txt');
  writeFileSync(messageFile, text);
  const canary = run(process.execPath, [path.join(REPO_ROOT, 'scripts', 'privacy-canary.mjs'), '--message-file', messageFile]);
  rmSync(dir, { recursive: true, force: true });
  if (canary.code !== 0) {
    reportCanaryFailure(canary.code, [
      'the commit message carries a private token (see above) — it would be',
      'published verbatim by the git mirror. Reword it, then commit again.',
    ]);
    process.exit(canary.code);
  }
}

// Exit 1 is a hit; any other code means the canary never scanned, which is not a reason to reword.
function reportCanaryFailure(code, hitLines) {
  if (code === 1) for (const l of hitLines) console.error(`commit: ${l}`);
  else console.error(`commit: the privacy canary could not run (exit ${code}, see above) — fix that, then commit again.`);
}

// ── mirror identity ─────────────────────────────────────────────────────────
// A mirror commit publishes its author and committer addresses. Every flow that may write one
// calls this first. The address is never printed: output lands in shared logs.
function requireNoreplyIdentity(outcome = 'Nothing was committed.') {
  const wrong = [['author', 'GIT_AUTHOR_IDENT'], ['committer', 'GIT_COMMITTER_IDENT']]
    .filter(([, variable]) => {
      const r = git(['var', variable], { may: [128] });
      return r.code !== 0 || !isNoreply(r.stdout.match(/<([^<>]*)>[^<>]*$/)?.[1] ?? '');
    })
    .map(([who]) => who);
  if (!wrong.length) return;
  const which = wrong.length > 1 ? `${wrong.join(' and ')} addresses are` : `${wrong[0]} address is`;
  console.error(`commit: the ${which} not a @users.noreply.github.com address — the git mirror would`);
  console.error('commit: publish it.');
  console.error(`commit: ${outcome} Set GitHub's private address:`);
  console.error('commit:   git config user.email "<id>+<login>@users.noreply.github.com"');
  console.error('commit: GIT_AUTHOR_EMAIL / GIT_COMMITTER_EMAIL override it when set.');
  process.exit(2);
}

// Whether HEAD has mirror commits `origin/main`, as last fetched, lacks: the next one written
// carries them. Without an `origin` nothing is carried.
function holdsMirrorCommits() {
  if (!hasOrigin || !revParse('HEAD')) return false;
  if (!revParse(REMOTE_MAIN)) return true;
  return git(['rev-list', '--count', `${REMOTE_MAIN}..HEAD`]).stdout.trim() !== '0';
}

// An `origin` without `main` under a HEAD with commits: the next push would publish that whole
// history, which nothing has checked.
function refuseUnpublishedHistory(tip) {
  if (tip || !revParse('HEAD')) return;
  console.error(`commit: refusing — ${REMOTE} has no ${MIRROR_BRANCH}, while HEAD already has commits: a push would publish`);
  console.error('commit: that whole local history, unchecked. Nothing was committed. Before a first');
  console.error('commit: publication, a person must review those commits.');
  process.exit(2);
}

// ── Lore preflight — never author on a stale parent, never maul a merge ─────
// `lore status`, parsed. Signatures rather than revision numbers: two machines can both hold a
// local revision 405 whose contents differ, and only the signature distinguishes them.
function loreState() {
  const r = lore(['status'], { quiet: true });
  const out = r.output;
  const conflictBlock = out.match(/^Changes in conflict:\r?\n((?:[A-Z!].*\r?\n?)*)/m)?.[1] ?? '';
  const head = out.match(/^On branch \S+ revision (\d+) -> ([0-9a-f]{64})/m);
  if (r.code !== 0 || !head) throw new Error('`lore status` did not yield the current revision.');
  return {
    rev: head[1],
    local: head[2],
    remote: out.match(/^Remote revision \d+ -> ([0-9a-f]{64})/m)?.[1] ?? null,
    pendingMerge: /^Pending merge/m.test(out),
    conflicts: conflictBlock.trim(),
    staged: parseStagedSet(out),
  };
}

// Undoes only this commit's own staging. Never mid-merge: an unstage there silently poisons it.
// The named paths in the case of what Lore staged, which is the disk's; a path nothing staged
// matches is left as written.
function asStaged(staged, named) {
  if (named === null) return null;
  return named.map((n) => {
    const want = n.replaceAll('\\', '/').replace(/^\.\//, '').replace(/\/+$/, '').toLowerCase();
    const hit = staged.find((e) => `${e.path.toLowerCase()}/`.startsWith(`${want}/`));
    return hit ? hit.path.slice(0, want.length) : n;
  });
}

function unstageOwn(named) {
  try {
    const state = loreState();
    if (state.pendingMerge) {
      console.error('commit: WARNING: a merge is pending, so the staged files were left staged — resolve it by hand.');
      return;
    }
    const targets = ownUnstageTargets(state.staged, asStaged(state.staged, named));
    if (targets.length && lore(['unstage', ...targets], { quiet: true }).code !== 0) {
      console.error('commit: WARNING: `lore unstage` failed, so the files of this run are still staged.');
    }
  } catch (err) {
    console.error(`commit: WARNING: ${oneLine(err)} The files of this run are still staged.`);
  }
}

// `lore status --scan`, whose list of changes counts only from a status that answered.
function scanStatus(named) {
  const r = lore(['status', '--scan', ...named], { quiet: true });
  if (r.code !== 0 || !/^On branch \S+ revision \d+ -> [0-9a-f]{64}/m.test(r.output)) {
    throw new Error(`\`lore status --scan\` failed: ${r.output.trim()}`);
  }
  return r.output;
}

// Exit 2 on staging this commit did not make: committing would sweep it in, and unstaging it
// would undo someone else's work. `undo` first removes this commit's own entries.
function refuseForeignStaged(state, named, undo) {
  const foreign = foreignStaged(state.staged, named);
  if (!foreign.length) return;
  if (!foreignStaged(state.staged, asStaged(state.staged, named)).length) {
    console.error('commit: refusing — Lore staged under another letter case than written. Nothing was committed;');
    for (const e of foreign) console.error(`commit: write the path as \`${e.path}\`.`);
    if (undo) unstageOwn(named);
    process.exit(2);
  }
  console.error('commit: refusing — Lore already holds staged entries this commit did not make:');
  for (const e of foreign) console.error(`commit:   ${e.kind} ${e.from ? `${e.from} -> ` : ''}${e.path}`);
  console.error('commit: they were staged by another instance, or left by a failed run; this commit would');
  console.error("commit: sweep them in. Commit them with their owner's paths, or `lore unstage <path>` any");
  console.error('commit: that are yours. Nothing was committed.');
  if (undo) unstageOwn(named);
  process.exit(2);
}

// Printed rather than attempted: resolving a merge means choosing content, which is the one thing
// a commit wrapper must not guess at.
function mergeRecipe() {
  console.error('commit: resolve it by hand, then commit — the wrapper deliberately will not:');
  console.error('commit:   1. find the markers: they are git-style `<<<<<<< ours` / `>>>>>>> theirs`');
  console.error('commit:      (a Rust file with them fails to build with "encountered diff marker")');
  console.error('commit:   2. edit each file to the content you want, then DELETE the');
  console.error('commit:      `<path>~base` / `~mine` / `~theirs` sidecars lore left beside it');
  console.error('commit:   3. `lore branch merge resolve <paths>`  <- exactly this verb. NOT');
  console.error('commit:      `lore stage merge` (ignores your edit, leaves the file in-conflict),');
  console.error('commit:      NOT `resolve mine`/`theirs` (picks the wrong side), and NEVER');
  console.error('commit:      `lore unstage` mid-merge (silently poisons the merge: self-parent');
  console.error('commit:      commit, and later syncs overwrite the other machine\'s edits).');
  console.error('commit:      Escape hatches: `lore branch merge restart <paths>` regenerates a');
  console.error('commit:      mauled conflict; `lore branch merge abort` backs out of the merge.');
  console.error('commit:   4. `lore commit "<message>"` directly, then `lore push`');
  console.error('commit:   5. re-run this wrapper with --all to catch the git mirror up');
  console.error('commit: Agents: load the `lore-merge` skill first (.claude/skills/lore-merge/SKILL.md) —');
  console.error('commit: it adds the escape for a merge that was already committed wrong.');
}

// Whether the server has moved, for a commit that may not be stacked on unpushed work: exits on a
// state no commit may be authored on.
function requirePushed(rev, abandon = () => {}) {
  const state = parseSyncState(lore(['--json', 'status'], { quiet: true }).stdout);
  if (state === 'behind') return true;
  if (state === 'in-sync' || (values.offline && (state === 'ahead' || state === 'unavailable'))) return false;
  abandon();
  if (state === 'ahead') {
    console.error(`commit: revision ${rev} is not pushed yet: run \`lore push\`, then commit again.`);
    console.error('commit: (--offline commits on top of it all the same.) Nothing was committed.');
  } else if (state === 'unavailable') {
    console.error('commit: the Lore server is unreachable. Nothing was committed. --offline commits all the');
    console.error('commit: same, at a cost: the commit stays on this machine, nobody else sees it, and if');
    console.error('commit: another clone commits meanwhile the branch diverges and is merged by hand.');
  } else {
    console.error(`commit: the branch ${state === 'diverged' ? 'has diverged from the server' : 'stands in a state `lore status` does not explain'}. Nothing was committed, and nothing`);
    console.error('commit: was synced: a sync would start a merge. Load the `lore-merge` skill first');
    console.error('commit: (.claude/skills/lore-merge/SKILL.md).');
  }
  process.exit(2);
}

// `named` is the paths this commit stages (`null` for --all): any other staged entry is foreign.
// Unless `gateUnpushed` answers yes, asked once the merge and foreign-staging refusals have passed,
// the workspace is only synced when its signature differs from the server's.
function lorePreflight(named, { gateUnpushed = () => false } = {}) {
  const before = loreState();
  if (before.pendingMerge || before.conflicts) {
    console.error('commit: a merge is pending in this workspace — refusing to stage over it.');
    if (before.conflicts) console.error(`commit: still in conflict:\n${before.conflicts}`);
    mergeRecipe();
    process.exit(2);
  }
  refuseForeignStaged(before, named, false);
  // The remote moved since this workspace last synced: sync now, so the commit is a child of what
  // the server actually holds. Committing first is what produces a divergence no push can undo.
  const moved = gateUnpushed() ? requirePushed(before.rev) : before.remote && before.local && before.remote !== before.local;
  if (moved) {
    console.log('commit: remote has moved — syncing before staging so this commit is not authored');
    console.log('commit: on a stale parent (the divergence a later push could not repair).');
    const sync = lore(['sync'], { timeout: LORE_TRANSFER_MS });
    if (sync.code !== 0) {
      console.error('commit: `lore sync` failed — resolve the workspace state, then commit again.');
      console.error('commit: it also fails when a file edited here also changed on the server, even in another place:');
      console.error('commit: keep a copy of your edit, restore the committed text, sync, then put the edit back.');
      process.exit(sync.code);
    }
    PRIVATE = readPrivate();
    const after = loreState();
    if (after.pendingMerge || after.conflicts) {
      console.error('commit: the sync left a merge to resolve, so nothing was staged or committed.');
      if (after.conflicts) console.error(`commit: in conflict:\n${after.conflicts}`);
      mergeRecipe();
      process.exit(2);
    }
    refuseForeignStaged(after, named, false);
    console.log('commit: synced. If that pulled changes into files you build, re-run');
    console.log('commit: `node scripts/check.mjs` before trusting this commit.');
  }
}

function parseLoreCommit(output) {
  return {
    rev: output.match(/^Revision\s*:\s*(\d+)\s*$/m)?.[1],
    sig: output.match(/^Signature\s*:\s*([0-9a-f]{64})\s*$/m)?.[1],
  };
}

// ── the public remote ───────────────────────────────────────────────────────
// Refreshes origin/main; false only when the remote is unreachable, git's own words kept in
// `remoteError` — git runs quiet, and "unreachable" alone hides an SSH key or host-key refusal.
// An empty remote (no `main` yet) is reachable and leaves no origin/main.
let remoteError = '';
function fetchRemote() {
  const failed = (r) => {
    remoteError = r.output.trim() || `git exited with code ${r.code} and printed nothing`;
    return false;
  };
  const ls = git(['ls-remote', REMOTE, `refs/heads/${MIRROR_BRANCH}`], { may: 'any', timeout: REMOTE_READ_MS });
  if (ls.code !== 0) return failed(ls);
  if (!ls.stdout.trim()) {
    if (revParse(REMOTE_MAIN)) git(['update-ref', '-d', REMOTE_MAIN]);
    return true;
  }
  const fetch = git(['fetch', '--quiet', '--no-tags', REMOTE, `+refs/heads/${MIRROR_BRANCH}:${REMOTE_MAIN}`], { may: 'any', timeout: REMOTE_READ_MS });
  return fetch.code === 0 || failed(fetch);
}

function printRemoteError() {
  if (!remoteError) return;
  console.error('commit: git said:');
  for (const line of remoteError.split(/\r?\n/)) console.error(`commit:   ${line}`);
}

const newestMirrorCommit = (tip) =>
  git(['log', '--topo-order', '-E', `--grep=${TRAILER_ERE}`, '-n', '1', '--format=%H', tip]).stdout.trim() || null;

// origin/main's tip, its newest mirror commit, and the contributions after it. Mirror commits form
// one chain, so the first trailer commit in topological order is the newest, and a PR branch
// authored before it is still reached through the merge that brought it in.
function remoteState() {
  const tip = revParse(REMOTE_MAIN);
  if (!tip) return { tip: null, lastTrailer: null, contributions: [] };
  const lastTrailer = newestMirrorCommit(tip);
  const contributions = git(['log', '--format=%H%x00%an%x00%ae%x00%s%x01', lastTrailer ? `${lastTrailer}..${tip}` : tip])
    .stdout.split('\x01')
    .map((record) => record.replace(/^\r?\n/, ''))
    .filter(Boolean)
    .map((record) => {
      const [sha, name, email, subject] = record.split('\0');
      return { sha, name, email, subject };
    });
  return { tip, lastTrailer, contributions };
}

function printContributions(contributions) {
  for (const c of contributions.slice(0, 20)) console.error(`commit:   ${short(c.sha)} ${c.subject}`);
  if (contributions.length > 20) console.error(`commit:   … and ${contributions.length - 20} more`);
}

// The commits of a range, children before parents, each with its trailers, its Lore revision and
// the paths it touched.
function commitsIn(range, limit) {
  const out = git(['log', '--topo-order', '--no-renames', '--name-only', '-z', '--format=%x01%H %P%x02%B%x02', ...(limit ? ['-n', String(limit)] : []), range]).stdout;
  const commits = out.split('\x01').slice(1).map((chunk) => {
    const [ids, body = '', names = ''] = chunk.split('\x02');
    const [sha, ...parents] = ids.trim().split(' ');
    const trailers = [...body.matchAll(TRAILER)].map((m) => ({ text: m[0], rev: Number(m[1]), sig: m[2] }));
    return {
      sha,
      parents,
      trailers,
      children: [],
      rev: trailers.length ? Math.max(...trailers.map((t) => t.rev)) : undefined,
      // Its own revision: the highest it names, the others being carried.
      sig: trailers.reduce((top, t) => (top && top.rev >= t.rev ? top : t), null)?.sig,
      paths: names.split('\0').map((n) => n.replace(/^\r?\n/, '')).filter(Boolean),
    };
  });
  const bySha = new Map(commits.map((c) => [c.sha, c]));
  for (const c of commits) for (const p of c.parents) bySha.get(p)?.children.push(c);
  // A commit without a trailer (a contribution) takes the revision of the earliest mirror commit
  // built on it: the import marker that brought its content into Lore.
  for (const c of commits) c.rev ??= Math.min(...c.children.map((child) => child.rev));
  return commits;
}

// Newest Lore revision per path over some commits.
function newestRevByPath(commits) {
  const revs = new Map();
  for (const c of commits) {
    for (const p of c.paths) if (!(revs.get(p) >= c.rev)) revs.set(p, c.rev);
  }
  return revs;
}

// The paths the history of `tip` holds at a later Lore revision than `rev`. Later revisions sit at
// the top, with a repair of an older one possibly above them, so reading stops once a whole window
// holds none: one short `git log` when there are none at all.
const LATER_WINDOW = 32;
function laterPaths(tip, rev) {
  if (!tip) return new Set();
  for (let n = LATER_WINDOW; ; n *= 4) {
    const commits = commitsIn(tip, n);
    if (commits.length === n && commits.slice(-LATER_WINDOW).some((c) => c.rev > rev)) continue;
    return new Set(commits.filter((c) => c.rev > rev).flatMap((c) => c.paths));
  }
}

// The records of a NUL-terminated listing; one cut short is a failure.
function nulRecords(text, what) {
  if (text && !text.endsWith('\0')) throw new Error(`${what} was cut short`);
  return text.split('\0').slice(0, -1);
}

// Every file of a tree. An empty listing counts only for the empty tree.
let emptyTreeOid = null;
function lsTree(ref) {
  const tree = new Map();
  for (const record of nulRecords(git(['ls-tree', '-r', '-z', '--full-tree', ref]).stdout, 'git ls-tree')) {
    const m = record.match(/^(\d{6}) (\w+) ([0-9a-f]+)\t([^]+)$/);
    if (!m) throw new Error('git ls-tree answered with a record this script cannot read');
    tree.set(m[4], { mode: m[1], type: m[2], oid: m[3] });
  }
  if (!tree.size) {
    emptyTreeOid ??= git(['hash-object', '-t', 'tree', '--stdin'], { input: '' }).stdout.trim();
    if (git(['rev-parse', `${ref}^{tree}`]).stdout.trim() !== emptyTreeOid) throw new Error(`git ls-tree listed nothing of ${ref}`);
  }
  return tree;
}

// Blob bytes, exactly as stored: read as Buffers, no line-ending or encoding translation.
function readBlobs(oids) {
  const blobs = new Map();
  if (!oids.length) return blobs;
  const r = spawnSync('git', ['cat-file', '--batch'], { cwd: REPO_ROOT, input: `${oids.join('\n')}\n`, maxBuffer: MAX_BUFFER });
  if (r.error || r.status !== 0) throw new Error(`git cat-file failed: ${r.error?.message ?? r.stderr}`);
  let pos = 0;
  for (const oid of oids) {
    const eol = r.stdout.indexOf(0x0a, pos);
    const [got, type, size] = r.stdout.subarray(pos, Math.max(eol, pos)).toString('utf8').split(' ');
    const end = eol + 1 + Number(size);
    if (eol < 0 || got !== oid || type !== 'blob' || r.stdout[end] !== 0x0a) throw new Error(`git cat-file did not return object ${oid} in full`);
    blobs.set(oid, r.stdout.subarray(eol + 1, end));
    pos = end + 1;
  }
  return blobs;
}

// ── the private index ───────────────────────────────────────────────────────
// All index work runs on a throwaway index file: the shared one belongs to whoever uses the
// checkout, and a killed run must not leave it half moved.
let commonDirPath = null;
const commonDir = () => (commonDirPath ??= path.resolve(REPO_ROOT, git(['rev-parse', '--git-common-dir']).stdout.trim()));
const INDEX_PREFIX = 'ludion-commit-index-';
let indexes = 0;

function withIndex(work) {
  const file = path.join(commonDir(), `${INDEX_PREFIX}${process.pid}-${++indexes}`);
  try {
    return work((args, opts) => git(args, { ...opts, env: { GIT_INDEX_FILE: file } }));
  } finally {
    rmSync(file, { force: true });
  }
}

// `update-index -z --index-info` lines; a `null` entry removes the path.
let zeroOidText = null;
const zeroOid = () => (zeroOidText ??= '0'.repeat(git(['rev-parse', '--show-object-format']).stdout.trim() === 'sha256' ? 64 : 40));
function setEntries(index, entries) {
  if (!entries.length) return;
  const lines = entries.map(([p, e]) => (e ? `${e.mode} ${e.oid}\t${p}` : `0 ${zeroOid()}\t${p}`));
  index(['update-index', '-z', '--index-info'], { input: `${lines.join('\0')}\0` });
}

const readTree = (index, ref) => index(['read-tree', ...(ref ? [ref] : ['--empty'])]);
const writeTree = (index) => index(['write-tree']).stdout.trim();
const commitTree = (tree, parent, message, opts = {}) =>
  git(['commit-tree', ...(opts.sign ? ['-S'] : []), tree, ...(parent ? ['-p', parent] : []), '-F', '-'], { input: message, env: opts.env }).stdout.trim();

// ── what Lore holds ─────────────────────────────────────────────────────────
// Lore is given repo-relative names through a targets file and answers with the same.
function loreAbout(args, paths, tag) {
  if (!paths.length) return new Map();
  const dir = mkdtempSync(path.join(os.tmpdir(), 'ludion-commit-'));
  try {
    const targets = path.join(dir, 'targets.txt');
    writeFileAtomic(targets, `${paths.join('\n')}\n`);
    const r = lore(['--json', ...args, '--targets', targets], { quiet: true, timeout: LORE_TRANSFER_MS });
    return new Map(loreRecords(r.stdout, tag).map((d) => [d.path.replaceAll('\\', '/'), d]));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}
const hashesIn = (records) => new Map([...records].map(([p, d]) => [p, d.hash]));
// The hashes of working files; a path without one is missing from the result.
const hashFiles = (paths) => hashesIn(loreAbout(['file', 'hash'], paths, 'fileHash'));

// The files of a `--json repository dump`, or null unless it is whole: a cut answer reads like a
// revision with fewer files.
function dumpFiles(jsonText) {
  const files = new Set();
  for (const line of jsonText.split(/\r?\n/).filter(Boolean)) {
    let record;
    try {
      record = JSON.parse(line);
    } catch {
      return null;
    }
    if (record.tagName === 'repositoryDumpEnd') return files;
    const { name, typeData } = record.data ?? {};
    if (record.tagName === 'repositoryStateDumpNode' && !name.endsWith('/') && typeData?.startsWith('addr')) files.add(name);
  }
  return null;
}

// The files a revision holds. A failed, cut or empty answer is a failure, never "everything is gone".
const dumps = new Map();
function heldFiles(sig) {
  // All zeros names no revision, which holds nothing and which `dump` refuses.
  if (/^0+$/.test(sig)) return new Set();
  let files = dumps.get(sig);
  if (!files) {
    const r = lore(['--json', 'repository', 'dump', '--revision', sig], { quiet: true, timeout: LORE_TRANSFER_MS });
    files = dumpFiles(r.stdout);
    if (r.code !== 0 || !files?.size) throw new Error(`\`lore repository dump\` did not list revision ${sig.slice(0, 12)}`);
    dumps.set(sig, files);
  }
  return files;
}

// The hashes a revision holds; a path it does not hold is left out. Only the dump proves that.
function hashesAt(sig, paths) {
  const got = hashesIn(loreAbout(['file', 'info', '--revision', sig], paths, 'fileInfo'));
  const missing = paths.filter((p) => !got.has(p));
  const held = missing.length ? heldFiles(sig) : null;
  const unanswered = missing.filter((p) => held.has(p));
  if (unanswered.length) throw new Error(`Lore gave no hash for: ${unanswered.join(', ')}`);
  return got;
}

// What the revision `sig` no longer holds of `parentSig`, private files left out. Ignore rules do not
// count: a file the mirror holds leaves it.
function goneSince(parentSig, sig) {
  const now = heldFiles(sig);
  return [...heldFiles(parentSig)].filter((p) => !now.has(p) && !isPrivate(p, PRIVATE));
}

// A revision's parent, message and, with `delta`, the files it changed. `null` if Lore did not say.
function revisionInfo(sig, { delta = false } = {}) {
  const text = lore(['--json', 'revision', 'info', sig, ...(delta ? ['--delta'] : [])], { quiet: true }).stdout;
  // Whole only if a `complete` record follows the data; errors can follow that one.
  const lines = text.split(/\r?\n/);
  const end = lines.findIndex((l) => l.includes('"tagName":"complete"'));
  if (end < 0) return null;
  const out = lines.slice(0, end).join('\n');
  const [info] = loreRecords(out, 'revisionInfo');
  if (!info) return null;
  return {
    rev: info.revisionNumber,
    parent: info.parent?.[0],
    message: loreRecords(out, 'metadata').find((m) => m.key === 'message')?.value?.data ?? '',
    delta: loreRecords(out, 'revisionInfoDelta').filter((d) => d.flagFile !== false),
  };
}

// ── the files of a commit ───────────────────────────────────────────────────
// The paths the mirror may take: not private, not ignored.
function publicOnly(files) {
  const open = [...new Set(files)].filter((p) => !isPrivate(p, PRIVATE));
  if (!open.length) return [];
  // check-ignore refuses to run under literal pathspecs.
  // `-v -n` answers every path: source, line, pattern, path; no pattern, or a `!` one, is not ignored.
  const r = git(['check-ignore', '--no-index', '--stdin', '-z', '-v', '-n'], { may: [1], input: `${open.join('\0')}\0`, env: { GIT_LITERAL_PATHSPECS: '0' } });
  const fields = nulRecords(r.stdout, 'git check-ignore');
  if (fields.length !== open.length * 4 || open.some((p, i) => fields[i * 4 + 3] !== p)) {
    throw new Error('git check-ignore did not answer for every path');
  }
  return open.filter((p, i) => fields[i * 4 + 2] === '' || fields[i * 4 + 2].startsWith('!'));
}

// The files of a tree, or those at and under the paths of `under`.
const treeFiles = (ref, under) => {
  const files = [...lsTree(ref).keys()];
  if (!under.length) return files;
  const dirs = under.map((u) => u.replace(/\/+$/, ''));
  return files.filter((f) => dirs.some((d) => f === d || f.startsWith(`${d}/`)));
};

// The files under a folder, as the mirror last held them, pushed or not.
const mirroredUnder = (dir) => [...new Set(['HEAD', REMOTE_MAIN].filter(revParse).flatMap((ref) => treeFiles(ref, [dir])))];

function diskFiles(dir) {
  const abs = path.join(REPO_ROOT, dir);
  if (!existsSync(abs)) return [];
  return readdirSync(abs, { withFileTypes: true, recursive: true })
    .filter((e) => !e.isDirectory())
    .map((e) => path.relative(REPO_ROOT, path.join(e.parentPath, e.name)).replaceAll('\\', '/'));
}

// What a staged list adds or changes (`add`, public files only) and what it takes away (`remove`,
// any path that is not private).
// A move has both ends. An added folder says nothing: its files have their own lines.
function stagedFiles(staged) {
  const add = [];
  const remove = [];
  const gone = (p) => remove.push(...(p.endsWith('/') ? mirroredUnder(p) : [p]));
  for (const e of staged) {
    if (e.kind === 'D') gone(e.path);
    else if (e.from !== undefined) {
      gone(e.from);
      add.push(...(e.path.endsWith('/') ? diskFiles(e.path) : [e.path]));
    } else if (!e.path.endsWith('/')) add.push(e.path);
  }
  const added = publicOnly(add);
  // A removal is not filtered by the ignore rules: a file the mirror holds leaves it, ignored or not.
  return { add: added, remove: [...new Set(remove)].filter((p) => !isPrivate(p, PRIVATE) && !added.includes(p)) };
}

// The mirror entries of those files: their Lore hashes first, then git's copy of the bytes. A file
// edited after its hash was taken then differs from what Lore commits, and the comparison says so.
function prepare({ add, remove }, tip) {
  const records = loreAbout(['file', 'hash'], add, 'fileHash');
  const hashes = hashesIn(records);
  const unread = add.filter((p) => !hashes.has(p));
  // `file hash` stops at the first file it cannot read: the ones after it may be fine.
  if (unread.length) throw new Error(`Lore gave no hash for: ${unread[0]} (it stops there)`);
  const present = withIndex((index) => {
    readTree(index, tip);
    setEntries(index, remove.map((p) => [p, null]));
    if (add.length) {
      index(['-c', 'core.autocrlf=false', '-c', 'core.ignorecase=false', 'add', '-A', '--pathspec-from-file=-', '--pathspec-file-nul'], { input: add.join('\0') });
    }
    const wanted = new Set(add);
    const entries = new Map();
    for (const record of nulRecords(index(['ls-files', '-s', '-z']).stdout, 'git ls-files')) {
      const tab = record.indexOf('\t');
      const file = record.slice(tab + 1);
      if (tab < 0 || !wanted.has(file)) continue;
      const [mode, oid] = record.slice(0, tab).split(' ');
      entries.set(file, { mode, oid });
    }
    return entries;
  });
  const lost = add.filter((p) => !present.has(p));
  if (lost.length) throw new Error(`git did not take: ${lost.join(', ')}`);
  noteLineEnds(add, present, records);
  return { present, deleted: remove, hashes };
}

// Names the files whose mirror copy is not as long as Lore's: git rewrote their line ends.
function noteLineEnds(add, present, records) {
  if (!add.length) return;
  const input = `${add.map((p) => present.get(p).oid).join('\n')}\n`;
  const sizes = git(['cat-file', '--batch-check=%(objectsize)'], { input }).stdout.trim().split(/\r?\n/).map(Number);
  if (sizes.length !== add.length) throw new Error('git cat-file did not answer for every file');
  const other = add.filter((p, i) => records.get(p).size !== undefined && records.get(p).size !== sizes[i]);
  if (other.length) console.log(`commit: note: the mirror holds these files with LF line ends, Lore as they are: ${other.join(', ')}`);
}

// ── the record ──────────────────────────────────────────────────────────────
// What a run is about to publish, written before `lore commit` under `refs/ludion/pending`: a commit
// with no parent whose tree holds the public files, and whose message is JSON. A killed run is
// finished from it. The message never reaches the remote by this route: the ref is never pushed.
const PENDING = 'refs/ludion/pending';
const RECORD_IDENTITY = {
  GIT_AUTHOR_NAME: 'record',
  GIT_AUTHOR_EMAIL: 'record@users.noreply.github.com',
  GIT_COMMITTER_NAME: 'record',
  GIT_COMMITTER_EMAIL: 'record@users.noreply.github.com',
};

function writeRecord({ present, ...fields }) {
  const tree = withIndex((index) => {
    readTree(index, null);
    setEntries(index, [...present]);
    return writeTree(index);
  });
  const sha = commitTree(tree, null, JSON.stringify({ v: 1, ...fields }), { env: RECORD_IDENTITY });
  git(['update-ref', PENDING, sha]);
  return tree;
}

function readRecord(sha) {
  const text = git(['cat-file', 'commit', sha]).stdout;
  let fields;
  try {
    fields = JSON.parse(text.slice(text.indexOf('\n\n') + 2));
  } catch {
    return null;
  }
  if (fields.v !== 1) return null;
  return { ...fields, present: lsTree(sha), hashes: new Map(Object.entries(fields.hashes)) };
}

const dropRecord = () => void (revParse(PENDING) && git(['update-ref', '-d', PENDING]));

// The paths where a revision differs from what was prepared: a prepared file it holds otherwise, and
// with `changed`, a public file Lore says it changed that the mirror was not to take. What it deleted
// is `goneSince`'s to say.
function differences(sig, { present, hashes }, { changed = true } = {}) {
  const held = hashesAt(sig, [...hashes.keys()]);
  const differ = new Set([...hashes.keys()].filter((p) => held.get(p) !== hashes.get(p)));
  if (!changed) return [...differ];
  const info = revisionInfo(sig, { delta: true });
  if (!info) return [...differ, '(Lore did not list what the revision changed)'];
  const listed = info.delta.filter((d) => d.action !== 'delete' && !isPrivate(d.path, PRIVATE));
  for (const p of publicOnly(listed.map((d) => d.path))) if (!present.has(p)) differ.add(p);
  return [...differ];
}

function canaryOverTree(tree, against) {
  const r = run(process.execPath, [path.join(REPO_ROOT, 'scripts', 'privacy-canary.mjs'), '--tree', tree, ...(against ? ['--against', against] : [])]);
  if (r.code !== 0) reportCanaryFailure(r.code, ['the files to publish carry a private token (see above) — they would be public.']);
  return r.code;
}

// ── the mirror commit ───────────────────────────────────────────────────────
// Test seam: ends the process where a crash or a closed terminal could.
const KILL_AT = process.env.LUDION_COMMIT_KILL_AT;
const killAt = (point) => void (KILL_AT === point && process.kill(process.pid, 'SIGKILL'));

const MIRROR_ONLY_NOTE = 'Mirror of Lore-tracked content (Lore is the source of truth).';
const SNAPSHOT_TITLE = 'Mirror catch-up: snapshot at Lore revision';

// Whether `tip` already has this revision's own mirror commit. A repair of the same revision
// (`--mirror-only`, a catch-up) carries only some of it and does not count.
function published(tip, sig) {
  return git(['log', '--fixed-strings', `--grep=| ${sig}]`, '--format=%B%x00', tip])
    .stdout.split('\0')
    .map((body) => body.trim())
    .filter(Boolean)
    .some((body) => !body.startsWith(SNAPSHOT_TITLE) && !body.includes(MIRROR_ONLY_NOTE));
}

// Moves the mirror branch and forgets the record in one transaction, then brings the shared index
// along. Staging someone else left in it is named; the files on disk are not touched.
function moveMain(head, sha) {
  const record = revParse(PENDING);
  const staged = (ref) => nulRecords(git(['diff', '--cached', '--name-only', '-z', '--no-renames', ...(ref ? [ref] : [])]).stdout, 'git diff');
  const before = staged(head);
  const lines = [`update refs/heads/${branch} ${sha} ${head ?? zeroOid()}`, ...(record ? [`delete ${PENDING} ${record}`] : [])];
  killAt('before-main');
  git(['update-ref', '--stdin'], { input: `${lines.join('\n')}\n` });
  killAt('after-main');
  const differing = new Set(staged(sha));
  const foreign = before.filter((p) => differing.has(p));
  const read = git(['read-tree', 'HEAD'], { may: 'any' });
  if (read.code !== 0) {
    console.error(`commit: WARNING: the git index could not be moved to the new mirror commit: ${read.output.trim()}`);
  } else if (foreign.length) {
    console.error('commit: the git index held staging nobody should make by hand; it was dropped (the files on');
    console.error(`commit: disk are untouched): ${foreign.join(', ')}`);
  }
}

// `git push` of one commit built on `base`: 'ok', 'rejected' (the remote moved: rebuild and retry),
// or 'failed'. A refusal is judged by where origin/main stands, git's words differing by version.
function pushMirror(sha, base) {
  const r = run('git', ['push', '--porcelain', REMOTE, `${sha}:refs/heads/${MIRROR_BRANCH}`], { timeout: GIT_PUSH_MS });
  if (r.code === 0) return 'ok';
  if (!fetchRemote()) return 'failed';
  const tip = revParse(REMOTE_MAIN);
  // The push can land and its answer be lost.
  if (tip && git(['merge-base', '--is-ancestor', sha, tip], { may: [1] }).code === 0) return 'ok';
  return (tip ?? null) === (base ?? null) ? 'failed' : 'rejected';
}

// A held mirror commit goes on only as Lore's revision `sig` has it. For each path, the newest held
// commit that touched it: its entry if Lore holds the bytes that commit was made from, a deletion if
// Lore holds no such file, and otherwise nothing, by name. A held revision Lore cannot answer for
// leaves its paths out as `uncompared`; the current one must answer.
function gate(ours, theirRevs, mine, sig) {
  const newest = new Map();
  for (const c of ours) for (const p of c.paths) if (!(newest.get(p)?.rev >= c.rev)) newest.set(p, c);
  const entries = [];
  const stale = [];
  const uncompared = [];
  let hidden = 0;
  const wanted = [...newest].filter(([p, c]) => !(theirRevs.get(p) > c.rev));
  if (!wanted.length) return { entries, stale, hidden, uncompared };
  const current = heldFiles(sig);
  const open = new Set(publicOnly(wanted.map(([p]) => p)));
  const compare = new Map();
  for (const [p, c] of wanted) {
    if (!current.has(p)) {
      if (isPrivate(p, PRIVATE)) hidden++;
      else entries.push([p, null]);
    } else if (!open.has(p)) hidden++;
    else if (!mine.has(p) || !c.sig) stale.push(p);
    else compare.set(c.sig, [...(compare.get(c.sig) ?? []), p]);
  }
  const now = hashesAt(sig, [...compare.values()].flat());
  for (const [then, files] of compare) {
    let before;
    try {
      before = hashesAt(then, files);
    } catch (err) {
      console.error(`commit: ${err.message}`);
      uncompared.push(...files);
      continue;
    }
    for (const p of files) {
      if (before.has(p) && before.get(p) === now.get(p)) entries.push([p, mine.get(p)]);
      else stale.push(p);
    }
  }
  return { entries, stale, hidden, uncompared };
}

// Builds and publishes one mirror commit from prepared entries: nothing here reads a working file.
// The commit is written without touching HEAD or the shared index; `moveMain` moves them once the
// push is over, so a rejected push starts again from the same HEAD.
//
// A path goes on the mirror only as the current Lore revision `sig` has it, by the privacy rules as
// they are now, and only once that revision is on the server: that is what `push` says. What no longer
// fits is left out and named. `present` was compared with `sig` already.
//
// Its parent is origin/main's tip, the commits HEAD holds beyond it laid on first, unless the remote
// holds a later Lore revision of a path, which also drops that path from `entries`. While the remote
// holds contributions, or has no main under a HEAD, or does not exist, the parent is HEAD.
// The commit's text is `message` then `trailer`; `message` is used only if it was `scanned` and the
// entries change the tree, so a message about private changes is never published. `onTip` fixes the parent (--import).
//
// Returns { summary, problem?, contributions?, unchanged?, uncompared?, failed? }. A problem means the
// mirror did not reach the remote; `unchanged` and `uncompared` name what it may now be wrong about.
function finish({ present = new Map(), deleted = [], staged = [], names = paths, untrack = [], message, trailer, rev, sig, record = false, scanned = true, push, held: why = '--no-push', online, onTip = null, allowEmpty = false }) {
  const open = new Set(publicOnly([...present.keys()]));
  const lay = [...present].filter(([p]) => open.has(p));
  const gone = deleted.filter((p) => !isPrivate(p, PRIVATE));
  const privateNow = present.size - lay.length + deleted.length - gone.length;
  const drop = [...gone, ...untrack];
  const fresh = [...lay.map(([p]) => p), ...drop];
  for (let attempt = 1; ; attempt++) {
    let problem = null;
    let contributions = null;
    let remoteTip = onTip;
    let reachable = Boolean(onTip);
    if (hasOrigin && !onTip) {
      reachable = online && fetchRemote();
      if (!reachable) problem = 'unreachable';
      const state = remoteState();
      remoteTip = state.tip;
      if (state.contributions.length) {
        contributions = state.contributions;
        problem ??= 'contributions';
      }
    }
    const head = revParse('HEAD');
    if (record && remoteTip && published(remoteTip, sig)) {
      moveMain(head, remoteTip);
      return { summary: `${short(remoteTip)} (already on ${REMOTE})` };
    }
    const parent = onTip ?? (remoteTip && !contributions ? remoteTip : head);
    // Without a main on the remote, pushing a child of HEAD would publish its whole history.
    const unpublished = !remoteTip && head;

    let ours = [];
    let theirs = [];
    if (parent && parent !== head) {
      ours = head ? commitsIn(`${parent}..${head}`) : [];
      // 1: the two histories share nothing.
      const fork = head ? git(['merge-base', head, parent], { may: [1] }).stdout.trim() : '';
      theirs = commitsIn(fork ? `${fork}..${parent}` : parent);
    }
    const theirRevs = newestRevByPath(theirs);
    // Wherever HEAD is: it may already stand on a commit newer than what this one publishes.
    const later = fresh.length ? laterPaths(parent, rev) : new Set();
    const older = (p) => later.has(p);
    const left = fresh.filter(older);
    if (left.length && attempt === 1) console.log(`commit: left out, the mirror holds a newer revision of: ${left.join(', ')}`);

    const kept = ours.length ? gate(ours, theirRevs, lsTree(head), sig) : { entries: [], stale: [], hidden: 0, uncompared: [] };
    if (attempt === 1 && kept.stale.length) console.log(`commit: left out, Lore holds something else there now: ${kept.stale.join(', ')}`);
    const uncompared = kept.uncompared.length ? kept.uncompared : undefined;
    if (attempt === 1 && privateNow + kept.hidden) console.log(`commit: left out, private now: ${privateNow + kept.hidden} path(s)`);
    let unchanged;
    const { tree, held, empty } = withIndex((index) => {
      readTree(index, null);
      const empty = writeTree(index);
      readTree(index, parent);
      // The parent is then the last known tip, which can be out of date: an entry it already has is
      // not in this commit, and another clone may have changed it since.
      if (problem === 'unreachable') {
        const known = parent ? lsTree(parent) : new Map();
        const same = [
          ...drop.filter((p) => !older(p) && !known.has(p)),
          ...lay.filter(([p, e]) => !older(p) && known.get(p)?.oid === e.oid && known.get(p)?.mode === e.mode).map(([p]) => p),
        ];
        if (same.length) unchanged = same;
      }
      setEntries(index, kept.entries);
      const held = writeTree(index);
      setEntries(index, [...drop.filter((p) => !older(p)).map((p) => [p, null]), ...lay.filter(([p]) => !older(p))]);
      return { tree: writeTree(index), held, empty };
    });
    const parentTree = parent ? git(['rev-parse', `${parent}^{tree}`]).stdout.trim() : empty;
    if (!allowEmpty && tree === parentTree && !ours.length) {
      dropRecord();
      const skipped = `skipped — ${fresh.length ? 'git tree already matches' : 'every path is private (Lore-only)'}`;
      // Nothing is held then, so only `unchanged` is left to say.
      return { summary: skipped, problem: problem === 'unreachable' ? null : problem, contributions, unchanged };
    }
    if (parent && !values.force) {
      const left = lsTree(tree);
      const announced = new Set([...staged, ...untrack]);
      for (const c of ours) {
        const then = lsTree(c.sha);
        for (const p of c.paths) if (!then.has(p)) announced.add(p);
      }
      const excess = [...lsTree(parent).keys()].filter((p) => !left.has(p) && !announced.has(p));
      if (excess.length > DELETION_LIMIT) {
        refuseDeletions(excess, new Set(drop), fresh, names);
        dropRecord();
        return { summary: 'FAILED', failed: true, excess: true };
      }
    }
    const code = canaryOverTree(tree, parent);
    if (code === 1) {
      dropRecord();
      return { summary: 'FAILED', failed: true };
    }
    // Any other code scanned nothing, which says nothing about the files: the record stays.
    if (code !== 0) throw new Error('the privacy canary gave no answer, so the mirror took nothing');

    const carried = [];
    const seen = new Set([sig]);
    for (const c of [...ours].reverse()) {
      for (const t of c.trailers) {
        if (!seen.has(t.sig)) carried.push(t.text);
        seen.add(t.sig);
      }
    }
    const body = allowEmpty || (scanned && tree !== held) ? message : 'Mirror catch-up: earlier changes that had not reached the remote';
    const full = [`${body}\n\n${trailer}`, ...carried.map((t) => `Also carries: ${t}`)].join('\n');
    // Cleaned as `git commit -m` cleans a message.
    const text = git(['stripspace'], { input: full }).stdout;
    // A public change can come out of a commit that named only private paths.
    requireNoreplyIdentity('The git mirror took nothing.');
    const sha = commitTree(tree, parent, text, { sign: git(['config', '--bool', 'commit.gpgsign'], { may: [1] }).stdout.trim() === 'true' });

    if (!push || !hasOrigin || !reachable || unpublished || (contributions && !onTip)) {
      moveMain(head, sha);
      const how = !hasOrigin || problem ? '(local)' : `(not pushed, ${why})`;
      return { summary: `${short(sha)} ${how}`, problem, contributions, unchanged, uncompared };
    }
    killAt('before-git-push');
    const pushed = pushMirror(sha, parent);
    killAt('after-git-push');
    if (pushed === 'rejected' && !onTip && attempt < PUSH_ATTEMPTS) {
      console.log(`commit: mirror push rejected — ${REMOTE}/${MIRROR_BRANCH} moved; rebuilding on its new tip`);
      continue;
    }
    moveMain(head, sha);
    if (pushed === 'ok') return { summary: `${short(sha)} (pushed)`, uncompared };
    return { summary: `${short(sha)} (NOT pushed)`, problem: pushed, uncompared };
  }
}

// `finish`, a failure of one of its steps reported as a failed mirror commit. The record, if any,
// stays for the next run.
function finishOrReport(args) {
  try {
    return finish(args);
  } catch (err) {
    console.error(`commit: ${oneLine(err)}`);
    return { summary: 'FAILED', failed: true, thrown: true };
  }
}

function readOptional(rel) {
  const file = path.join(REPO_ROOT, rel);
  return existsSync(file) ? readFileSync(file, 'utf8') : '';
}

// ── the ignore files ────────────────────────────────────────────────────────
const isIgnoreFile = (f) => f === '.loreignore' || f === '.gitignore' || f.endsWith('/.gitignore');

// They decide what is public, so the disk's must be Lore's: every one revision `sig` holds is on
// disk as held, unless this commit names it (`named` null: the whole tree). Then the rules are read.
function requireLoreIgnores(sig, named, undo = () => {}) {
  const files = [...heldFiles(sig)].filter((f) => isIgnoreFile(f) && foreignStaged([{ path: f }], named).length);
  const held = hashesAt(sig, files);
  const disk = hashFiles(files.filter((f) => existsSync(path.join(REPO_ROOT, f))));
  const other = files.filter((f) => !disk.get(f) || disk.get(f) !== held.get(f));
  if (other.length) {
    for (const f of other) console.error(`commit: \`${f}\` on disk is not what Lore holds; it decides what becomes public.`);
    console.error(`commit: Whoever edits it: commit it alone first. Nobody does: restore it with \`lore file reset ${other.join(' ')}\`.`);
    console.error('commit: Nothing was committed.');
    undo();
    process.exit(2);
  }
  PRIVATE = readPrivate();
}

const isRootRules = (f) => f === '.gitignore' || f === '.loreignore';

// The private paths of the rules the newest mirror commit holds.
function mirroredRules() {
  const tip = revParse(REMOTE_MAIN) ?? revParse('HEAD');
  const ref = tip && newestMirrorCommit(tip);
  if (!ref) return [];
  const tree = lsTree(ref);
  const oids = ['.gitignore', '.loreignore'].map((f) => tree.get(f)?.oid);
  const blobs = readBlobs(oids.filter(Boolean));
  const [gitignore, loreignore] = oids.map((oid) => (oid ? blobs.get(oid).toString('utf8') : ''));
  return privatePaths(gitignore, loreignore);
}

// What the rules `now` open of those, if `files` (what the run would publish or change) make it
// matter: a root ignore file among them, or a file the old rules alone keep private. Else nothing.
function madePublic(files, now = PRIVATE) {
  const old = mirroredRules();
  const opened = old.filter((p) => !isPrivate(p, now));
  const matters = opened.length && files.some((f) => isRootRules(f) || (isPrivate(f, old) && !isPrivate(f, now)));
  return matters ? opened : [];
}

const openedLine = (opened) => `this run makes private paths public: ${opened.map((p) => `/${p}`).join(', ')}`;

// For a run another guard refuses first.
function noteOpened(opened) {
  if (opened.length) console.error(`commit: also, ${openedLine(opened)} (that takes --make-public).`);
}

// Exit 2 unless the user asked for it.
function requireMakePublic(opened, outcome, undo = () => {}) {
  if (!opened.length) return;
  if (values['make-public']) {
    console.log(`commit: --make-public: ${openedLine(opened)}`);
    return;
  }
  console.error(`commit: refusing — ${openedLine(opened)}`);
  console.error(`commit: if that is meant, pass --make-public. ${outcome}`);
  undo();
  process.exit(2);
}

// What the mirror may now be wrong about, with the repair. True if there is any.
function reportDoubts({ unchanged, uncompared }) {
  if (unchanged) {
    console.error(`\ncommit: ${REMOTE} is unreachable, and its last known state already has these files. If another clone`);
    console.error(`commit: changed them there meanwhile, the mirror keeps that version: when ${REMOTE} is back, run:`);
    printMirrorRepair(unchanged);
  }
  if (uncompared) {
    console.error(`\ncommit: could not be compared with what Lore holds now, so left out of the mirror: ${uncompared.join(', ')}`);
    console.error('commit: publish them with:');
    printMirrorRepair(uncompared);
  }
  return Boolean(unchanged || uncompared);
}

// True if the run must not pass unnoticed.
function reportMirrorProblem(result) {
  const held = reportHeld(result);
  return reportDoubts(result) || held;
}

function reportHeld({ problem, contributions, rev }) {
  if (!problem) return false;
  if (problem === 'lore-unpushed') {
    console.error(`\ncommit: revision ${rev} is not on the server (or the server is unreachable), so the mirror commit is`);
    console.error('commit: held: run `lore push`, then any commit carries it. Exiting non-zero so this cannot pass unnoticed.');
    return true;
  }
  const reason = {
    unreachable: `${REMOTE} was unreachable, so the mirror commit is held locally.`,
    contributions: `${REMOTE}/${MIRROR_BRANCH} gained contributions while Lore committed, so the mirror commit is held locally.`,
    rejected: `${PUSH_ATTEMPTS} mirror pushes were rejected (${REMOTE}/${MIRROR_BRANCH} kept moving).`,
    failed: 'the mirror push failed (see above).',
  }[problem];
  console.error(`\ncommit: Lore is committed, but the git mirror did NOT reach ${REMOTE}: ${reason}`);
  if (problem === 'unreachable') printRemoteError();
  if (contributions) printContributions(contributions);
  if (problem === 'contributions') {
    console.error('commit: run `node scripts/commit.mjs --import` — its import marker carries the held commit.');
  } else {
    console.error('commit: the next run collapses the local mirror commit into its own and pushes it.');
  }
  console.error('commit: Exiting non-zero so this cannot pass unnoticed.');
  return true;
}

// How to mirror what Lore holds and the mirror does not. --mirror-only refuses private paths.
function printMirrorRepair(named = paths, { force = false } = {}) {
  const flag = force ? ' --force' : '';
  if (!named.length) {
    console.error('commit:   node scripts/mirror-gap.mjs --paths-file <file>');
    console.error(`commit:   node scripts/commit.mjs --mirror-only "<message>" --paths-file <file>${flag}`);
    return;
  }
  const open = named.filter((p) => !isPrivate(p, PRIVATE));
  if (!open.length) console.error('commit:   nothing: every path is private, so the mirror takes none of it.');
  else console.error(`commit:   node scripts/commit.mjs --mirror-only "<message>" ${open.map((p) => JSON.stringify(p)).join(' ')}${flag}`);
}

const FILE_LIMIT = 500;
// Files that may leave the mirror in one commit without having been staged as deleted.
const DELETION_LIMIT = 50;

// Says why nothing is published. `deleting` are this run's own deletions, anything else in `excess`
// coming from a held commit; `own` is all the run was to publish, none of which is on the mirror.
function refuseDeletions(excess, deleting, own, names) {
  console.error(`\ncommit: ${excess.length} files would leave the mirror without having been staged as deleted, over the`);
  console.error(`commit: ${DELETION_LIMIT}-file limit. Nothing was published (what Lore committed, it holds):`);
  for (const p of excess.slice(0, 10)) console.error(`commit:   ${p}`);
  console.error('commit: check what they are (`node scripts/mirror-gap.mjs`). If they must go:');
  if (!excess.some((p) => deleting.has(p))) {
    console.error('commit: the next commit with --force carries them.');
    if (own.length) {
      console.error('commit: the files of this run are not on the mirror either; this publishes them and those:');
      printMirrorRepair(own, { force: true });
    }
    return;
  }
  const folders = excess.map((p) => (p.includes('/') ? p.slice(0, p.lastIndexOf('/')) : p));
  printMirrorRepair([...new Set([...names, ...own, ...folders])], { force: true });
}

// The mirror commit for what Lore's current revision holds under `named` (`null`: the whole tree),
// without committing: --mirror-only, and the catch-up when Lore has nothing to commit. A file Lore
// lists as changed has no revision to mirror and is left alone.
function mirrorFromLore({ named, message, rev, sig, online, push }) {
  const scope = named?.map((p) => p.replaceAll('\\', '/').replace(/^\.(?:\/|$)/, '').replace(/\/+$/, ''));
  const under = (f, p) => p === '' || f === p || f.startsWith(`${p}/`);
  const inScope = (f) => !scope || scope.some((p) => under(f, p));

  // A clone behind cannot know what Lore holds now; a revision the server has not is not published.
  const sync = parseSyncState(lore(['--json', 'status'], { quiet: true }).stdout);
  if (sync === 'behind') {
    console.error('commit: this clone is behind the Lore server: run `lore sync` first. Nothing was mirrored.');
    process.exit(2);
  }
  const unsent = push && (sync === 'ahead' || sync === 'unavailable');
  if (push && !unsent && sync !== 'in-sync') {
    console.error(`commit: the branch ${sync === 'diverged' ? 'has diverged from the Lore server' : 'stands in a state `lore status` does not explain'}. Nothing was mirrored.`);
    console.error('commit: load the `lore-merge` skill first (.claude/skills/lore-merge/SKILL.md).');
    process.exit(2);
  }

  const dirty = parseLoreStatus(scanStatus(named ?? []))
    .flatMap((c) => c.path.split(' -> '));
  const isDirty = (f) => dirty.some((d) => (d.endsWith('/') ? f.startsWith(d) : f === d));
  let held;
  try {
    held = heldFiles(sig);
  } catch (err) {
    console.error(`commit: ${err.message}; nothing was mirrored.`);
    process.exit(1);
  }
  // Nothing is committed here, so no file is exempt.
  requireLoreIgnores(sig, []);

  if (hasOrigin && online) fetchRemote();
  const tip = revParse(REMOTE_MAIN) ?? revParse('HEAD');
  // Pushed or held: a held commit's file that Lore has since deleted must not be laid on again.
  const mirrored = [...new Set([tip, revParse('HEAD')].filter(Boolean).flatMap((ref) => treeFiles(ref, [])))];
  const add = publicOnly([...held].filter((f) => inScope(f) && !isDirty(f)));
  const remove = mirrored.filter((f) => inScope(f) && !held.has(f) && !isDirty(f) && !isPrivate(f, PRIVATE));
  const skipped = named?.filter((p, i) => isPrivate(p, PRIVATE) || (![...add, ...remove].some((f) => under(f, scope[i]))));
  if (skipped?.length) console.log(`commit: mirror skips ${skipped.length} path(s) with nothing public to mirror: ${skipped.join(', ')}`);

  let prepared;
  let again;
  let differ;
  try {
    prepared = prepare({ add, remove }, tip);
    // No `lore commit` follows, which would tell an edit made during `git add`: hash again.
    again = hashFiles(add);
    differ = new Set(differences(sig, prepared, { changed: false }));
  } catch (err) {
    console.error(`commit: the mirror commit could not be prepared, so nothing was mirrored: ${err.message}`);
    process.exit(1);
  }
  const before = tip ? lsTree(tip) : new Map();
  const changed = [...add.filter((p) => before.get(p)?.oid !== prepared.present.get(p).oid), ...remove.filter((p) => before.has(p))];
  const opened = madePublic(changed);
  if (changed.length > FILE_LIMIT && !values.force) {
    noteOpened(opened);
    console.error(`commit: ${changed.length} files to publish, over the ${FILE_LIMIT}-file guard. Nothing was mirrored.`);
    console.error('commit: check what they are (`node scripts/mirror-gap.mjs`), then pass --force with --mirror-only.');
    process.exit(2);
  }
  requireMakePublic(opened, 'Nothing was mirrored.');
  for (const p of add) if (again.get(p) !== prepared.hashes.get(p)) differ.add(p);
  if (differ.size) {
    console.error(`commit: these files do not hold what Lore revision ${rev} holds, so nothing was mirrored:`);
    for (const p of differ) console.error(`commit:   ${p}`);
    process.exit(1);
  }
  // Only --mirror-only untracks the private paths the mirror still holds.
  const untrack = values['mirror-only'] ? mirrored.filter((f) => isPrivate(f, PRIVATE)) : [];
  const result = finishOrReport({
    present: prepared.present,
    deleted: prepared.deleted,
    untrack,
    message,
    trailer: `[lore ${rev} | ${sig}]`,
    rev: Number(rev),
    sig,
    online,
    push: push && !unsent,
    held: unsent ? 'the Lore revision is not on the server' : '--no-push',
  });
  // Every file in scope is read here, most of them unchanged: the repair names what was asked for.
  if (result.unchanged) result.unchanged = named ?? [];
  if (unsent && !result.failed && !result.summary.startsWith('skipped')) return { ...result, problem: 'lore-unpushed', rev };
  return result;
}

// Nothing new for Lore, but manual lore commits may have left the git mirror behind: catch it
// up to the current revision with one snapshot commit (the given message is not used).
function catchUpMirror(online, named) {
  const { rev: curRev, local: curSig } = loreState();
  const catchUp =
    `${SNAPSHOT_TITLE} ${curRev}\n\n` +
    'Collapses Lore-native commits made since the last mirror (Lore is the\n' +
    'source of truth); see `lore history` for the individual revisions.';
  const result = mirrorFromLore({ named: named.length ? named : null, message: catchUp, rev: curRev, sig: curSig, online, push: !values['no-push'] });
  if (result.summary.startsWith('skipped')) {
    console.log(`commit: nothing to commit — tree and git mirror both match Lore revision ${curRev}`);
    reportMirrorProblem(result);
    process.exit(1);
  }
  if (result.failed && result.excess) process.exit(1);
  if (result.failed) {
    console.error('commit: git catch-up commit failed — repair it with:');
    printMirrorRepair();
    process.exit(1);
  }
  console.log(`\nLore revision ${curRev} (unchanged) · git mirror caught up: ${result.summary}`);
  process.exit(reportMirrorProblem(result) ? 1 : 0);
}

// ── a killed run ────────────────────────────────────────────────────────────
// How far back the revision of a record is looked for.
const RECOVER_DEPTH = 50;
// How long after a record was written its `lore commit` is waited for: that process can outlive the run.
const ORPHAN_WAIT_MS = Number(process.env.LUDION_COMMIT_ORPHAN_WAIT_MS ?? 15_000);
const sleep = (ms) => void Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

// Finishes what a killed run recorded, or drops the record. It is kept for a later run only when
// something gave no answer or the address is wrong.
function recover() {
  const pending = revParse(PENDING);
  if (!pending) return;
  // A failure that is not about the record keeps it: a wrong answer now says nothing about it.
  try {
    finishRecorded(pending);
  } catch (err) {
    console.error(`commit: ${oneLine(err)}`);
    console.error('commit: an earlier run was interrupted; its record stays and the next run finishes it.');
    console.error(`commit: (if that never works: git update-ref -d ${PENDING}, then \`node scripts/mirror-gap.mjs\`)`);
    process.exit(1);
  }
}

function finishRecorded(pending) {
  let state = loreState();
  // The preflight refuses a merge; the record waits for it to be resolved.
  if (state.pendingMerge || state.conflicts) return;
  const record = readRecord(pending);
  // `files` is what the repair covers, `named` what the reason is about.
  const giveUp = (why, files, { found = true, named = files } = {}) => {
    console.error(`commit: an earlier run was interrupted, and its mirror commit cannot be finished: ${why}`);
    for (const p of named) console.error(`commit:   ${p}`);
    console.error(found ? 'commit: repair it with:' : 'commit: if `lore history` shows it, repair with:');
    printMirrorRepair(files);
    if (!found) console.error('commit: if not, nothing was committed: commit again.');
    dropRecord();
  };
  if (!record) return giveUp('its record cannot be read.', []);
  if (state.local === record.baseSig) {
    const until = Number(git(['log', '-1', '--format=%ct', pending]).stdout.trim()) * 1000 + ORPHAN_WAIT_MS;
    if (Date.now() < until) {
      console.log(`commit: an earlier run was interrupted around its \`lore commit\`; waiting up to ${Math.ceil((until - Date.now()) / 1000)} s in case that still runs.`);
      while (Date.now() < until && loreState().local === record.baseSig) sleep(1000);
    }
    state = loreState();
    if (state.local === record.baseSig) {
      console.log('commit: an earlier run was interrupted before its `lore commit`; unstaging what it left.');
      const left = new Set(record.staged);
      // A folder goes only if nothing of anyone else's is staged under it.
      const shared = (dir) => dir.endsWith('/') && state.staged.some((e) => e.path !== dir && e.path.startsWith(dir) && !left.has(e.path));
      const mine = state.staged.flatMap((e) => [e.path, ...(e.from ? [e.from] : [])]).filter((p) => left.has(p) && !shared(p));
      if (mine.length && lore(['unstage', ...mine], { quiet: true }).code !== 0) throw new Error('`lore unstage` failed');
      // It can have landed while this unstaged.
      state = loreState();
      if (state.local === record.baseSig) {
        dropRecord();
        return;
      }
    }
  }
  let sig = state.local;
  let rev = null;
  // All zeros is what a first revision follows.
  for (let i = 0; i < RECOVER_DEPTH && sig && !/^0+$/.test(sig) && rev === null; i++) {
    const info = revisionInfo(sig);
    if (!info) throw new Error(`\`lore revision info\` did not describe revision ${sig.slice(0, 12)}`);
    if (info.parent === record.baseSig && info.message.trim() === record.message.trim()) rev = info.rev;
    else sig = info.parent;
  }
  // All the run was to publish: none of it is on the mirror.
  const planned = [...record.present.keys(), ...record.deleted];
  if (rev === null) return giveUp('its Lore revision is not among the latest.', planned, { found: false });
  const differ = differences(sig, record);
  const deleted = goneSince(record.baseSig, sig);
  if (differ.length) return giveUp('Lore holds other bytes than the run prepared.', planned, { named: differ });
  const files = [...new Set([...record.present.keys(), ...deleted])];

  // Before anything is published; a refusal keeps the record.
  if (files.length || holdsMirrorCommits()) requireNoreplyIdentity();
  if (record.push && parseSyncState(lore(['--json', 'status'], { quiet: true }).stdout) === 'ahead') {
    if (lore(['push'], { timeout: LORE_TRANSFER_MS }).code !== 0) console.error('commit: WARNING: `lore push` failed (see above).');
  }
  console.log(`commit: finishing the mirror commit of an earlier run, interrupted after Lore revision ${rev}: "${record.message.split(/\r?\n/)[0]}".`);
  console.log('commit: it is held for the run that follows, which names it in an `Also carries` line.');
  // Nothing is published here: this runs before the sync, so it cannot know what Lore holds now.
  const result = finish({
    present: record.present,
    deleted,
    message: mirrorText(record.message),
    trailer: `[lore ${rev} | ${sig}]`,
    rev,
    sig,
    record: true,
    staged: record.deleted,
    // The run that follows did not make these files: its paths do not belong in a repair.
    names: [],
    scanned: record.scanned,
    push: false,
    held: 'held for the run that follows',
    online: true,
  });
  if (result.failed && !result.excess) giveUp('see above.', files);
  else if (result.failed) return;
  else {
    console.log(`commit: git mirror: ${result.summary}`);
    // Only what the record's going would lose; the rest is the following run's to report.
    reportDoubts(result);
  }
}

const mirrorText = (message) => `${message.trimEnd()}\n\nMirror of the Lore-native commit (Lore is the source of truth).`;

// ── a commit ────────────────────────────────────────────────────────────────
function commitFlow() {
  // A commit whose every path is private needs no scan: its message is never published (finish).
  const allPrivate = paths.length > 0 && paths.every((p) => isPrivate(p, PRIVATE));
  if (!allPrivate) canaryOverMessage(message);

  let online = false;
  if (hasOrigin) {
    online = fetchRemote();
    if (!online) {
      console.error(`commit: WARNING: ${REMOTE} is unreachable — committing to Lore anyway; the mirror commit`);
      console.error('commit: stays local and the next run carries it.');
    } else {
      const { tip, contributions } = remoteState();
      if (!allPrivate) refuseUnpublishedHistory(tip);
      if (contributions.length) {
        console.error(`commit: refusing to commit — ${REMOTE}/${MIRROR_BRANCH} holds contributions Lore has not imported:`);
        printContributions(contributions);
        console.error('commit: import them first (nothing was staged): node scripts/commit.mjs --import');
        process.exit(2);
      }
    }
  }

  if (!allPrivate || holdsMirrorCommits()) requireNoreplyIdentity();

  const named = paths.length ? paths : null;
  let ready;
  for (let attempt = 1; !ready; attempt++) ready = stageAndRecord(named, online, attempt, !allPrivate);
  const { prepared, baseSig } = ready;

  killAt('before-lore-commit');
  const commit = lore(['commit', message]);
  committed = commit.code === 0;
  if (commit.code !== 0) {
    dropRecord();
    unstageOwn(named);
    if (commit.output.includes('Nothing staged for commit')) catchUpMirror(online, paths); // exits
    process.exit(commit.code);
  }
  killAt('after-lore-commit');
  const { rev, sig } = parseLoreCommit(commit.output);
  if (!rev || !sig) {
    console.error('commit: Lore committed, but its revision/signature could not be parsed from the');
    const mirrorable = !paths.length || paths.some((p) => !isPrivate(p, PRIVATE));
    console.error(`commit: output above, so nothing was pushed or mirrored. Run \`lore push\`${mirrorable ? ', then:' : '.'}`);
    if (mirrorable) printMirrorRepair();
    process.exit(1);
  }

  // Without Lore's answer the record stays, and the next run finishes the mirror commit.
  let differ = [];
  let deleted = [];
  let unchecked = null;
  try {
    differ = differences(sig, prepared);
    deleted = goneSince(baseSig, sig);
  } catch (err) {
    unchecked = err.message;
  }
  if (differ.length) dropRecord();
  // A failed push used to warn and carry on, which is how one stale-parent commit became two: the
  // next run happily authored another revision on the same unpushed base. The mirror commit below is
  // then held, not pushed, and the exit code is loud.
  let pushed = false;
  let pushFailed = false;
  if (values['no-push']) {
    console.log('commit: push skipped (--no-push); remember `lore push` — CI and backups only see the server');
  } else {
    killAt('before-lore-push');
    pushed = lore(['push'], { timeout: LORE_TRANSFER_MS }).code === 0;
    pushFailed = !pushed;
    killAt('after-lore-push');
  }
  if (differ.length) {
    console.error('\ncommit: these files differ between what was prepared for the mirror and what Lore committed');
    console.error('commit: (edited while this run was committing?):');
    for (const p of differ) console.error(`commit:   ${p}`);
    console.error(`commit: Lore revision ${rev} is ${pushed ? 'committed and pushed' : 'committed, NOT pushed'}; the git mirror took NONE of it. Repair it with:`);
    printMirrorRepair();
    process.exit(1);
  }

  if (unchecked) {
    console.error(`\ncommit: Lore revision ${rev} is ${pushed ? 'committed and pushed' : 'committed, NOT pushed'}, but Lore could not say what it holds: ${unchecked}`);
    console.error('commit: the git mirror took NONE of it; the next run finishes it.');
    process.exit(1);
  }

  const mirror = finishOrReport({
    present: prepared.present,
    deleted,
    staged: prepared.deleted,
    message: mirrorText(message),
    trailer: `[lore ${rev} | ${sig}]`,
    rev: Number(rev),
    sig,
    record: true,
    scanned: !allPrivate,
    // A revision the server has not is not published.
    push: pushed,
    held: pushFailed ? 'the Lore push failed' : '--no-push',
    online,
  });
  if (mirror.thrown && revParse(PENDING)) {
    console.error('commit: Lore is committed and authoritative; the record of this run stays, and the next run');
    console.error('commit: finishes the mirror commit. If it cannot, repair it with:');
    printMirrorRepair();
  } else if (mirror.failed && !mirror.excess) {
    console.error('commit: git mirror commit failed — Lore is committed and authoritative, but the mirror');
    console.error('commit: holds none of this commit. Repair it with:');
    printMirrorRepair();
  }

  console.log(`\nLore revision ${rev}${pushed ? ' (pushed)' : ' (LOCAL ONLY)'} · git mirror: ${mirror.summary}`);

  if (pushFailed) {
    console.error('\ncommit: the commit LANDED but the push did NOT — the server, CI and every other');
    console.error('commit: machine cannot see it. Do not stack another commit on top: run `lore push`');
    console.error('commit: once the server is reachable, or `lore sync` first if it reports a');
    console.error('commit: divergence — that sync is a real merge: load the `lore-merge` skill');
    console.error('commit: (.claude/skills/lore-merge/SKILL.md) before it. Exiting non-zero so this cannot pass unnoticed.');
  }
  const mirrorProblem = reportMirrorProblem(mirror);
  if (pushFailed || mirrorProblem || mirror.failed) process.exit(1);
}

// What a normal commit says about the private paths it passes by.
function announcePrivate(named, tip) {
  if (!PRIVATE.length) return;
  const skipped = (named ?? []).filter((p) => isPrivate(p, PRIVATE));
  if (skipped.length) console.log(`commit: mirror skips ${skipped.length} Lore-only path(s): ${skipped.join(', ')}`);
  const open = named?.filter((p) => !isPrivate(p, PRIVATE));
  const left = tip ? PRIVATE.filter((q) => (!open || open.some((p) => overlaps(q, [p]))) && treeFiles(tip, [q]).length) : [];
  if (left.length) console.log(`commit: mirror leaves out private content under: ${left.join(', ')}`);
}

// Everything before `lore commit`: stage, prepare the mirror entries, record them and scan them.
// Every exit leaves nothing of this commit's staged and no record. `null` asks to start over,
// after the server moved.
function stageAndRecord(named, online, attempt, scanned) {
  // --all with nothing to commit only catches the mirror up, which unpushed work does not forbid.
  // Any change line counts, a move's `V old -> new` included.
  const gateUnpushed = () => !values.all || /^[A-Z] .+/m.test(scanStatus(paths));
  lorePreflight(named, { gateUnpushed });
  const base = loreState();
  requireLoreIgnores(base.local, named);

  // `--scan` in both forms: without it, directory paths stage only files already marked dirty via
  // `lore dirty` — edits made externally (i.e. all of ours) are invisible and stage nothing.
  const stage = lore(['stage', '--scan', ...(paths.length ? paths : ['.'])]);
  if (stage.code !== 0) {
    if (/case mismatch/i.test(stage.output)) {
      console.error('commit: Lore cannot commit a change of letter case only: rename the file through another name, in two commits.');
    }
    unstageOwn(named);
    process.exit(stage.code);
  }
  const undo = () => {
    try {
      dropRecord();
    } catch (err) {
      console.error(`commit: WARNING: ${oneLine(err)}`);
    }
    unstageOwn(named);
  };
  const refuse = (code, ...lines) => {
    for (const l of lines) console.error(`commit: ${l}`);
    undo();
    process.exit(code);
  };
  try {
    return recordStaged({ stage, named, online, attempt, scanned, base, undo, refuse });
  } catch (err) {
    return refuse(2, oneLine(err), 'nothing was committed.');
  }
}

// What `stageAndRecord` does with a staged set; a throw in here undoes it.
function recordStaged({ stage, named, online, attempt, scanned, base, undo, refuse }) {
  const state = loreState();
  refuseForeignStaged(state, named, true);

  // A staged set this large is an ignore-rule hole far more often than an intended commit: the run
  // that motivated this guard staged 4961 files out of a nested `.build/` no rule covered. Counted
  // from lore's own summary line rather than a dry run, because `lore stage --dry-run` stages anyway.
  const stagedCount = parseStagedCount(stage.output);
  if (stagedCount === null) {
    console.error(`commit: ${stage.output.trim().split(/\r?\n/).slice(0, 5).join('\ncommit: ')}`);
    refuse(2, 'could not read how many files were staged; refusing rather than skipping the bulk guard.');
  }
  const stagedPaths = state.staged.flatMap((e) => [e.path, ...(e.from ? [e.from] : [])]);
  if (stagedCount > FILE_LIMIT && !values.force) {
    PRIVATE = readPrivate();
    noteOpened(madePublic(stagedPaths));
    refuse(
      2,
      `${stagedCount} files staged, over the ${FILE_LIMIT}-file guard.`,
      'that is usually a build directory or generated tree an ignore rule misses',
      '(check .gitignore AND .loreignore — lore reads only the root .loreignore,',
      'so a rule added to one must be mirrored into the other by hand).',
      'unstaging so the workspace is left as it was found; name explicit paths,',
      'or pass --force if a change this wide really is intended.',
    );
  }
  if (!state.staged.length) {
    if (stagedCount) refuse(2, `Lore staged ${stagedCount} files but \`lore status\` lists none; refusing.`);
    catchUpMirror(online, paths); // exits
  }
  // What `lore stage` took can hold other rules than the ones read before it.
  PRIVATE = readPrivate();
  const files = stagedFiles(state.staged);
  requireMakePublic(madePublic([...stagedPaths, ...files.add]), 'Nothing was committed.', undo);

  const listed = (entries) => JSON.stringify(entries.map((e) => `${e.kind} ${e.from ?? ''} ${e.path}`).sort());
  let prepared;
  let tree;
  try {
    const tip = revParse(REMOTE_MAIN) ?? revParse('HEAD');
    if (attempt === 1) announcePrivate(named, tip);
    prepared = prepare(files, tip);
    tree = writeRecord({
      present: prepared.present,
      message,
      baseSig: base.local,
      scanned,
      // For the repair of a record that cannot be finished.
      deleted: prepared.deleted,
      hashes: Object.fromEntries(prepared.hashes),
      push: !values['no-push'],
      staged: stagedPaths,
    });
  } catch (err) {
    refuse(2, `the mirror commit could not be prepared, so nothing was committed: ${err.message}`);
  }
  if (prepared.present.size) {
    const code = canaryOverTree(tree);
    if (code !== 0) refuse(code, 'nothing was committed.');
  }
  if (listed(loreState().staged) !== listed(state.staged)) {
    refuse(2, 'the staged files changed while this run prepared them. Nothing was committed.');
  }
  requireLoreIgnores(base.local, named, undo);
  const moved = requirePushed(base.rev, undo);
  if (!moved) return { prepared, baseSig: base.local };
  undo();
  if (attempt >= PUSH_ATTEMPTS) refuse(2, `the server moved ${PUSH_ATTEMPTS} times while this run prepared. Nothing was committed.`);
  console.log('commit: the server moved while this run prepared — starting over.');
  return null;
}

// ── --mirror-only ───────────────────────────────────────────────────────────
// The mirror commit alone, for paths Lore already holds. The trailer names the current revision.
function mirrorOnlyFlow() {
  const inPrivate = paths.filter((p) => isPrivate(p, PRIVATE));
  if (inPrivate.length) {
    console.error(`commit: --mirror-only refuses private paths (${PRIVATE.join(', ')}); they are Lore-only:`);
    for (const p of inPrivate) console.error(`commit:   ${p}`);
    process.exit(2);
  }
  requireNoreplyIdentity();
  canaryOverMessage(message);

  const state = loreState();
  if (state.pendingMerge || state.conflicts) {
    console.error('commit: a merge is pending in this workspace — refusing to mirror over it.');
    mergeRecipe();
    process.exit(2);
  }
  // A path with uncommitted Lore changes has no revision to mirror: the snapshot would publish bytes
  // the trailer's revision does not hold.
  const status = scanStatus(paths);
  const dirty = parseLoreStatus(status).filter((c) => overlaps(c.path, paths));
  if (dirty.length) {
    console.error('commit: --mirror-only refuses paths Lore reports as changed (commit them with Lore first):');
    for (const c of dirty) console.error(`commit:   ${c.kind} ${c.path}`);
    process.exit(2);
  }

  let online = false;
  if (hasOrigin) {
    online = fetchRemote();
    if (online) {
      const { tip, contributions } = remoteState();
      refuseUnpublishedHistory(tip);
      if (contributions.length) {
        console.error(`commit: refusing — ${REMOTE}/${MIRROR_BRANCH} holds contributions Lore has not imported:`);
        printContributions(contributions);
        console.error('commit: import them first (nothing was staged): node scripts/commit.mjs --import');
        process.exit(2);
      }
    }
  }

  const mirrorMessage = `${message.trimEnd()}\n\n${MIRROR_ONLY_NOTE}`;
  const mirror = mirrorFromLore({ named: paths, message: mirrorMessage, rev: state.rev, sig: state.local, online, push: !values['no-push'] });
  console.log(`\nLore revision ${state.rev} (unchanged) · git mirror: ${mirror.summary}`);
  const problem = reportMirrorProblem(mirror);
  if (problem || mirror.failed) process.exit(1);
}

function stopUnpushedImport(rev) {
  console.error(`\ncommit: the import LANDED as Lore revision ${rev} but the push did NOT — no machine can see it.`);
  console.error('commit: run `lore push` once the server is reachable (`lore sync` first on a divergence),');
  console.error('commit: then `node scripts/commit.mjs --import` again to publish the import marker.');
  console.error('commit: Exiting non-zero so this cannot pass unnoticed.');
  process.exit(1);
}

// ── --import ────────────────────────────────────────────────────────────────
// What `to` changes of `from`, as `git diff --raw` says it: `after` is null only for a `D` record.
// An empty answer counts only if the two trees are one.
function rawChanges(from, to) {
  const fields = nulRecords(git(['diff', '--raw', '-z', '--no-renames', '--no-abbrev', from, to]).stdout, 'git diff');
  const changes = [];
  for (let i = 0; i < fields.length; i += 2) {
    const m = fields[i].match(/^:(\d{6}) (\d{6}) ([0-9a-f]+) ([0-9a-f]+) ([ADMT])$/);
    if (!m || fields[i + 1] === undefined) throw new Error('git diff answered with a record this script cannot read');
    const [, oldMode, newMode, before, after, status] = m;
    if (oldMode === '160000' || newMode === '160000') throw new Error(`cannot import a submodule: ${fields[i + 1]}`);
    changes.push({ path: fields[i + 1], before: status === 'A' ? null : before, after: status === 'D' ? null : after });
  }
  const treeOf = (ref) => git(['rev-parse', `${ref}^{tree}`]).stdout.trim();
  if (!changes.length && treeOf(from) !== treeOf(to)) throw new Error(`git diff listed nothing between ${short(from)} and ${short(to)}`);
  return changes;
}

function importFlow() {
  if (!hasOrigin) {
    console.error(`commit: --import needs the '${REMOTE}' remote — without it there is nothing to import.`);
    process.exit(2);
  }
  lorePreflight([]);
  if (!fetchRemote()) {
    console.error(`commit: could not fetch ${REMOTE} — --import needs the remote; try again once it is reachable.`);
    printRemoteError();
    process.exit(2);
  }
  const { tip, lastTrailer, contributions } = remoteState();
  if (!contributions.length) {
    console.log(`commit: nothing to import — ${REMOTE}/${MIRROR_BRANCH} holds no commit after its newest mirror commit.`);
    process.exit(0);
  }
  if (!lastTrailer) {
    console.error(`commit: ${REMOTE}/${MIRROR_BRANCH} holds no mirror commit (no [lore <rev#> | <signature>] trailer)`);
    console.error('commit: to import against — its root must be one.');
    process.exit(2);
  }
  requireNoreplyIdentity();

  // Clean means each touched path still holds what the newest mirror commit published, so writing
  // the contribution overwrites nothing Lore or a local edit holds that the mirror does not. Already
  // holding the contribution's bytes also counts: that is a re-run after a failed marker push.
  const changes = rawChanges(lastTrailer, tip);
  const touched = changes.map((c) => c.path);
  const blobs = readBlobs([...new Set(changes.flatMap((c) => [c.before, c.after]).filter(Boolean))]);
  const onDisk = (p) => {
    try {
      return readFileSync(path.join(REPO_ROOT, p));
    } catch (err) {
      return err.code === 'ENOENT' ? null : undefined;
    }
  };
  const holds = (bytes, oid) => (oid ? Buffer.isBuffer(bytes) && bytes.equals(blobs.get(oid)) : bytes === null);
  const dirty = changes
    .filter(({ path: p, before, after }) => {
      const bytes = onDisk(p);
      return !holds(bytes, before) && !holds(bytes, after);
    })
    .map((c) => c.path);
  if (dirty.length) {
    console.error('commit: refusing to import — these paths the contributions touched differ in the working tree');
    console.error('commit: from the newest mirror commit (a local edit, or Lore state the mirror has not published):');
    for (const p of dirty) console.error(`commit:   ${p}`);
    console.error('commit: nothing was written. Commit or set aside a local edit; Lore state the contribution');
    console.error('commit: conflicts with is merged by hand.');
    process.exit(2);
  }

  requireLoreIgnores(loreState().local, touched);
  // The rules as the contributions leave them, not yet on disk.
  const rule = (name) => {
    const c = changes.find((x) => x.path === name);
    if (!c) return readOptional(name);
    return c.after ? blobs.get(c.after).toString('utf8') : '';
  };
  requireMakePublic(madePublic(touched, privatePaths(rule('.gitignore'), rule('.loreignore'))), 'Nothing was written.');

  const subject = git(['log', '-1', '--format=%s', tip]).stdout.trim();
  const self = git(['config', 'user.email'], { may: [1] }).stdout.trim().toLowerCase();
  const coAuthors = new Map();
  for (const c of [...contributions].reverse()) {
    const key = c.email.toLowerCase();
    if (key !== self && !coAuthors.has(key)) coAuthors.set(key, `Co-Authored-By: ${c.name} <${c.email}>`);
  }
  const importMessage = [
    subject,
    '',
    `Imported from the public git mirror: ${short(lastTrailer)}..${short(tip)}.`,
    '',
    ...coAuthors.values(),
    `[git ${tip}]`,
  ].join('\n');
  canaryOverMessage(importMessage);

  for (const { path: p, after } of changes) {
    const file = path.join(REPO_ROOT, p);
    if (after) {
      writeFileAtomic(file, blobs.get(after));
    } else {
      rmSync(file, { force: true });
    }
  }
  console.log(`commit: wrote ${touched.length} contributed path(s) from ${short(lastTrailer)}..${short(tip)}`);

  if (touched.length) {
    const stage = lore(['stage', '--scan', ...touched]);
    if (stage.code !== 0) {
      unstageOwn(touched);
      process.exit(stage.code);
    }
  }
  const commit = lore(['commit', importMessage]);
  let rev, sig;
  if (commit.code === 0) {
    ({ rev, sig } = parseLoreCommit(commit.output));
    if (!rev || !sig) {
      console.error('commit: Lore committed the import, but its revision/signature could not be parsed from');
      console.error('commit: the output above — push Lore, then run --import again to write the marker.');
      process.exit(1);
    }
    if (lore(['push'], { timeout: LORE_TRANSFER_MS }).code !== 0) stopUnpushedImport(rev);
  } else if (commit.output.includes('Nothing staged for commit')) {
    ({ rev, local: sig } = loreState());
    if (!rev) {
      console.error('commit: nothing to commit, and `lore status` did not yield the current revision');
      process.exit(1);
    }
    // A run before this one can have committed the import and failed to push it.
    const sync = parseSyncState(lore(['--json', 'status'], { quiet: true }).stdout);
    const sent = sync === 'ahead' ? lore(['push'], { timeout: LORE_TRANSFER_MS }).code === 0 : sync === 'in-sync' || sync === 'behind';
    if (!sent) stopUnpushedImport(rev);
    console.log(`commit: Lore already holds the contributed content — marking revision ${rev} as the import`);
  } else {
    unstageOwn(touched);
    process.exit(commit.code);
  }

  committed = true;
  PRIVATE = readPrivate();

  // The marker keeps the contribution rule a plain "commits after the newest trailer". It is built
  // on the imported tip, so it also carries any local mirror commit that never reached the remote.
  const marker = finishOrReport({
    message: `Imported into Lore as revision ${rev}`,
    trailer: `[lore ${rev} | ${sig}]`,
    rev: Number(rev),
    sig,
    allowEmpty: true,
    push: true,
    online: true,
    onTip: tip,
  });
  const doubted = reportDoubts(marker);
  if (marker.failed || marker.problem) {
    console.error(`\ncommit: Lore revision ${rev} holds the import, but the import marker did NOT reach ${REMOTE}`);
    console.error(`commit: (${marker.problem === 'rejected' ? `${REMOTE}/${MIRROR_BRANCH} moved` : 'see above'}), so the contributions still read as`);
    console.error('commit: unimported. Run `node scripts/commit.mjs --import` again: it re-marks without');
    console.error('commit: re-committing. Exiting non-zero so this cannot pass unnoticed.');
    process.exit(1);
  }
  console.log(`\nLore revision ${rev} (pushed) · imported ${contributions.length} commit(s) · git mirror: ${marker.summary}`);
  if (doubted) process.exit(1);
}

// ── one run per clone ───────────────────────────────────────────────────────
// The wait is here, not in `acquireLock`, which leaves no temp file between attempts: a killed
// waiter leaves nothing behind. A killed holder leaves its lock, which the next run takes over.
function takeLock() {
  const lockPath = path.join(commonDir(), 'ludion-commit.lock');
  const title = values.import ? '--import' : message.split(/\r?\n/)[0];
  const started = Date.now();
  for (let nextReport = 0; ; ) {
    const lock = acquireLock(lockPath, { title }, { maxAgeMs: LOCK_MAX_AGE_MS });
    if (lock.ok) {
      process.on('exit', lock.release);
      // A killed run's throwaway indexes.
      for (const f of readdirSync(commonDir())) if (f.startsWith(INDEX_PREFIX)) rmSync(path.join(commonDir(), f), { force: true });
      return;
    }
    const waited = Date.now() - started;
    const holder = `pid ${lock.holder.pid ?? '?'}, started ${lock.holder.startedAt ?? '?'}, "${lock.holder.title ?? '?'}"`;
    if (waited >= LOCK_WAIT_MS) {
      console.error(`commit: another run still holds this clone (${holder}). Nothing was touched; run this again`);
      console.error(`commit: when it has ended. If no such process exists, delete ${lockPath}.`);
      process.exit(2);
    }
    if (waited >= nextReport) {
      console.error(`commit: waiting for another run in this clone (${holder}); ${Math.round(waited / 1000)} s so far.`);
      nextReport += LOCK_REPEAT_MS;
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, Math.min(1000, LOCK_REPEAT_MS, LOCK_WAIT_MS - waited));
  }
}

takeLock();
recover();
if (values.import) importFlow();
else if (values['mirror-only']) mirrorOnlyFlow();
else commitFlow();
