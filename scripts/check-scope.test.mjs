import assert from 'node:assert/strict';
import test from 'node:test';
import { spawnSync } from 'node:child_process';
import { readdirSync, readFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { DOCS_TESTS, UNLOADABLE_SCENES, classify, fuzzPathFiles, givenEngine, sceneVerdict, testSelection } from './check-scope.mjs';

const ROOT = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');

const WS = {
  members: [
    { name: 'ludion-core', dir: 'crates/ludion-core', lib: true, deps: [] },
    { name: 'ludion-protocol', dir: 'crates/ludion-protocol', lib: true, deps: ['ludion-core'] },
    { name: 'ludion', dir: 'crates/ludion', lib: true, deps: ['ludion-core', 'ludion-protocol'] },
    { name: 'ludion-scene', dir: 'crates/ludion-scene', lib: true, deps: ['ludion-core'] },
    { name: 'ludion-cli', dir: 'crates/ludion-cli', lib: false, deps: ['ludion'] },
    { name: 'breakout', dir: 'games/breakout', lib: false, deps: ['ludion'] },
  ],
  fuzzDeps: ['ludion-protocol'],
};

test('a crate path selects its package and nothing that depends on it', () => {
  const s = classify(['crates/ludion-core/src/lib.rs'], WS);
  assert.deepEqual(s.packages, ['ludion-core']);
  assert.deepEqual(s.libs, ['ludion-core']);
  assert.equal(s.vigil, false);
  assert.equal(s.fuzz, false);
});

test('--deps adds every dependent, vigil through the facade and fuzz through its path deps', () => {
  const s = classify(['crates/ludion-protocol'], WS, { deps: true });
  assert.deepEqual(s.packages, ['breakout', 'ludion', 'ludion-cli', 'ludion-protocol']);
  assert.deepEqual(s.libs, ['ludion', 'ludion-protocol']);
  assert.equal(s.vigil, true);
  assert.equal(s.fuzz, true);
  assert.equal(s.mobile, true);
  assert.equal(s.schema, true);
});

// `ludion-audio` gives the fuzz crate one file by `#[path]`, and is no path dependency of it.
const AUDIO = {
  members: [
    ...WS.members,
    { name: 'ludion-audio', dir: 'crates/ludion-audio', lib: true, deps: ['ludion-scene'] },
  ],
  fuzzDeps: WS.fuzzDeps,
  fuzzFiles: ['crates/ludion-audio/src/ogg_stream.rs'],
};

test('a file the fuzz crate compiles, or a folder that holds one, selects the fuzz lane', () => {
  for (const p of ['crates/ludion-audio/src/ogg_stream.rs', 'crates/ludion-audio/src', 'crates/ludion-audio']) {
    for (const deps of [false, true]) {
      const s = classify([p], AUDIO, { deps });
      assert.equal(s.fuzz, true, `${p}, deps ${deps}`);
      assert.deepEqual(s.packages, ['ludion-audio']);
    }
  }
});

test('--deps takes the crate of such a file for a fuzz dependency', () => {
  assert.equal(classify(['crates/ludion-scene'], AUDIO, { deps: true }).fuzz, true);
  assert.equal(classify(['crates/ludion-scene'], AUDIO).fuzz, false);
});

test('another file of that crate does not select the fuzz lane without --deps', () => {
  assert.equal(classify(['crates/ludion-audio/src/lib.rs'], AUDIO).fuzz, false);
});

test('the fuzz sources name the files of other crates they compile', () => {
  const files = fuzzPathFiles(ROOT);
  for (const crate of ['ludion-audio', 'ludion-window']) {
    assert.ok(files.some((f) => f.startsWith(`crates/${crate}/src/`)), `${crate}: ${files}`);
  }
  for (const file of files) assert.ok(existsSync(path.join(ROOT, file)), file);
});

test('a commented-out path attribute is not read', () => {
  const root = mkdtempSync(path.join(os.tmpdir(), 'check-scope-'));
  mkdirSync(path.join(root, 'fuzz', 'src'), { recursive: true });
  writeFileSync(
    path.join(root, 'fuzz', 'src', 'lib.rs'),
    '// #[path = "../../crates/a/src/x.rs"]\n/// #[path = "../../crates/b/src/x.rs"]\n#[path = "../../crates/c/src/x.rs"]\nmod x;\n',
  );
  assert.deepEqual(fuzzPathFiles(root), ['crates/c/src/x.rs']);
  rmSync(root, { recursive: true, force: true });
});

test('a crate selects the workspace check for its dependents; prose and docs do not', () => {
  assert.equal(classify(['crates/ludion-core/src/lib.rs'], WS).dependents, true);
  assert.equal(classify(['README.md', 'dev-docs/determinism.md'], WS).dependents, false);
  assert.equal(classify(['docs/scenes.md'], WS).dependents, false);
  // --deps lints every dependent, so the check would only repeat it.
  assert.equal(classify(['crates/ludion-core'], WS, { deps: true }).dependents, false);
});

test('the private game is checked for a crate the facade depends on', () => {
  assert.equal(classify(['crates/ludion-core'], WS).vigilDependents, true);
  assert.equal(classify(['crates/ludion'], WS).vigilDependents, true);
  assert.equal(classify(['crates/ludion-scene'], WS).vigilDependents, false);
  assert.equal(classify(['games/breakout/src/main.rs'], WS).vigilDependents, false);
  // In scope itself, its clippy step already compiles it.
  assert.equal(classify(['crates/ludion-core', 'games/vigil/src/lib.rs'], WS).vigilDependents, false);
});

function sceneTree() {
  const root = mkdtempSync(path.join(os.tmpdir(), 'check-scope-'));
  const put = (rel, text) => {
    mkdirSync(path.join(root, path.dirname(rel)), { recursive: true });
    writeFileSync(path.join(root, rel), text);
  };
  put('examples/g/a.yaml', 'entities: []\n');
  put('examples/g/sub/b.yaml', '# kind: in a comment\nentities: []\n');
  put('examples/g/m.mesh.yaml', 'kind: mesh\n');
  put('examples/g/n.txt', 'x\n');
  put('examples/g/.ludion/cache.yaml', 'entities: []\n');
  put('examples/g/goldens/c.yaml', 'entities: []\n');
  return root;
}

test('a gallery scene is checked, a folder gives its scenes, a `kind:` document is not one', (t) => {
  const root = sceneTree();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const scenes = (...paths) => classify(paths, WS, { root }).scenes;
  assert.deepEqual(scenes('examples/g/a.yaml'), ['examples/g/a.yaml']);
  assert.deepEqual(scenes('examples/g'), ['examples/g/a.yaml', 'examples/g/sub/b.yaml']);
  assert.deepEqual(scenes('examples/g', 'examples/g/a.yaml'), ['examples/g/a.yaml', 'examples/g/sub/b.yaml']);
  assert.deepEqual(scenes('examples/g/m.mesh.yaml', 'examples/g/n.txt'), []);
});

test('a deleted scene is named, not run', (t) => {
  const root = sceneTree();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const s = classify(['examples/g/gone.yaml', 'examples/g/gone.png'], WS, { root });
  assert.deepEqual(s.scenes, []);
  assert.deepEqual(s.goneScenes, ['examples/g/gone.yaml']);
});

test('a deleted folder of scenes is named, not out of scope', (t) => {
  const root = sceneTree();
  t.after(() => rmSync(root, { recursive: true, force: true }));
  assert.deepEqual(classify(['examples/g/old/', 'examples/h'], WS, { root }).goneScenes, ['examples/g/old', 'examples/h']);
});

test("a game's scene is not a gallery scene and selects the game", () => {
  const s = classify(['games/breakout/scenes/main.yaml'], WS);
  assert.deepEqual(s.scenes, []);
  assert.deepEqual(s.packages, ['breakout']);
});

test('the scenes check-scene cannot load are eight, existing, and each says why', () => {
  const listed = Object.entries(UNLOADABLE_SCENES);
  assert.equal(listed.length, 8, 'this list only shrinks');
  for (const [scene, { expect, why }] of listed) {
    assert.ok(existsSync(path.join(ROOT, scene)), scene);
    assert.ok(expect.length && expect.every(([code, name]) => /^L\d{4}$/.test(code) && name), scene);
    assert.ok(why.trim(), scene);
  }
});

const RIBBON = 'examples/gallery/trails/ribbon-trail.yaml';
const NO_TRAIL = 'error[L1013]: no component named `Trail` is registered\n';
const STAGED = 'examples/gallery/staged/world-tweens-mesh.yaml';
// An indented line is the cause under an error, not an error of its own.
const unreadable = (kind, asset) => `error[L1101]: ${kind} \`${asset}\`: could not read asset \`${asset}\` (at \`x\\y\`)\n  error[L9999]: because\n`;
const ASSEMBLY = unreadable('assembly', 'voxels/humanoid.assembly.yaml');
const LANTERN = unreadable('voxel model', 'voxels/lantern.voxel.yaml');

test('a listed scene failing as listed passes with a note', () => {
  const v = sceneVerdict(STAGED, false, ASSEMBLY + LANTERN + LANTERN);
  assert.deepEqual(v, { ok: true, note: `${STAGED} (${UNLOADABLE_SCENES[STAGED].why})` });
});

test('a second fault with a listed code is red', () => {
  const typo = sceneVerdict(RIBBON, false, `${NO_TRAIL}error[L1013]: no component named \`Transfrom\` is registered\n  help: registered components are: Transform, \`Trail\`\n`);
  assert.equal(typo.ok, false);
  assert.match(typo.error, /Transfrom/);
  const asset = sceneVerdict(STAGED, false, ASSEMBLY + LANTERN + unreadable('voxel model', 'voxels/gone.voxel.yaml'));
  assert.equal(asset.ok, false);
  assert.match(asset.error, /voxels\/gone\.voxel\.yaml/);
});

test('an expected error that is gone is red', () => {
  const v = sceneVerdict(STAGED, false, ASSEMBLY);
  assert.equal(v.ok, false);
  assert.match(v.error, /L1101.*voxels\/lantern\.voxel\.yaml/);
});

test('a listed scene that passes or dies without an error is red', () => {
  const passes = sceneVerdict(RIBBON, true, '');
  assert.equal(passes.ok, false);
  assert.match(passes.error, /delete its line/);
  const panic = sceneVerdict(RIBBON, false, 'thread panicked\n');
  assert.equal(panic.ok, false);
  assert.match(panic.error, /panicked/);
});

test('an unlisted scene gives check-scene its own verdict', () => {
  assert.deepEqual(sceneVerdict('examples/scenes/x.yaml', true, ''), { ok: true });
  const red = sceneVerdict('examples/scenes/x.yaml', false, 'error[L1013]: nope\n');
  assert.equal(red.ok, false);
  assert.match(red.error, /L1013/);
});

test('the protocol crate brings the schema-drift gate along', () => {
  assert.equal(classify(['crates/ludion-protocol/src/lib.rs'], WS).schema, true);
});

test('prose needs only the cheap gates', () => {
  const s = classify(['Plan/README.md', 'dev-docs/determinism.md', 'README.md'], WS);
  assert.deepEqual(s.packages, []);
  assert.equal(s.drift || s.scripts || s.frontend || s.vigil, false);
});

test('game assets select the drift gates', () => {
  const game = classify(['games/breakout/scenes/level.yaml'], WS);
  assert.deepEqual(game.packages, ['breakout']);
  assert.equal(game.drift, true);
  assert.equal(classify(['games/breakout/src/main.rs'], WS).drift, false);
});

const DOCS_FILTER = '(binary_id(=ludion-cli::it) & test(/^docs::/)) | (binary_id(=ludion-cli::it) & test(/^explain::/)) | (binary_id(=ludion-cli::it) & test(/^links::/)) | binary_id(=ludion-cli::new) | binary_id(=ludion-protocol::strict_sweep) | binary_id(=ludion-scene::kind_precheck)';

test('docs/ and its embedded mirror build ludion-cli and run only the docs-reading tests', () => {
  for (const p of ['docs/scenes.md', 'crates/ludion-cli/embedded-docs/x.md']) {
    const s = classify([p], WS);
    assert.deepEqual(s.packages, [], p);
    assert.equal(s.docs, true, p);
    assert.deepEqual(testSelection(s), { clippy: ['ludion-cli'], test: ['ludion-cli', 'ludion-protocol', 'ludion-scene'], filter: DOCS_FILTER }, p);
  }
});

test('a whole package keeps its tests in the docs filter; both whole packages need none', () => {
  const cli = testSelection(classify(['docs/scenes.md', 'crates/ludion-cli/src/main.rs'], WS));
  assert.equal(cli.filter, 'package(=ludion-cli) | binary_id(=ludion-protocol::strict_sweep) | binary_id(=ludion-scene::kind_precheck)');
  const both = testSelection(classify(['docs/scenes.md', 'crates/ludion-cli/src/main.rs', 'crates/ludion-scene/src/lib.rs', 'crates/ludion-protocol/src/lib.rs'], WS));
  assert.equal(both.filter, null);
  assert.deepEqual(both.test, ['ludion-cli', 'ludion-protocol', 'ludion-scene']);
});

test('without a docs path the selection is the packages and no filter', () => {
  const s = classify(['crates/ludion-core/src/lib.rs'], WS);
  assert.deepEqual(testSelection(s), { clippy: ['ludion-core'], test: ['ludion-core'], filter: null });
});

// A package's integration-test targets from its manifest: `[[test]]` tables (name, path defaulting
// to tests/<name>.rs) and whether `autotests = false` turns auto-discovery off.
function testTargets(manifest) {
  const autotests = !/^autotests\s*=\s*false/m.test(manifest);
  const targets = manifest.split(/^\[\[test\]\]\s*$/m).slice(1).map((table) => {
    const body = table.split(/^\[/m)[0];
    const name = /^name\s*=\s*"([^"]+)"/m.exec(body)[1];
    return { name, path: /^path\s*=\s*"([^"]+)"/m.exec(body)?.[1] ?? `tests/${name}.rs` };
  });
  return { autotests, targets };
}

