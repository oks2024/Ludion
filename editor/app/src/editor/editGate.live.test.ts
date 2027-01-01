// Two undos that overlap, against a real engine: the saved scene must equal a save without the edits.
//
// Starts its own paused server (`liveEngine.ts`) over a temporary copy of the gallery and writes only
// there.

import type { Command } from '@ludion/protocol';
import { cpSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, describe, expect, it } from 'vitest';
import { ProtocolClient } from '../protocol/client';
import { componentSet } from '../protocol/commands';
import { gateClient, gateFor } from './editGate';
import { loadEntityRefs } from './entityRefs';
import { engineUnavailable, repo, serve, SLOW_MS } from './liveEngine';
import { mutationToEntries } from './mutations';
import { type CallFn, type EntityId, UndoHistory, executeUndo } from './undo';
import { runUndoStep } from './undoStep';

const unavailable = await engineUnavailable();
if (unavailable !== null) console.warn(`editGate.live.test.ts skipped: ${unavailable}`);

describe.skipIf(unavailable !== null)(
  `overlapping undos against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temp = mkdtempSync(join(tmpdir(), 'ludion-gate-'));
    cpSync(join(repo, 'examples', 'gallery'), temp, { recursive: true });
    afterAll(() => rmSync(temp, { recursive: true, force: true, maxRetries: 5 }), SLOW_MS);

    // The second undo is pressed at once, or while the first one's repair is reading the world.
    it.each(['at once', 'during the repair'] as const)(
      'camera-rig: two undos, the second %s, save the scene unchanged',
      async (when) => {
        const { url, child } = await serve(join(temp, 'camera-rig.yaml'), { paused: true });
        const client = new ProtocolClient();
        let onRead = (): void => {};
        const send = client.callFull.bind(client);
        client.callFull = (command, onRequestId) => {
          const reply = send(command, onRequestId);
          if (command.method === 'query.entities') onRead();
          return reply;
        };
        gateClient(client, () => 0, () => {});
        try {
          await client.connect(url, SLOW_MS);
          const call: CallFn = (cmd) => client.call(cmd);
          const file = `${when.replaceAll(' ', '-')}.yaml`;
          const save = async (): Promise<string> => {
            await call({ method: 'scene.save', params: { path: file, force: true } });
            return readFileSync(join(temp, file), 'utf8');
          };
          const unedited = await save();

          const include = ['Name', 'CameraRig'];
          const listed = (await call({ method: 'query.entities', params: { filter: ['Name'], include } })) as unknown as {
            entities: { entity: EntityId; components: { Name: string; CameraRig?: object } }[];
          };
          const named = (name: string) => listed.entities.find((e) => e.components.Name === name)!;
          const camera = named('camera');
          const history = new UndoHistory();
          const facts = await loadEntityRefs(call);
          history.setEntityRefs(facts.refs, facts.fields);
          const edit = componentSet(camera.entity, 'CameraRig', { ...camera.components.CameraRig, rig: { mode: { track: { path: 'paths/camera-track.path.yaml', offset: [0, 3, 6] } } } });
          const edited = async (command: Command) => history.pushGroup(mutationToEntries({ command, body: await call(command) }));
          await edited(edit);
          await edited({ method: 'entity.destroy', params: { entity: named('hero').entity } });

          const undo = () => gateFor(client).step((raw) => runUndoStep(history, executeUndo, raw));
          let second: ReturnType<typeof undo> | null = null;
          if (when === 'during the repair') {
            onRead = () => {
              onRead = () => {};
              second = undo();
            };
          }
          const first = undo();
          second ??= when === 'at once' ? undo() : null;
          const reports = [await first, await second!];
          // The first brings the hero back; the second undoes the partial `rig`, which the engine filled.
          expect(reports[0]).toMatchObject({ edited: true, diagnostic: null });
          const note = '`rig` of `CameraRig` may have been changed since; it was overwritten.';
          expect(reports[1]).toMatchObject({ edited: true, diagnostic: { message: note } });
          expect(await save()).toBe(unedited);
        } finally {
          client.close();
          child.kill();
        }
      },
      120_000,
    );
  },
);
