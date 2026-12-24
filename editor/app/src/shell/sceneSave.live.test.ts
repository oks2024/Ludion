// The played question against a real engine: it comes once for a game that has run, not again while
// the sim is paused however much is edited, and again once the world has advanced.
//
// Starts its own running server (`editor/liveEngine.ts`) over a temporary copy of the gallery and
// writes only there.

import { cpSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, describe, expect, it } from 'vitest';
import { engineUnavailable, repo, serve } from '../editor/liveEngine';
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
    afterAll(() => rmSync(temp, { recursive: true, force: true, maxRetries: 5 }));

    it('asks once per run of the world, not once per save', async () => {
      // `scene.save` takes a path relative to the served scene's directory.
      const path = 'camera-rig.yaml';
      const { url, child } = await serve(join(temp, path), { paused: false });
      const client = new ProtocolClient();
      try {
        await client.connect(url);
        const frame = async (): Promise<number> => (await client.callFull({ method: 'sim.hash' })).frame!;
        const playPast = async (from: number): Promise<void> => {
          await client.call({ method: 'sim.resume' });
          await expect.poll(frame, { timeout: 30_000 }).toBeGreaterThan(from);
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
            dirty: true,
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
          });
          expect(result.kind).toBe('saved');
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
