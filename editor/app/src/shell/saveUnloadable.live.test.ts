// A save the engine refuses because the scene would not open again, against a real engine: the copy,
// the replacement, and a file changed on disk in between.
//
// Starts its own server (`editor/liveEngine.ts`) over a temporary copy of the gallery and writes
// only there.

import { appendFileSync, cpSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, describe, expect, it } from 'vitest';
import { engineUnavailable, repo, said, serve, SLOW_MS } from '../editor/liveEngine';
import { ProtocolClient } from '../protocol/client';
import { createSceneSaver } from './sceneSave';

const unavailable = await engineUnavailable();
if (unavailable !== null) console.warn(`saveUnloadable.live.test.ts skipped: ${unavailable}`);

describe.skipIf(unavailable !== null)(
  `a save that would not open, against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temp = mkdtempSync(join(tmpdir(), 'ludion-unloadable-'));
    cpSync(join(repo, 'examples', 'gallery'), temp, { recursive: true });
    afterAll(() => rmSync(temp, { recursive: true, force: true, maxRetries: 5 }), SLOW_MS);

    it('copies, replaces, and says when the file changed', async () => {
      const path = 'camera-rig.yaml';
      const read = (file: string): string => readFileSync(join(temp, file), 'utf8');
      const original = read(path);
      const { url, child } = await serve(join(temp, path), { paused: true });
      const client = new ProtocolClient();
      try {
        await client.connect(url, SLOW_MS);
        await client.call({ method: 'scene.load', params: { path } });
        const listed = (await client.call({
          method: 'query.entities',
          params: { filter: ['Name'], include: ['Name'] },
        })) as unknown as { entities: { entity: { index: number; generation: number } }[] };
        const [part, skin] = listed.entities;
        await client.call({
          method: 'component.set',
          params: { entity: part!.entity, component: 'SkinBone', value: { skin: skin!.entity, bone: 'root' } },
        });

        let answer = 'cancel';
        const asked: string[] = [];
        const saver = createSceneSaver();
        const save = () =>
          saver(
            {
              path,
              generator: { kind: 'none' },
              unsaved: path,
              startFrame: () => null,
              scene: () => 0,
              settleCompare: () => Promise.resolve(),
              load: (p) => client.call({ method: 'scene.load', params: { path: p } }),
              call: (command, onRequestId) => client.callFull(command, onRequestId),
              choose: (request) => {
                asked.push(request.message);
                return Promise.resolve(answer);
              },
              onSaveStarted: () => () => {},
              onPlayedConfirmed: () => {},
              takenPaths: async () => readdirSync(temp).filter((file) => file.endsWith('.yaml')),
            },
            { playedAccepted: true },
          );

        await expect(save()).resolves.toEqual({ kind: 'cancelled' });
        expect(read(path)).toBe(original);

        answer = 'copy';
        const copied = await save();
        expect(copied, said(copied)).toMatchObject({ kind: 'saved', copyPath: 'camera-rig-copy.yaml' });
        const checked = await client.call({ method: 'scene.check', params: { path: 'camera-rig-copy.yaml' } });
        expect(checked).toMatchObject({ kind: 'scene_checked', valid: false });
        expect(read(path)).toBe(original);

        answer = 'cancel';
        appendFileSync(join(temp, path), '# theirs\n');
        await expect(save()).resolves.toEqual({ kind: 'cancelled' });
        expect(asked.at(-1)).toContain('changed on disk');
        expect(read(path)).toBe(`${original}# theirs\n`);
        writeFileSync(join(temp, path), original);

        answer = 'replace';
        const replaced = await save();
        expect(replaced, said(replaced)).toMatchObject({ kind: 'saved' });
        expect(read(path)).not.toBe(original);
      } finally {
        client.close();
        child.kill();
      }
    }, 120_000);
  },
);
