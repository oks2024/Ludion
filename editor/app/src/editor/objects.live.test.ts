// Adding, duplicating and deleting objects against a real engine: every palette piece is accepted and
// the scene still draws and saves, and a copy survives a save.
//
// Starts its own paused server (`liveEngine.ts`) over a scene written to a temporary folder.

import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, describe, expect, it } from 'vitest';
import { ProtocolClient } from '../protocol/client';
import { duplicateEntity, spawnArchetype } from './entity-ops';
import { loadEntityRefs } from './entityRefs';
import { engineUnavailable, serve, SLOW_MS } from './liveEngine';
import { mutationToEntries } from './mutations';
import { ARCHETYPES, componentsFor, sceneCameras, spawnCommand } from './palette';
import { type CallFn, type EntityId, UndoHistory, executeUndo } from './undo';

const unavailable = await engineUnavailable();
if (unavailable !== null) console.warn(`objects.live.test.ts skipped: ${unavailable}`);

const PREFAB = `format: 1
kind: prefab
name: lamp
entities:
  - name: base
    components:
      Transform: {}
      Mesh: {}
  - name: bulb
    components:
      Parent:
        index: 0
        generation: 0
      Transform: {}
      PointLight: {}
`;

const SCENE = `format: 1
entities:
  - name: camera
    components:
      Transform:
        translation:
          - 0.0
          - 2.0
          - 8.0
      Camera: {}
  - name: table
    components:
      Transform: {}
      Mesh: {}
  - name: leg
    components:
      Parent:
        index: 1
        generation: 0
      Transform:
        translation:
          - 1.0
          - 0.0
          - 0.0
      Mesh: {}
  - name: rope
    components:
      Joint:
        a:
          index: 1
          generation: 0
        b:
          index: 2
          generation: 0
        kind:
          fixed: {}
  - name: hero
    components:
      Transform: {}
      IkTargets:
        targets:
          hand:
            entity:
              index: 5
              generation: 0
      IgnoreCollisions:
        with:
          - index: 5
            generation: 0
  - name: sword
    components:
      Parent:
        index: 4
        generation: 0
      Transform: {}
  - name: lamp
    prefab: lamp.prefab.yaml
    transform:
      translation:
        - -3.0
        - 0.0
        - 0.0
    overrides:
      bulb:
        PointLight:
          intensity: 9.0
`;

type Listed = { entity: EntityId; components: Record<string, unknown> & { Name?: string } };