// Every integration test file that reads docs/ must be in DOCS_TESTS, and no entry may be stale.
// A file is keyed `pkg::binary`, or `pkg::binary::module` when a [[test]] root declares it as a module.
test('DOCS_TESTS lists exactly the integration tests that read docs/', () => {
  const rs = (dir) => readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? rs(path.join(dir, e.name)) : e.name.endsWith('.rs') ? [path.join(dir, e.name)] : []));
  const pkgName = (manifest) => /^name\s*=\s*"([^"]+)"/m.exec(manifest)[1];
  const hits = new Set();
  for (const group of ['crates', 'games', 'examples']) {
    for (const e of readdirSync(path.join(ROOT, group), { withFileTypes: true })) {
      const dir = path.join(ROOT, group, e.name);
      if (!e.isDirectory() || (group === 'games' && e.name === 'vigil') || !existsSync(path.join(dir, 'tests'))) continue;
      const manifest = readFileSync(path.join(dir, 'Cargo.toml'), 'utf8');
      const { autotests, targets } = testTargets(manifest);
      for (const file of rs(path.join(dir, 'tests'))) {
        const reads = readFileSync(file, 'utf8').split('\n').some((l) => !l.trim().startsWith('//') && /"docs[/"]|embedded-docs/.test(l));
        if (!reads) continue;
        const rel = path.relative(path.join(dir, 'tests'), file).split(path.sep);
        assert.equal(rel.length, 1, `${file} reads docs/ from a nested test file: map it by hand in DOCS_TESTS in scripts/check-scope.mjs`);
        const stem = rel[0].replace(/\.rs$/, '');
        const pkg = pkgName(manifest);
        const root = targets.find((t) => t.path === `tests/${stem}.rs`);
        if (autotests || root) { hits.add(`${pkg}::${root ? root.name : stem}`); continue; }
        const host = targets.find((t) => new RegExp(`^mod (r#)?${stem};`, 'm').test(readFileSync(path.join(dir, t.path), 'utf8')));
        assert.ok(host, `${file} is not declared in any [[test]] root of ${pkg}`);
        hits.add(`${pkg}::${host.name}::${stem}`);
      }
    }
  }
  const listed = new Set(DOCS_TESTS.map((entry) => entry.join('::')));
  for (const h of hits) assert.ok(listed.has(h), `${h} reads docs/: add it to DOCS_TESTS in scripts/check-scope.mjs`);
  for (const l of listed) assert.ok(hits.has(l), `${l} is in DOCS_TESTS but no longer reads docs/: remove it from scripts/check-scope.mjs`);
});

