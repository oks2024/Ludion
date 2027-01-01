// `check.mjs --scope <paths...>`: which gates a change to the named paths needs. A scoped run is the
// coder's inner loop, never a substitute for the default suite before a commit lands — it gives up
// everything a path cannot name: the tests of the dependents of a changed crate (unless `--deps`; a
// scope only compiles them), generated files whose generator lives in an engine crate, and the timing
// baselines of a full run. A `docs/` path builds ludion-cli (the embedded-mirror check) and runs only
// the `DOCS_TESTS` tests. A gallery scene under `examples/` is also run through `check-scene`.
//
// Paths are named explicitly, like `commit.mjs`'s: a shared checkout's dirty set mixes several
// instances' work, so `git status` cannot say whose change this run is for.

import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

// Paths no gate reads beyond the cheap node gates that run in every mode.
const PROSE_ROOTS = ['Plan/', 'Plan-Private/', 'dev-docs/', 'licenses/', 'infra/', 'ci/teamcity/', '.exarch/', '.claude/'];
const PROSE_FILE = /^[^/]+\.md$|^LICENSE-/;

// [package, test binary, module?] entries that read `docs/` (or the binary's embedded copy); the
// guard in check-scope.test.mjs derives the set by grep. A module names a file merged into the
// binary (`tests/it.rs` declares `mod docs;`), so the filter selects `test(/^module::/)` in it.
export const DOCS_TESTS = [
  ['ludion-cli', 'it', 'docs'],
  ['ludion-cli', 'it', 'explain'],
  ['ludion-cli', 'it', 'links'],
  ['ludion-cli', 'new'],
  ['ludion-scene', 'kind_precheck'],
  ['ludion-protocol', 'strict_sweep'],
];

// Files outside `editor/` that editor tests read: a change to one runs the frontend gates.
const EDITOR_READS = ['crates/ludion-components/tests/snapshots/component_schemas.json'];

// Gallery scenes `check-scene` cannot load on its own, with what it fails with: each error as its
// code and the thing it names. Any other error, or one of these gone, turns the step red. They still
// run when in scope. The list only shrinks.
const AT_GALLERY_ROOT = 'its assets are at the gallery root, and check-scene roots at the scene folder';
const OPT_IN_TRAIL = 'it names the opt-in `Trail` component, which ludion-cli does not register';
const OPT_IN_RIBBON = 'it names the opt-in `SurfaceRibbon` component, which ludion-cli does not register';
const unread = (...assets) => assets.map((asset) => ['L1101', asset]);
const GALLERY_ATLAS = ['L1151', 'sprites/gallery.atlas.yaml'];
const HUMANOID = 'voxels/humanoid.assembly.yaml';
const LANTERN = 'voxels/lantern.voxel.yaml';
const KIT = ['crate', 'floor-tile', 'pillar-base', 'pillar-cap', 'pillar', 'wall-trim', 'wall'].map((m) => `meshes/kit/${m}.mesh.yaml`);
export const UNLOADABLE_SCENES = {
  'examples/gallery/staged/effects-on-a-playhead.yaml': { expect: [...unread(HUMANOID), GALLERY_ATLAS], why: AT_GALLERY_ROOT },
  'examples/gallery/staged/ground-marker-layers.yaml': { expect: [GALLERY_ATLAS], why: AT_GALLERY_ROOT },
  'examples/gallery/staged/static-kit.yaml': {
    expect: unread(...KIT, 'characters/mannequin.assembly.yaml', 'voxels/horde-figure.voxel.yaml', LANTERN, 'voxels/tree.voxel.yaml', 'assets/decal-hazard-stripes.png'),
    why: AT_GALLERY_ROOT,
  },
  'examples/gallery/staged/surface-ribbon.yaml': { expect: [['L1013', 'SurfaceRibbon']], why: OPT_IN_RIBBON },
  'examples/gallery/staged/ui-text-decorations.yaml': { expect: [['L1254', 'body']], why: AT_GALLERY_ROOT },
  'examples/gallery/staged/world-tweens-mesh.yaml': { expect: unread(HUMANOID, LANTERN), why: AT_GALLERY_ROOT },
  'examples/gallery/trails/ribbon-trail.yaml': { expect: [['L1013', 'Trail']], why: OPT_IN_TRAIL },
  'examples/gallery/trails/weapon-trail.yaml': { expect: [['L1013', 'Trail']], why: OPT_IN_TRAIL },
};

