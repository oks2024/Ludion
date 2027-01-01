// Class gate: the main session's client is gated where it is made, only the gate's step holds the
// raw call, and every method the app names is classed as held or passing.

import { readFileSync, readdirSync } from 'node:fs';
import { extname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { isMutation } from './editGate';

const APP_SRC_DIR = fileURLToPath(new URL('../', import.meta.url));
const sources = readdirSync(APP_SRC_DIR, { recursive: true })
  .filter((entry) => ['.ts', '.tsx'].includes(extname(entry)))
  .map((entry) => entry.split('\\').join('/'))
  .filter((path) => !path.endsWith('.d.ts') && !path.includes('.test.'))
  .map((path) => ({ path, text: readFileSync(join(APP_SRC_DIR, path)).toString() }));

const offenders = (pattern: RegExp, allowed: readonly string[]): string[] =>
  sources.filter((s) => !allowed.includes(s.path) && pattern.test(s.text)).map((s) => s.path);

/** These dial an engine of their own (a stage), or only capture a profile. */
const OWN_CLIENTS = ['perf/PerformanceView.tsx', 'views/EffectsView.tsx', 'views/ModelsView.tsx', 'views/VoxelArtistView.tsx'];

const PASSING = [
  'ai.describe', 'asset.reload', 'component.get', 'engine.describe', 'engine.snapshot', 'input.inject', 'prefab.overrides',
  'profile.capture', 'query.entities', 'render.bounds', 'render.debug', 'render.dump_graph', 'render.gi_rebake',
  'render.screenshot', 'render.size', 'render.view', 'scene.check', 'sim.hash', 'sim.pause', 'sim.resume', 'sim.set_speed', 'sim.step',
  'stream.subscribe', 'stream.unsubscribe',
];

describe('edit gate sites', () => {
  it('every main-session client is gated where it is made', () => {
    expect(offenders(/(?<!gateClient\()new ProtocolClient\(/, OWN_CLIENTS)).toEqual([]);
  });

  it('only the protocol client opens a socket', () => {
    expect(offenders(/new WebSocket\(|\.send\(JSON|ws\.send\(/, ['protocol/client.ts'])).toEqual([]);
  });

  it('only the undo step runs inside the gate', () => {
    expect(offenders(/\.step\(\(raw/, ['App.tsx'])).toEqual([]);
  });

  it('every method the app sends is classed', () => {
    const named = sources.flatMap((s) => [...s.text.matchAll(/method:\s*['"]([a-z_]+\.[a-z_]+)['"]/g)].map((m) => m[1]!));
    expect([...new Set(named)].filter((m) => !isMutation(m) && !PASSING.includes(m))).toEqual([]);
  });
});
