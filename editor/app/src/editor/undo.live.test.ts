// Delete, undo and save against a real engine: the saved scene must equal a save without the edit.
//
// Starts its own paused server (`liveEngine.ts`) over a temporary copy of the gallery and writes only
// there.

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { componentSet } from '../protocol/commands';
import { ProtocolClient } from '../protocol/client';
import { loadEntityRefs } from './entityRefs';
import { copyGallery, engineUnavailable, serve, SLOW_MS, suiteFolder } from './liveEngine';
import { mutationToEntries } from './mutations';
import { type CallFn, type EntityId, UndoHistory, executeRedo, executeUndo, joinDeletes, stepDiagnostic } from './undo';

interface Session {
  readonly call: CallFn;
  /** A second client of the same engine. */
  readonly agent: CallFn;
  readonly history: UndoHistory;
  readonly rows: () => Promise<{ entity: EntityId; components: Record<string, unknown> & { Name?: string } }[]>;
  readonly named: (name: string) => Promise<EntityId>;
  readonly remove: (entity: EntityId) => Promise<void>;
  /** Saves to `file` in the scene folder and returns its text. */
  readonly save: (file: string) => Promise<string>;
}

const unavailable = await engineUnavailable();
if (unavailable !== null) console.warn(`undo.live.test.ts skipped: ${unavailable}`);