// The step's verdict on one scene from how `check-scene` ended: `{ ok: true }`, `{ ok: true, note }`
// for a listed scene failing as listed, or `{ ok: false, error }`.
export function sceneVerdict(scene, passed, output) {
  const listed = UNLOADABLE_SCENES[scene];
  if (!listed) return passed ? { ok: true } : { ok: false, error: `${scene}:\n${output}` };
  if (passed) return { ok: false, error: `${scene}: check-scene loads it now; delete its line from UNLOADABLE_SCENES in scripts/check-scope.mjs\n` };
  // Top-level errors only: an indented one is the cause printed under its error.
  const errors = output.match(/^error\b.*$/gm) ?? [];
  if (!errors.length) return { ok: false, error: `${scene}: check-scene failed without an error:\n${output}` };
  // The name alone, not the message: the rest of it carries paths and the OS's own words.
  const is = (line, [code, name]) => line.startsWith(`error[${code}]`) && line.includes(`\`${name}\``);
  const unexpected = [...new Set(errors.filter((line) => !listed.expect.some((e) => is(line, e))))];
  const gone = listed.expect.filter((e) => !errors.some((line) => is(line, e))).map(([code, name]) => `expected ${code} naming \`${name}\`, not reported`);
  if (!unexpected.length && !gone.length) return { ok: true, note: `${scene} (${listed.why})` };
  return { ok: false, error: `${scene}: does not fail as UNLOADABLE_SCENES in scripts/check-scope.mjs says:\n${[...unexpected, ...gone].join('\n')}\n` };
}

// The scene files at or under `rel`: every `.yaml` with no top-level `kind:`.
function scenesAt(root, rel) {
  const abs = path.join(root, rel);
  if (statSync(abs).isDirectory()) {
    return readdirSync(abs, { withFileTypes: true })
      .filter((e) => !(e.isDirectory() && ['.ludion', 'target', 'goldens', 'node_modules'].includes(e.name)))
      .flatMap((e) => scenesAt(root, `${rel}/${e.name}`));
  }
  return rel.endsWith('.yaml') && !/^kind\s*:/m.test(readFileSync(abs, 'utf8')) ? [rel] : [];
}

