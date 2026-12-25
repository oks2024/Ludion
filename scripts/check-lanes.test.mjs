// Run from the repository root: node --test scripts/check-lanes.test.mjs
import assert from 'node:assert/strict';
import test from 'node:test';
import { importLanes } from './check-lanes.mjs';

const tick = () => new Promise((resolve) => setImmediate(resolve));
const skipped = (name, reason) => ({ name, ok: true, skipped: true, reason });

// Runs the lanes over fake steps. `fail` names steps that exit red, `throws` steps whose runner
// rejects. Every step takes a few turns of the event loop, so a reader that does not wait overtakes it.
async function lanes({ fail = [], throws = [], bins = true, inScope = true, copyBins = () => ({}) } = {}) {
  const events = [];
  const run = async (step) => {
    events.push(`start ${step.name}`);
    for (let i = 0; i < 3; i++) await tick();
    events.push(`end ${step.name}`);
    if (throws.includes(step.name)) throw new Error(`${step.name} threw`);
    return { name: step.name, ok: !fail.includes(step.name) };
  };
  const reader = (name) => () => run({ name }).then((r) => [r]);
  const all = importLanes({
    run,
    skipped,
    heavy: inScope ? {
      shaderDrift: { name: 'shader-drift' },
      bins: bins ? { name: 'bins' } : null,
      copyBins,
      importSync: () => ({ name: 'import-sync' }),
      rest: async (copied, syncDone) => [await syncDone],
    } : null,
    idle: [skipped('import-sync', 'out of scope')],
    readers: [reader('vigil-node'), reader('vigil-lab')],
  });
  let timer;
  const hung = new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(`a lane never ended: ${events.join(', ')}`)), 2000); });
  const settled = await Promise.race([Promise.allSettled(all), hung]).finally(() => clearTimeout(timer));
  return { events, heavy: settled[0], readers: settled.slice(1) };
}

const verdicts = (readers) => readers.map((r) => r.value);
const BOTH_RAN = [[{ name: 'vigil-node', ok: true }], [{ name: 'vigil-lab', ok: true }]];

function assertAfter(events, first) {
  for (const name of ['vigil-node', 'vigil-lab']) {
    assert.ok(events.indexOf(`start ${name}`) > events.indexOf(first), `${name} must start after "${first}": ${events.join(', ')}`);
  }
}

test('a reader starts only after the sync ended', async () => {
  const { events, readers } = await lanes();
  assertAfter(events, 'end import-sync');
  assert.deepEqual(verdicts(readers), BOTH_RAN);
});

test('both readers run when the sync fails', async () => {
  const { events, readers } = await lanes({ fail: ['import-sync'] });
  assertAfter(events, 'end import-sync');
  assert.deepEqual(verdicts(readers), BOTH_RAN);
});

test('both readers run when bins failed and the sync is skipped', async () => {
  const { events, heavy, readers } = await lanes({ fail: ['bins'] });
  assert.ok(!events.includes('start import-sync'));
  assert.equal(heavy.value.at(-1).reason, 'bins failed');
  assertAfter(events, 'end bins');
  assert.deepEqual(verdicts(readers), BOTH_RAN);
});

test('both readers run after the sync when shader-drift fails', async () => {
  const { events, readers } = await lanes({ fail: ['shader-drift'] });
  assertAfter(events, 'end import-sync');
  assert.deepEqual(verdicts(readers), BOTH_RAN);
});

test('both readers run when no sync is in scope', async () => {
  for (const options of [{ inScope: false }, { bins: false }]) {
    const { events, readers } = await lanes(options);
    assert.ok(!events.includes('start import-sync'));
    assert.deepEqual(verdicts(readers), BOTH_RAN);
  }
});

test('a lane that throws leaves no reader waiting', async () => {
  const cases = [
    { throws: ['shader-drift'] },
    { throws: ['bins'] },
    { throws: ['import-sync'] },
    { copyBins: () => { throw new Error('no binary to copy'); } },
  ];
  for (const options of cases) {
    const { heavy, readers } = await lanes(options);
    assert.equal(heavy.status, 'rejected');
    assert.deepEqual(verdicts(readers), BOTH_RAN);
  }
});