describe.skipIf(unavailable !== null)(
  `undo against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temp = suiteFolder('ludion-undo-', (folder) =>
      copyGallery(folder, ['camera-rig.yaml', 'ragdoll-skinned.yaml', 'prefab-clips.yaml', 'paths', 'meshes', 'prefabs']),
    );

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
          const facts = await loadEntityRefs(call);
          history.setEntityRefs(facts.refs, facts.fields);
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

    type Row = { entity: EntityId; components: Record<string, unknown> & { Name?: string } };

    /** A scene of the temporary folder served to two clients, with a history for the first. */
    async function session(scene: string, body: (s: Session) => Promise<void>): Promise<void> {
      const { url, child } = await serve(join(temp, scene), { paused: true });
      const client = new ProtocolClient();
      const agent = new ProtocolClient();
      try {
        await client.connect(url, SLOW_MS);
        await agent.connect(url, SLOW_MS);
        const call: CallFn = (cmd) => client.call(cmd);
        const history = new UndoHistory();
        const facts = await loadEntityRefs(call);
        history.setEntityRefs(facts.refs, facts.fields);
        const rows = async (): Promise<Row[]> => {
          const body = await call({ method: 'query.entities', params: { filter: [], include: ['Name', 'Parent'] } });
          return (body as unknown as { entities: Row[] }).entities;
        };
        await body({
          call,
          agent: (cmd) => agent.call(cmd),
          history,
          rows,
          named: async (name) => (await rows()).find((row) => row.components.Name === name)!.entity,
          remove: async (entity) => {
            const command = { method: 'entity.destroy' as const, params: { entity } };
            history.pushGroup(mutationToEntries({ command, body: await call(command) }));
          },
          save: async (file) => {
            await call({ method: 'scene.save', params: { path: file, force: true } });
            return readFileSync(join(temp, file), 'utf8');
          },
        });
      } finally {
        client.close();
        agent.close();
        child.kill();
      }
    }

    const spawnUnder = async (s: Session, name: string, parent: string | null): Promise<void> => {
      const components = { Name: name, Transform: {}, ...(parent === null ? {} : { Parent: await s.named(parent) }) };
      await s.call({ method: 'entity.spawn', params: { components } });
    };

    /** `top` > `parent` > (`a` > `leaf`), `b`, `c`, with a bystander in between, all out of order. */
    const family = async (s: Session): Promise<void> => {
      for (const [name, parent] of [
        ['top', null],
        ['parent', 'top'],
        ['b', 'parent'],
        ['bystander', null],
        ['a', 'parent'],
        ['c', 'parent'],
        ['leaf', 'a'],
      ] as const) {
        await spawnUnder(s, name, parent);
      }
    };

    it(
      'a deleted subtree comes back into its places, and with it what another client added to it',
      () =>
        session('camera-rig.yaml', async (s) => {
          await family(s);
          const unedited = await s.save('unedited-family.yaml');
          await s.remove(await s.named('parent'));

          expect(await executeUndo(s.history, s.call)).toMatchObject({ ok: true });
          expect(await s.save('undone-family.yaml')).toBe(unedited);
          expect(await executeRedo(s.history, s.call)).toMatchObject({ ok: true });
          expect(await executeUndo(s.history, s.call)).toMatchObject({ ok: true });
          expect(await s.save('again-family.yaml')).toBe(unedited);

          await s.agent({
            method: 'entity.spawn',
            params: { components: { Name: 'theirs', Parent: await s.named('parent') } },
          });
          const joined = await s.save('joined-family.yaml');
          expect(await executeRedo(s.history, s.call)).toMatchObject({ ok: true });
          expect((await s.rows()).map((row) => row.components.Name)).not.toContain('theirs');
          expect(await executeUndo(s.history, s.call)).toMatchObject({ ok: true });
          expect(await s.save('rejoined-family.yaml')).toBe(joined);
        }),
      120_000,
    );

    it(
      'two subtrees deleted as one step come back, go again and come back',
      () =>
        session('camera-rig.yaml', async (s) => {
          await family(s);
          await spawnUnder(s, 'tip', 'bystander');
          /** Who exists, and under whom. */
          const tree = async (): Promise<string[]> => {
            const rows = await s.rows();
            const nameOf = (id: unknown) =>
              rows.find((row) => row.entity.index === (id as EntityId).index)?.components.Name;
            return rows
              .map(({ components }) => `${components.Name} under ${components.Parent ? nameOf(components.Parent) : '-'}`)
              .sort();
          };
          const before = await tree();
          const deletes = [];
          for (const name of ['a', 'bystander']) {
            const command = { method: 'entity.destroy' as const, params: { entity: await s.named(name) } };
            deletes.push(mutationToEntries({ command, body: await s.call(command) }));
          }
          s.history.pushGroup(joinDeletes(deletes));
          const after = await tree();
          expect(after).toHaveLength(before.length - 4);

          expect(await executeUndo(s.history, s.call)).toMatchObject({ ok: true });
          expect(await tree()).toEqual(before);
          expect(await executeRedo(s.history, s.call)).toMatchObject({ ok: true });
          expect(await tree()).toEqual(after);
          expect(await executeUndo(s.history, s.call)).toMatchObject({ ok: true });
          expect(await tree()).toEqual(before);
        }),
      120_000,
    );

    it(
      'takes nothing back when another client has deleted the parent of the deleted subtree',
      () =>
        session('camera-rig.yaml', async (s) => {
          await family(s);
          const bystander = await s.named('bystander');
          const command = componentSet(bystander, 'Transform', { translation: [1, 0, 0] });
          s.history.pushGroup(mutationToEntries({ command, body: await s.call(command) }));
          await s.remove(await s.named('parent'));
          await s.agent({ method: 'entity.destroy', params: { entity: await s.named('top') } });
          const count = (await s.rows()).length;
          const before = await s.save('before-orphans.yaml');

          const result = await executeUndo(s.history, s.call);

          expect(result).toMatchObject({ ok: false });
          expect((await s.rows()).length).toBe(count);
          expect(await s.save('after-orphans.yaml')).toBe(before);
          expect(stepDiagnostic(result!)!.message).toContain('This delete can no longer be undone.');
          expect(await executeUndo(s.history, s.call)).toMatchObject({ ok: true });
          expect(await s.save('older-undone.yaml')).not.toBe(before);
        }),
      120_000,
    );

    it(
      'a deleted prefab instance with a part rotated by -0.0 comes back without a new override',
      () =>
        session('prefab-clips.yaml', async (s) => {
          const lid = await s.named('opening/lid');
          const body = await s.call({ method: 'component.get', params: { entity: lid, component: 'Transform' } });
          const value = (body as unknown as { value: Record<string, unknown> }).value;
          await s.call(componentSet(lid, 'Transform', { ...value, rotation: [-0, -0, -0] }));
          const unedited = await s.save('unedited-prefab.yaml');
          expect(unedited).toContain('-0.0');
          await s.remove(await s.named('opening/base'));

          expect(await executeUndo(s.history, s.call)).toMatchObject({ ok: true });
          expect(await s.save('undone-prefab.yaml')).toBe(unedited);
        }),
      120_000,
    );

    it(
      'undoes a move and a u64 edit, and leaves what a second client did since',
      async () => {
        const { url, child } = await serve(join(temp, 'camera-rig.yaml'), { paused: true });
        const client = new ProtocolClient();
        const agent = new ProtocolClient();
        try {
          await client.connect(url, SLOW_MS);
          await agent.connect(url, SLOW_MS);
          const call: CallFn = (cmd) => client.call(cmd);
          const named = { method: 'query.entities' as const, params: { filter: ['Name'], include: ['Name'] } };
          const listed = (await call(named)) as unknown as {
            entities: { entity: EntityId; components: { Name: string } }[];
          };
          const hero = listed.entities.find((e) => e.components.Name === 'hero')!.entity;
          const read = async (component: string): Promise<Record<string, unknown>> => {
            const body = await call({ method: 'component.get', params: { entity: hero, component } });
            return (body as unknown as { value: Record<string, unknown> }).value;
          };
          const history = new UndoHistory();
          const facts = await loadEntityRefs(call);
          history.setEntityRefs(facts.refs, facts.fields);
          const edit = async (component: string, change: Record<string, unknown>): Promise<void> => {
            const command = componentSet(hero, component, { ...(await read(component)), ...change });
            history.pushGroup(mutationToEntries({ command, body: await call(command) }));
          };
          const undo = async (): Promise<void> => {
            const result = await executeUndo(history, call);
            expect(result).toMatchObject({ ok: true });
            expect(stepDiagnostic(result!)).toBeNull();
          };

          const start = await read('Transform');
          await edit('Transform', { translation: [0.1, 0, 0] });
          await agent.call(componentSet(hero, 'Transform', { ...(await read('Transform')), rotation: [0, 45, 0] }));
          await undo();
          const back = await read('Transform');
          expect(back.translation ?? [0, 0, 0]).toEqual(start.translation ?? [0, 0, 0]);
          expect(back.rotation).toEqual([0, 45, 0]);

          await call(componentSet(hero, 'AnimGraphState', { entered: 9007199254740993n }));
          await edit('AnimGraphState', { entered: 9007199254740995n });
          await undo();
          expect((await read('AnimGraphState')).entered).toBe(9007199254740993n);
        } finally {
          client.close();
          agent.close();
          child.kill();
        }
      },
      120_000,
    );
  },
);
