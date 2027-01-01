import { describe, expect, it } from 'vitest'
import {
  copyComponent,
  copyObjects,
  planPasteComponent,
  planPasteObjects,
  putClip,
  readClip,
  takeClip,
  writeClip,
  type ObjectsClip,
} from './clipboard.ts'
import { isRefusal, type Plan, type Planned } from './plan.ts'
import { context, id, object } from './testScene.ts'

const plan = (p: Planned): Plan => {
  if (isRefusal(p)) throw new Error(p.refused)
  return p
}
const spawns = (p: Plan) => p.ops.filter((o) => o.op === 'spawn')

const scene = () => [
  object(1, { Transform: {} }, 'arm'),
  object(2, { Parent: id(1), Trail: { tip: id(3) } }, 'hand'),
  object(3, { Parent: id(2), NavRoute: {} }, 'tip'),
  object(4, { Parent: id(9) }, 'other'),
]

describe('the clipboard', () => {
  it('takes children, parents first, and leaves engine-written state', () => {
    const clip = copyObjects(context(scene()), [id(2), id(1)])!
    expect(clip.objects.map((o) => o.id.index)).toEqual([1, 2, 3])
    expect(clip.objects[2]!.components.NavRoute).toBeUndefined()
  })

  it('points references inside the set at the copies', () => {
    const ctx = context(scene())
    const p = plan(planPasteObjects(ctx, copyObjects(ctx, [id(1)])!))
    const [, hand] = spawns(p)
    expect(hand!.links).toEqual([
      { component: 'Parent', path: [], key: 'paste-0' },
      { component: 'Trail', path: ['tip'], key: 'paste-2' },
    ])
    expect(p.notes).toEqual([])
  })

  it('keeps an outside reference at home and removes it elsewhere', () => {
    const objects = [...scene(), object(9, {})]
    const clip = copyObjects(context(objects), [id(4)])!
    expect(spawns(plan(planPasteObjects(context(objects), clip)))[0]!.components.Parent).toEqual(id(9))
    const away = plan(planPasteObjects(context(objects, { id: 'b.yaml', load: '2' }), clip))
    expect(spawns(away)[0]!.components.Parent).toBeUndefined()
    expect(away.notes[0]).toContain('parent thing-9 stayed behind')
  })

  it('keeps a prefab link only for a whole instance at home', () => {
    const link = (part: string) => ({ source: 'p', part, root: id(1) })
    const ctx = context([object(1, { PrefabInstance: link('') }), object(2, { Parent: id(1), PrefabInstance: link('a') })])
    const whole = plan(planPasteObjects(ctx, copyObjects(ctx, [id(1)])!))
    expect(spawns(whole)[0]!.components.PrefabInstance).toBeDefined()
    const part = plan(planPasteObjects(ctx, copyObjects(ctx, [id(2)])!))
    expect(spawns(part)[0]!.components.PrefabInstance).toBeUndefined()
    expect(part.notes[0]).toContain('prefab')
  })

  it('sets a copied component on every target', () => {
    const ctx = context([object(1, { Mesh: { color: [1, 0, 0, 1] } }), object(2, {}), object(3, {})])
    const p = plan(planPasteComponent(ctx, copyComponent(ctx, id(1), 'Mesh')!, [id(2), id(3)]))
    expect(p.label).toBe('Paste Mesh onto 2 objects')
    expect(p.ops.map((o) => (o.op === 'set' ? o.component : ''))).toEqual(['Transform', 'Mesh', 'Transform', 'Mesh'])
  })

  it('round-trips as text and refuses anything else politely', () => {
    const clip = copyObjects(context(scene()), [id(1)]) as ObjectsClip
    expect(readClip(writeClip(clip))).toEqual(clip)
    for (const text of ['', 'hello', '{', '[1]', '{"kind":"ludion-objects","version":1,"scene":"a","objects":[{}]}']) {
      expect(readClip(text)).toHaveProperty('refused')
    }
    expect(readClip('{"kind":"ludion-component","version":9}')).toHaveProperty('refused')
  })

  it('falls back to memory when the system clipboard is closed to it', async () => {
    const closed = {
      readText: () => Promise.reject(new Error('no')),
      writeText: () => Promise.reject(new Error('no')),
    }
    const clip = copyObjects(context(scene()), [id(1)])!
    await putClip(clip, closed)
    expect(await takeClip(closed)).toEqual(clip)
  })

  it('trusts an outside object only in the same load and under the same name', () => {
    const objects = [...scene(), object(9, {}, 'crane')]
    const clip = copyObjects(context(objects), [id(4)])!
    for (const ctx of [context(objects, { load: '2' }), context([...scene(), object(9, {}, 'barrel')])]) {
      const p = plan(planPasteObjects(ctx, clip))
      expect(spawns(p)[0]!.components.Parent).toBeUndefined()
      expect(p.notes[0]).toContain('crane')
    }
  })

  it('leaves out only what a lost object or a missing component spoils', () => {
    const ctx = context([object(1, { Trail: { tip: id(9), base: null }, Game: {}, Mesh: {} }), object(9, {}, 'stick')])
    const p = plan(planPasteObjects(context([], { load: '2' }), copyObjects(ctx, [id(1)])!))
    expect(Object.keys(spawns(p)[0]!.components)).toEqual(['Name', 'Mesh'])
    expect(p.notes.join(' ')).toMatch(/"Trail" pointed at stick.*left out.*no "Game/)
  })

  it('checks a pasted component as Add would', () => {
    const ctx = context([object(1, { Collider: { shape: { box: {} }, body: 'static' } }), object(2, { CharacterMotor: {} }), object(3, {}), object(4, { Parent: id(3) })], { physics: false })
    const clip = copyComponent(ctx, id(1), 'Collider')!
    expect(planPasteComponent(ctx, clip, [id(2)])).toHaveProperty('refused')
    const p = plan(planPasteComponent(ctx, clip, [id(4)]))
    expect(p.settings).toEqual({ physics: { space: 'free' } })
    expect(p.ops.at(-1)).toMatchObject({ value: { body: 'kinematic' } })
  })

  it('pastes the newer copy when the system clipboard would not take it', async () => {
    const older = writeClip(copyObjects(context(scene()), [id(4)])!)
    const board = { readText: () => Promise.resolve(older), writeText: () => Promise.reject(new Error('no')) }
    const clip = copyObjects(context(scene()), [id(1)])!
    await putClip(clip, board)
    expect(await takeClip(board)).toEqual(clip)
  })
})