describe.skipIf(unavailable !== null)(
  `objects against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temp = mkdtempSync(join(tmpdir(), 'ludion-objects-'));
    writeFileSync(join(temp, 'scene.yaml'), SCENE);
    writeFileSync(join(temp, 'lamp.prefab.yaml'), PREFAB);
    afterAll(() => rmSync(temp, { recursive: true, force: true, maxRetries: 5 }), SLOW_MS);

    async function withEngine(body: (context: Context) => Promise<void>): Promise<void> {
      const { url, child } = await serve(join(temp, 'scene.yaml'), { paused: true });
      const client = new ProtocolClient();
      try {
        await client.connect(url, SLOW_MS);
        const call: CallFn = (cmd) => client.call(cmd);
        const list = async (): Promise<Listed[]> => {
          const reply = await call({ method: 'query.entities', params: { filter: [], include: ['Name', 'Parent', 'Camera', 'RenderView', 'Joint', 'Transform', 'PointLight', 'IkTargets', 'IgnoreCollisions', 'CameraRig', 'AudioListener'] } });
          return (reply as unknown as { entities: Listed[] }).entities;
        };
        await body({
          call,
          list,
          id: async (name) => (await list()).find((e) => e.components.Name === name)!.entity,
          save: async (file) => {
            await call({ method: 'scene.save', params: { path: file, force: true } });
            return readFileSync(join(temp, file), 'utf8');
          },
        });
      } finally {
        client.close();
        child.kill();
      }
    }

    type Context = {
      call: CallFn;
      list: () => Promise<Listed[]>;
      id: (name: string) => Promise<EntityId>;
      save: (file: string) => Promise<string>;
    };

    async function history(call: CallFn): Promise<UndoHistory> {
      const out = new UndoHistory();
      const facts = await loadEntityRefs(call);
      out.setEntityRefs(facts.refs, facts.fields);
      return out;
    }

    it(
      'accepts every palette piece, and still draws and saves',
      () =>
        withEngine(async ({ call, list, save }) => {
          for (const archetype of ARCHETYPES) {
            const cameras = sceneCameras((await list()).map((e) => e.components));
            const result = await spawnArchetype(spawnCommand(archetype, componentsFor(archetype, cameras)), call);
            expect(result.error, archetype.id).toBeUndefined();
          }
          const added = (await list()).find((e) => e.components.Name === 'Camera')!;
          expect((await duplicateEntity(added.entity, call)).error).toBeUndefined();
          const main = await list().then((all) => all.find((e) => e.components.Name === 'camera')!);
          expect((await duplicateEntity(main.entity, call)).error).toBeUndefined();
          // Refused with L2101 if the added camera were a second main one.
          await call({ method: 'render.bounds', params: {} });
          await save('pieces.yaml');
        }),
      120_000,
    );

    it(
      'duplicates a parent with its child, and one undo removes both',
      () =>
        withEngine(async ({ call, list, id, save }) => {
          const unedited = await save('unedited.yaml');
          const steps = await history(call);
          const table = await id('table');
          const result = await duplicateEntity(table, call);
          expect(result.error).toBeUndefined();
          const after = await list();
          const copy = after.find((e) => e.components.Name === 'table-2')!;
          const legs = after.filter((e) => e.components.Name === 'leg');
          expect(legs).toHaveLength(2);
          expect(legs.map((e) => e.components.Parent)).toContainEqual(copy.entity);
          await save('duplicated.yaml');

          steps.pushGroup(result.records.flatMap((record) => mutationToEntries(record)));
          expect(await executeUndo(steps, call)).toMatchObject({ ok: true });
          expect(await save('undone.yaml')).toBe(unedited);
        }),
      120_000,
    );

    it(
      'duplicates a prefab instance that saves as an instance',
      () =>
        withEngine(async ({ call, id, list, save }) => {
          const result = await duplicateEntity(await id('lamp/base'), call);
          expect(result.error).toBeUndefined();
          expect(result.notes).toEqual([]);
          const bulb = (await list()).find((e) => e.components.Name === 'lamp-2/bulb')!;
          expect((bulb.components.PointLight as { intensity: number }).intensity).toBe(9);
          const text = await save('instances.yaml');
          expect(text).toContain('name: lamp-2');
          expect(text.match(/prefab: lamp\.prefab\.yaml/g)).toHaveLength(2);
        }),
      120_000,
    );

    it(
      'deletes a parent, and undo brings back the tree and the references to it',
      () =>
        withEngine(async ({ call, id, list, save }) => {
          // By name: a respawn may hand the ids out in another order, which reorders the saved file.
          const shape = async (): Promise<unknown[]> => {
            const all = await list();
            const name = (ref: unknown): unknown =>
              all.find((e) => JSON.stringify(e.entity) === JSON.stringify(ref))?.components.Name ?? ref ?? null;
            return all
              .map(({ components: c }) => {
                const joint = c.Joint as { a: unknown; b: unknown } | undefined;
                return [c.Name, name(c.Parent), name(joint?.a), name(joint?.b), c.Transform ?? null];
              })
              .sort((x, y) => String(x[0]).localeCompare(String(y[0])));
          };
          const before = await shape();
          const steps = await history(call);
          const command = { method: 'entity.destroy' as const, params: { entity: await id('table') } };
          steps.pushGroup(mutationToEntries({ command, body: await call(command) }));
          const undone = await executeUndo(steps, call);
          expect(undone).toMatchObject({ ok: true });
          expect(undone).not.toHaveProperty('unrestored');
          expect(await shape()).toEqual(before);
          await save('after-undo.yaml');
        }),
      120_000,
    );
  
    type Refs = { targets: { hand: { entity: EntityId } } };

    it(
      'points references inside lists and maps of a copy at the copy',
      () =>
        withEngine(async ({ call, id, list }) => {
          const result = await duplicateEntity(await id('hero'), call);
          expect(result.error).toBeUndefined();
          const all = await list();
          const copy = all.find((e) => e.components.Name === 'hero-2')!;
          const sword = all.find((e) => e.components.Name === 'sword' && e.entity.index !== 5)!;
          expect((copy.components.IkTargets as Refs).targets.hand.entity).toEqual(sword.entity);
          expect((copy.components.IgnoreCollisions as { with: EntityId[] }).with).toEqual([sword.entity]);
        }),
      120_000,
    );

    it(
      'brings back references inside lists and maps after a delete is undone',
      () =>
        withEngine(async ({ call, id, list }) => {
          const steps = await history(call);
          const command = { method: 'entity.destroy' as const, params: { entity: await id('hero') } };
          steps.pushGroup(mutationToEntries({ command, body: await call(command) }));
          expect(await executeUndo(steps, call)).toMatchObject({ ok: true });
          const all = await list();
          const hero = all.find((e) => e.components.Name === 'hero')!;
          const sword = all.find((e) => e.components.Name === 'sword')!;
          expect((hero.components.IkTargets as Refs).targets.hand.entity).toEqual(sword.entity);
          expect((hero.components.IgnoreCollisions as { with: EntityId[] }).with).toEqual([sword.entity]);
        }),
      120_000,
    );

    it(
      'copies a camera without the parts a scene has only one of',
      () =>
        withEngine(async ({ call, id, list, save }) => {
          const camera = await id('camera');
          await call({ method: 'component.set', params: { entity: camera, component: 'CameraRig', value: {} } });
          await call({ method: 'component.set', params: { entity: camera, component: 'AudioListener', value: {} } });
          const result = await duplicateEntity(camera, call);
          expect(result.error).toBeUndefined();
          expect(result.notes.join(' ')).toContain('camera rig');
          const copy = (await list()).find((e) => e.components.Name === 'camera-2')!;
          expect(copy.components.CameraRig).toBeUndefined();
          expect(copy.components.AudioListener).toBeUndefined();
          await save('cameras.yaml');
          const checked = await call({ method: 'scene.check', params: { path: 'cameras.yaml' } });
          expect(JSON.stringify(checked)).not.toMatch(/L1308|L1650/);
        }),
      120_000,
    );
  },
);