test('--fail-fast without --scope is refused', () => {
  const r = spawnSync('node', ['scripts/check.mjs', '--fail-fast'], { cwd: ROOT, encoding: 'utf8' });
  assert.equal(r.status, 2);
  assert.match(r.stderr, /--fail-fast.*--scope/);
});

test('the detached workspaces and the frontend each select their own lane', () => {
  assert.equal(classify(['editor/app/src-tauri/src/main.rs'], WS).tauri, true);
  const app = classify(['editor/app/src/App.tsx'], WS);
  assert.equal(app.frontend, true);
  assert.equal(app.tauri, false);
  assert.equal(classify(['editor/protocol/src/index.ts'], WS).schema, true);
  assert.equal(classify(['fuzz/fuzz_targets/scene_parse.rs'], WS).fuzz, true);
  const vigil = classify(['games/vigil/art/town/lib/png.mjs'], WS);
  assert.equal(vigil.vigil && vigil.vigilNode, true);
});

test('an editor source path and a crate behind `ludion serve` select the live tests', () => {
  assert.equal(classify(['editor/app/src/shell/sceneSave.ts'], WS).live, true);
  assert.equal(classify(['crates/ludion-protocol/src/lib.rs'], WS).live, true);
  assert.equal(classify(['crates/ludion/src/host.rs'], WS).live, true);
  const members = [...WS.members, { name: 'ludion-renderer', dir: 'crates/ludion-renderer', lib: true, deps: [] }];
  assert.equal(classify(['crates/ludion-renderer/src/lib.rs'], { ...WS, members }).live, false);
  assert.equal(classify(['Plan/editor-live-smoke.md'], WS).live, false);
});

