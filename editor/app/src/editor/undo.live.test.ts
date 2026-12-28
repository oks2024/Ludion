// Delete, undo and save against a real engine: the saved scene must equal a save without the edit.
//
// Starts its own paused server (`liveEngine.ts`) over a temporary copy of the gallery and writes only
// there.

import { cpSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, describe, expect, it } from 'vitest';
import { ProtocolClient } from '../protocol/client';
import { loadEntityRefs } from './entityRefs';
import { engineUnavailable, repo, serve, SLOW_MS } from './liveEngine';
import { mutationToEntries } from './mutations';
import { type CallFn, type EntityId, UndoHistory, executeRedo, executeUndo } from './undo';

const unavailable = await engineUnavailable();
if (unavailable !== null) console.warn(`undo.live.test.ts skipped: ${unavailable}`);

describe.skipIf(unavailable !== null)(
  `undo against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temp = mkdtempSync(join(tmpdir(), 'ludion-undo-'));
    cpSync(join(repo, 'examples', 'gallery'), temp, { recursive: true });
    afterAll(() => rmSync(temp, { recursive: true, force: true, maxRetries: 5 }), SLOW_MS);

    it.each([
      ['camera-rig.yaml', 'hero'],
      ['ragdoll-skinned.yaml', 'torso'],
    ])(
      '%s: deleting %s and undoing saves the scene unchanged, also after redo and undo',
      async (scene, name) => {
        const { url, child } = await serve(join(temp, scene), { paused: true });
        const client = new ProtocolClient();
        try {
          await client.connect(url, SLOW_MS);
          const call: CallFn = (cmd) => client.call(cmd);
          const save = async (file: string): Promise<string> => {
            // The wire takes a path under the content root, the served scene's directory.
            await call({ method: 'scene.save', params: { path: file, force: true } });
            return readFileSync(join(temp, file), 'utf8');
          };
          const unedited = await save(`unedited-${scene}`);

          const named = { method: 'query.entities' as const, params: { filter: ['Name'], include: ['Name'] } };
          const listed = (await call(named)) as unknown as {
            entities: { entity: EntityId; components: { Name: string } }[];
          };
          const victim = listed.entities.find((e) => e.components.Name === name)!.entity;
          const history = new UndoHistory();
          history.setEntityRefs(await loadEntityRefs(call));
          const command = { method: 'entity.destroy' as const, params: { entity: victim } };
          history.pushGroup(mutationToEntries({ command, body: await call(command) }));

          const done = { ok: true };
          const undone = await executeUndo(history, call);
          expect(undone).toMatchObject(done);
          expect(undone).not.toHaveProperty('unrestored');
          expect(await save(`undone-${scene}`)).toBe(unedited);

          expect(await executeRedo(history, call)).toMatchObject(done);
          const again = await executeUndo(history, call);
          expect(again).toMatchObject(done);
          expect(again).not.toHaveProperty('unrestored');
          expect(await save(`again-${scene}`)).toBe(unedited);
        } finally {
          client.close();
          child.kill();
        }
      },
      120_000,
    );
  },
);
