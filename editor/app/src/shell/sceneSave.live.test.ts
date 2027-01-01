// The played question against a real engine: it comes once for a game that has run, not again while
// the sim is paused however much is edited, and again once the world has advanced. And a based scene
// after `engine.restore`: it saves as it is, unless its base changed on disk since, which loses the
// base record and offers a full copy.
//
// Starts its own server (`editor/liveEngine.ts`) over a temporary project folder and writes only
// there.

import { cpSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, describe, expect, it } from 'vitest';
import { engineUnavailable, repo, said, serve, SLOW_MS } from '../editor/liveEngine';
import { ProtocolClient } from '../protocol/client';
import { nextStart, type StartFrame } from './playedWorld';
import { createSceneSaver } from './sceneSave';

const unavailable = await engineUnavailable();
if (unavailable !== null) console.warn(`sceneSave.live.test.ts skipped: ${unavailable}`);

describe.skipIf(unavailable !== null)(
  `the played question against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temp = mkdtempSync(join(tmpdir(), 'ludion-save-'));
    cpSync(join(repo, 'examples', 'gallery'), temp, { recursive: true });
    afterAll(() => rmSync(temp, { recursive: true, force: true, maxRetries: 5 }), SLOW_MS);

    it('asks once per run of the world, not once per save', async () => {
      // `scene.save` takes a path relative to the served scene's directory.
      const path = 'camera-rig.yaml';
      const { url, child } = await serve(join(temp, path), { paused: false });
      const client = new ProtocolClient();
      try {
        await client.connect(url, SLOW_MS);
        const frame = async (): Promise<number> => (await client.callFull({ method: 'sim.hash' })).frame!;
        const playPast = async (from: number): Promise<void> => {
          await client.call({ method: 'sim.resume' });
          await expect.poll(frame, { timeout: SLOW_MS }).toBeGreaterThan(from);
          await client.call({ method: 'sim.pause' });
        };

        const listed = (await client.call({
          method: 'query.entities',
          params: { filter: ['Name'], include: ['Name'] },
        })) as unknown as { entities: { entity: { index: number; generation: number }; components: { Name: string } }[] };
        const camera = listed.entities.find((e) => e.components.Name === 'camera')!.entity;
        const move = (x: number) =>
          client.call({
            method: 'component.set',
            params: {
              entity: camera,
              component: 'Transform',
              value: { translation: [x, 3.2, 4.5], rotation: [-31, 0, 0] },
            },
          });

        let start: StartFrame = nextStart(null, { type: 'connected' });
        let asked = 0;
        const saver = createSceneSaver();
        const save = async (): Promise<void> => {
          const result = await saver({
            path,
            generator: { kind: 'none' },
            unsaved: path,
            startFrame: () => start,
            scene: () => 0,
            settleCompare: () => Promise.resolve(),
            load: (p) => client.call({ method: 'scene.load', params: { path: p } }),
            call: (command, onRequestId) => client.callFull(command, onRequestId),
            choose: () => {
              asked += 1;
              return Promise.resolve('save');
            },
            onSaveStarted: () => () => {},
            onPlayedConfirmed: (at) => {
              start = nextStart(start, { type: 'confirmed', frame: at });
            },
            takenPaths: async () => [],
          });
          expect(result.kind, said(result)).toBe('saved');
          if (result.kind === 'saved') start = nextStart(start, { type: 'saved', frame: result.frame });
        };

        await playPast(0);
        const paused = await frame();
        await move(1);
        await save();
        expect(asked).toBe(1);

        await move(2);
        await save();
        expect(asked).toBe(1);
        expect(await frame()).toBe(paused);

        await playPast(paused);
        await save();
        expect(asked).toBe(2);
      } finally {
        client.close();
        child.kill();
      }
    }, 120_000);
  },
);

const BASE = `format: 1
seed: 7
entities:
  - name: eye
    components:
      Transform: {}
      Camera: {}
  - name: sun
    components:
      DirectionalLight: {}
`;

/** A scene over `base.yaml` with one entity of its own. */
const based = (own: string): string => `format: 1
base: base.yaml
entities:
  - name: ${own}
    components:
      Transform: {}
`;

/**
 * A served engine over `temp` whose world is `variant.yaml`, snapshot, then restored after
 * `other.yaml` was loaded; `meanwhile` runs just before the restore. Its saver answers a question
 * with a copy and records its title in `asked`.
 */
async function restoredVariant(temp: string, meanwhile: () => void = () => {}) {
  writeFileSync(join(temp, 'base.yaml'), BASE);
  writeFileSync(join(temp, 'variant.yaml'), based('crate'));
  writeFileSync(join(temp, 'other.yaml'), based('gate'));
  const { url, child } = await serve(join(temp, 'variant.yaml'), { paused: true });
  const client = new ProtocolClient();
  const close = () => {
    client.close();
    child.kill();
  };
  try {
    await client.connect(url, SLOW_MS);
    const load = (path: string) => client.call({ method: 'scene.load', params: { path } });
    await load('variant.yaml');
    const taken = await client.call({ method: 'engine.snapshot' });
    if (taken.kind !== 'snapshot') throw new Error(`no snapshot: ${taken.kind}`);
    await load('other.yaml');
    meanwhile();
    await client.call({ method: 'engine.restore', params: { snapshot: taken.snapshot } });

    const listed = (await client.call({
      method: 'query.entities',
      params: { filter: ['Name'], include: ['Name'] },
    })) as unknown as { entities: { entity: { index: number; generation: number }; components: { Name: string } }[] };
    const crate = listed.entities.find((e) => e.components.Name === 'crate')!.entity;
    const move = (x: number) =>
      client.call({
        method: 'component.set',
        params: { entity: crate, component: 'Transform', value: { translation: [x, 0, 0] } },
      });

    const asked: string[] = [];
    const saver = createSceneSaver();
    const save = (path: string) =>
      saver(
        {
          path,
          generator: { kind: 'none' },
          unsaved: path,
          startFrame: () => null,
          scene: () => 0,
          settleCompare: () => Promise.resolve(),
          load,
          call: (command, onRequestId) => client.callFull(command, onRequestId),
          choose: (request) => {
            asked.push(request.title);
            return Promise.resolve('copy');
          },
          onSaveStarted: () => () => {},
          onPlayedConfirmed: () => {},
          takenPaths: async () => readdirSync(temp).filter((file) => file.endsWith('.yaml')),
        },
        { playedAccepted: true },
      );
    return { move, save, asked, close };
  } catch (error) {
    close();
    throw error;
  }
}

describe.skipIf(unavailable !== null)(
  `a based scene after a restore, against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temps: string[] = [];
    const folder = (): string => {
      const temp = mkdtempSync(join(tmpdir(), 'ludion-copy-'));
      temps.push(temp);
      return temp;
    };
    afterAll(() => {
      for (const temp of temps) rmSync(temp, { recursive: true, force: true, maxRetries: 5 });
    }, SLOW_MS);

    it('writes the copy, leaves the scene and its base alone, then saves the copy unasked', async () => {
      const temp = folder();
      const bytes = () => ['base.yaml', 'variant.yaml'].map((file) => readFileSync(join(temp, file)));
      const { move, save, asked, close } = await restoredVariant(temp, () =>
        writeFileSync(join(temp, 'base.yaml'), BASE.replace('name: sun', 'name: moon')),
      );
      try {
        const before = bytes();

        await move(3.5);
        const first = await save('variant.yaml');
        expect(first, said(first)).toMatchObject({ kind: 'saved', copyPath: 'variant-full.yaml' });
        expect(asked).toEqual(['Save a full copy?']);
        const copy = (): string => readFileSync(join(temp, 'variant-full.yaml'), 'utf8');
        expect(copy()).not.toContain('base:');
        for (const name of ['eye', 'sun', 'crate']) expect(copy()).toContain(`name: ${name}`);
        expect(copy()).not.toContain('name: gate');
        expect(copy()).toContain('3.5');
        expect(bytes()).toEqual(before);

        await move(4.5);
        const second = await save('variant-full.yaml');
        expect(second, said(second)).toMatchObject({ kind: 'saved' });
        expect(second).not.toHaveProperty('copyPath');
        expect(asked).toHaveLength(1);
        expect(copy()).toContain('4.5');
        expect(bytes()).toEqual(before);
      } finally {
        close();
      }
    }, 120_000);

    it('saves the restored scene over its base unasked when the base has not changed', async () => {
      const temp = folder();
      const { move, save, asked, close } = await restoredVariant(temp);
      try {
        await move(3.5);
        const result = await save('variant.yaml');
        expect(result, said(result)).toMatchObject({ kind: 'saved' });
        expect(result).not.toHaveProperty('copyPath');
        expect(asked).toEqual([]);
        const saved = readFileSync(join(temp, 'variant.yaml'), 'utf8');
        expect(saved).toContain('base: base.yaml');
        expect(saved).toContain('3.5');
        expect(saved).not.toContain('name: eye');
        expect(readFileSync(join(temp, 'base.yaml'), 'utf8')).toBe(BASE);
      } finally {
        close();
      }
    }, 120_000);
  },
);
