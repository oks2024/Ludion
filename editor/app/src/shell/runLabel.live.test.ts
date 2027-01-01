// The Play/Edit label against a real engine that a second client runs.
//
// Starts its own paused server (`liveEngine.ts`) and writes nothing.

import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { EditorMode } from '../App';
import { engineUnavailable, repo, serve, SLOW_MS } from '../editor/liveEngine';
import { ProtocolClient } from '../protocol/client';
import { FRESH_WATCH, parseRun, runLabel, watchPoll } from './runLabel';

const unavailable = await engineUnavailable();
if (unavailable !== null) console.warn(`runLabel.live.test.ts skipped: ${unavailable}`);

const POLL_MS = 300;

describe.skipIf(unavailable !== null)(
  `the run label against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    it('follows a second client’s resume, and stays Play at the lowest speed', async () => {
      const { url, child } = await serve(join(repo, 'examples', 'gallery', 'camera-rig.yaml'), { paused: true });
      const editor = new ProtocolClient();
      const agent = new ProtocolClient();
      try {
        await editor.connect(url, SLOW_MS);
        await agent.connect(url, SLOW_MS);
        let watch = FRESH_WATCH;
        let label: EditorMode = 'edit';
        let asked = 0;
        const poll = async (): Promise<void> => {
          const { frame } = await editor.callFull({ method: 'query.entities', params: { filter: [], include: [] } });
          const step = watchPoll(watch, label, frame);
          watch = step.watch;
          if (step.ask) {
            asked += 1;
            const run = parseRun(await editor.call({ method: 'engine.describe' }));
            if (run !== null) label = runLabel(run);
          }
          await new Promise((resolve) => setTimeout(resolve, POLL_MS));
        };

        for (let i = 0; i < 3; i += 1) await poll();
        expect({ label, asked }).toEqual({ label: 'edit', asked: 0 });

        await agent.call({ method: 'sim.resume' });
        for (let i = 0; i < 6; i += 1) await poll();
        expect(label).toBe('play');

        await agent.call({ method: 'sim.set_speed', params: { speed: 1 / 64 } });
        asked = 0;
        for (let i = 0; i < 20; i += 1) {
          await poll();
          expect(label).toBe('play');
        }
        // A tick takes about a second, so polls stand still in between.
        expect(asked).toBeGreaterThan(0);
        expect(asked).toBeLessThanOrEqual(3);
      } finally {
        editor.close();
        agent.close();
        child.kill();
      }
    }, 120_000);
  },
);