// The files of other folders that `fuzz/src/*.rs` compiles with `#[path = "…"]`, repo-relative. A
// commented-out attribute does not start its line, so it is not read.
export function fuzzPathFiles(repoRoot) {
  const folder = path.join(repoRoot, 'fuzz', 'src');
  return readdirSync(folder)
    .filter((name) => name.endsWith('.rs'))
    .flatMap((name) => [...readFileSync(path.join(folder, name), 'utf8').matchAll(/^[ \t]*#\[path\s*=\s*"([^"]+)"\]/gm)])
    .map((m) => path.posix.join('fuzz/src', m[1]))
    .filter((file) => !file.startsWith('fuzz/'));
}

// The root workspace's members, read from `cargo metadata` (no build, no build lock), and the root
// crates the detached fuzz workspace depends on by path or compiles files of.
export function loadWorkspace(repoRoot) {
  const meta = JSON.parse(execFileSync('cargo', ['metadata', '--no-deps', '--format-version', '1'], { cwd: repoRoot, encoding: 'utf8', maxBuffer: 64 << 20 }));
  const members = meta.packages.map((p) => ({
    name: p.name,
    dir: path.relative(repoRoot, path.dirname(p.manifest_path)).split(path.sep).join('/'),
    lib: p.targets.some((t) => t.kind.some((k) => k === 'lib' || k === 'rlib' || k === 'proc-macro')),
    deps: p.dependencies.filter((d) => d.path).map((d) => d.name),
  }));
  const fuzzToml = readFileSync(path.join(repoRoot, 'fuzz', 'Cargo.toml'), 'utf8');
  const fuzzDeps = [...fuzzToml.matchAll(/^([\w-]+)\s*=\s*\{[^}]*path\s*=\s*"\.\.\/crates\//gm)].map((m) => m[1]);
  return { members, fuzzDeps, fuzzFiles: fuzzPathFiles(repoRoot) };
}

// Classifies repo-relative, `/`-separated paths. Returns the selection, or `{ error }` naming a path
// whose reach is the whole workspace (a manifest, the lockfile, toolchain or lint config, vendored
// crates) or that no rule claims — either needs the default suite.
export function classify(paths, { members, fuzzDeps, fuzzFiles = [] }, { deps = false, root = REPO_ROOT } = {}) {
  const s = {
    packages: new Set(), vigil: false, vigilNode: false, tauri: false, fuzz: false,
    frontend: false, live: false, walks: false, schema: false, scripts: false, drift: false, docs: false,
  };
  const scenes = new Set();
  const goneScenes = new Set();
  const byDepth = [...members].sort((a, b) => b.dir.length - a.dir.length);
  for (const raw of paths) {
    const p = raw.replace(/\\/g, '/').replace(/^\.\//, '').replace(/\/$/, '');
    const under = (dir) => p === dir || p.startsWith(dir + '/');
    if (p === '' || p === '.' || p.startsWith('../')) return { error: `${raw}: not a path inside the checkout` };
    if (PROSE_ROOTS.some((r) => under(r.slice(0, -1))) || PROSE_FILE.test(p)) continue;
    if (EDITOR_READS.some((file) => file === p || file.startsWith(p + '/'))) s.frontend = true;
    if (under('games/vigil')) {
      s.vigil = true;
      if (under('games/vigil/art') || under('games/vigil/scripts')) s.vigilNode = true;
      if (!p.endsWith('.rs')) s.drift = true;
      continue;
    }
    if (under('editor/app/src-tauri')) { s.tauri = true; continue; }
    if (under('editor/app')) {
      s.frontend = true;
      if (p === 'editor/app' || under('editor/app/src')) s.live = true;
      if (under('editor/app/walks')) s.walks = true;
      continue;
    }
    if (under('editor/protocol')) { s.schema = true; continue; }
    if (under('fuzz')) { s.fuzz = true; continue; }
    // A file the fuzz crate compiles, or a folder that holds one; its crate is selected below.
    if (fuzzFiles.some((file) => file === p || file.startsWith(p + '/'))) s.fuzz = true;
    if (under('scripts') || under('ci/scripts') || under('.github')) {
      s.scripts = true;
      if (/drift|import-sync|ludion-bin/.test(p)) s.drift = true;
      continue;
    }
    if (under('docs') || under('crates/ludion-cli/embedded-docs')) { s.docs = true; continue; }
    if (under('examples')) {
      s.drift = true;
      if (existsSync(path.join(root, p))) for (const scene of scenesAt(root, p)) scenes.add(scene);
      // No extension: a folder, whose scenes can no longer be listed.
      else if (p.endsWith('.yaml') || !path.extname(p)) goneScenes.add(p);
      continue;
    }
    // A vendored physics fork is a member, but a patch to it moves every physics result.
    const member = under('vendor') ? undefined : byDepth.find((m) => under(m.dir));
    if (member) {
      s.packages.add(member.name);
      if (under('games') && !p.endsWith('.rs')) s.drift = true;
      continue;
    }
    return { error: `${raw}: reaches the whole workspace or no scope rule claims it — run the default suite` };
  }
  if (deps) {
    // Every workspace member that depends, directly or not, on a named one.
    for (let grew = true; grew;) {
      grew = false;
      for (const m of members) {
        if (!s.packages.has(m.name) && m.deps.some((d) => s.packages.has(d))) { s.packages.add(m.name); grew = true; }
      }
    }
    if (s.packages.has('ludion')) s.vigil = true;
    const compiled = members.filter((m) => fuzzFiles.some((file) => file.startsWith(m.dir + '/'))).map((m) => m.name);
    if ([...fuzzDeps, ...compiled].some((d) => s.packages.has(d))) s.fuzz = true;
  }
  if (s.packages.has('ludion-protocol')) s.schema = true;
  // The crates behind `ludion serve`, which the editor's live tests drive, `ludion` holding its host;
  // and `ludion-scene`, whose saved text they compare.
  if (['ludion', 'ludion-engine', 'ludion-server', 'ludion-protocol', 'ludion-cli', 'ludion-scene'].some((c) => s.packages.has(c))) s.live = true;
  // The walks drive the built page against the engine: whatever reaches the live tests reaches them.
  if (s.live) s.walks = true;
  const libs = members.filter((m) => m.lib && s.packages.has(m.name)).map((m) => m.name);
  // What the facade depends on, itself included: the private game's reach into this workspace.
  const facade = new Set(['ludion']);
  for (const name of facade) for (const d of members.find((m) => m.name === name)?.deps ?? []) facade.add(d);
  return {
    ...s,
    scenes: [...scenes].sort(),
    goneScenes: [...goneScenes].sort(),
    // With `deps`, clippy already covers every dependent.
    dependents: !deps && s.packages.size > 0,
    vigilDependents: !s.vigil && [...s.packages].some((p) => facade.has(p)),
    packages: [...s.packages].sort(),
    libs: libs.sort(),
    mobile: s.packages.has('ludion') || s.packages.has('ludion-assets'),
  };
}

// The engine a scoped run drives without building one: the program LUDION_BIN names, when every path
// is an editor file outside the Rust host. Null: the run builds its own.
export function givenEngine(scope, paths, env) {
  const editorAlone = !scope.tauri && paths.every((p) => p.startsWith('editor/') && !p.endsWith('.rs'));
  return editorAlone && (scope.live || scope.walks) && env.LUDION_BIN ? env.LUDION_BIN : null;
}

// The cargo packages to lint and test for a classified scope, and the nextest filter (or null) that
// narrows the docs-only packages to their `DOCS_TESTS` tests.
export function testSelection(scope) {
  const uniq = (a) => [...new Set(a)].sort();
  const whole = new Set(scope.packages);
  const docsPkgs = scope.docs ? DOCS_TESTS.map(([p]) => p) : [];
  const clippy = uniq([...scope.packages, ...(scope.docs ? ['ludion-cli'] : [])]);
  const test = uniq([...scope.packages, ...docsPkgs]);
  const partial = DOCS_TESTS.filter(([p]) => scope.docs && !whole.has(p));
  if (partial.length === 0) return { clippy, test, filter: null };
  const terms = [
    ...[...whole].sort().map((p) => `package(=${p})`),
    ...uniq(partial.map(([p, b, m]) => (m ? `(binary_id(=${p}::${b}) & test(/^${m}::/))` : `binary_id(=${p}::${b})`))),
  ];
  return { clippy, test, filter: terms.join(' | ') };
}