test('a file the editor tests read selects the frontend gates', () => {
  const members = [...WS.members, { name: 'ludion-components', dir: 'crates/ludion-components', lib: true, deps: [] }];
  const scope = classify(['crates/ludion-components/tests/snapshots/component_schemas.json'], { ...WS, members });
  assert.deepEqual([scope.frontend, scope.packages], [true, ['ludion-components']]);
  assert.equal(classify(['crates/ludion-components/src/lib.rs'], { ...WS, members }).frontend, false);
});

test('editor files alone drive the engine LUDION_BIN names; a Rust file or no name builds one', () => {
  const env = { LUDION_BIN: 'some/ludion' };
  const engine = (paths, e = env) => givenEngine(classify(paths, WS), paths, e);
  assert.equal(engine(['editor/app/src/App.tsx', 'editor/app/walks/run.mjs']), 'some/ludion');
  assert.equal(engine(['editor/app/src/App.tsx'], {}), null);
  assert.equal(engine(['editor/app/src/App.tsx', 'editor/app/src-tauri/src/stage.rs']), null);
  assert.equal(engine(['editor/app/src/App.tsx', 'crates/ludion-protocol/src/lib.rs']), null);
  assert.equal(engine(['editor/app/src/App.tsx', 'scripts/check.mjs']), null);
});

test('the walks run with the live tests, and for a change to the walks alone', () => {
  assert.equal(classify(['editor/app/src/shell/sceneSave.ts'], WS).walks, true);
  assert.equal(classify(['crates/ludion/src/host.rs'], WS).walks, true);
  const alone = classify(['editor/app/walks/run.mjs'], WS);
  assert.deepEqual([alone.walks, alone.live, alone.frontend], [true, false, true]);
  assert.equal(classify(['Plan/editor-live-smoke.md'], WS).walks, false);
});

test('scripts select the script tests; a drift script the drift gates too', () => {
  const s = classify(['scripts/commit.mjs'], WS);
  assert.equal(s.scripts, true);
  assert.equal(s.drift, false);
  assert.equal(classify(['scripts/map-drift.mjs'], WS).drift, true);
});

test('workspace-wide and unclaimed paths are refused', () => {
  for (const p of ['Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', '.config/nextest.toml', 'vendor/rapier3d/src/lib.rs', 'budgets/macos.toml', 'crates/not-a-member/x.rs', '../elsewhere']) {
    assert.ok(classify([p], WS).error, p);
  }
});
