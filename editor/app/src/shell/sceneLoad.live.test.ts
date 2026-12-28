// Picking a scene in Edit mode against a real engine, where a load starts the sim again: the editor
// pauses it once more, so the played question is not asked at every save that follows.
//
// Starts its own running server (`editor/liveEngine.ts`) over a temporary copy of the gallery and
// writes only there.

import { cpSync, mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, describe, expect, it } from 'vitest';
import { engineUnavailable, repo, serve, SLOW_MS } from '../editor/liveEngine';
import { ProtocolClient } from '../protocol/client';
import { nextStart, type StartFrame } from './playedWorld';
import { loadScene } from './sceneLoad';
import { createSceneSaver } from './sceneSave';

const unavailable = await engineUnavailable();
if (unavailable !== null) console.warn(`sceneLoad.live.test.ts skipped: ${unavailable}`);

describe.skipIf(unavailable !== null)(
  `a scene picked in Edit mode on a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temp = mkdtempSync(join(tmpdir(), 'ludion-load-'));
    cpSync(join(repo, 'examples', 'gallery'), temp, { recursive: true });
    afterAll(() => rmSync(temp, { recursive: true, force: true, maxRetries: 5 }), SLOW_MS);

    it('stays paused after the load, so the second save does not ask', async () => {
      const path = 'camera-rig.yaml';
      const { url, child } = await serve(join(temp, path), { paused: false });
      const client = new ProtocolClient();
      const frames: string[] = [];
      try {
        await client.connect(url, SLOW_MS);
        const frame = async (label: string): Promise<number> => {
          const at = (await client.callFull({ method: 'sim.hash' })).frame!;
          frames.push(`${label} ${at}`);
          return at;
        };
        const wait = () => new Promise((resolve) => setTimeout(resolve, 500));

        let start: StartFrame = nextStart(null, { type: 'connected' });
        client.onEvent((event) => {
          if (event.event !== 'scene.changed') return;
          const kind = event.data.kind;
          frames.push(`event ${kind} ${event.frame}`);
          start = nextStart(start, { type: 'changed', kind, frame: event.frame ?? null });
        });
        await client.subscribe('scene.changed');

        await wait();
        await client.call({ method: 'sim.pause' });
        await frame('Edit');
        await loadScene({
          load: () => client.call({ method: 'scene.load', params: { path } }),
          mode: () => 'edit',
          pause: () => client.call({ method: 'sim.pause' }),
          resume: () => client.call({ method: 'sim.resume' }),
          pauseFailed: (error) => {
            throw error;
          },
        });
        await wait();
        const picked = await frame('picked');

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
            load: () => Promise.reject(new Error('no reload is chosen here')),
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
          expect(result.kind).toBe('saved');
          if (result.kind === 'saved') start = nextStart(start, { type: 'saved', frame: result.frame });
          frames.push(`save asked=${asked}`);
          await frame('after save');
        };

        await save();
        const first = asked;
        await wait();
        await save();
        console.info(frames.join(', '));
        expect(asked, frames.join(', ')).toBe(first);
        expect(await frame('end'), frames.join(', ')).toBe(picked);
      } finally {
        client.close();
        child.kill();
      }
    }, 120_000);
  },
);
