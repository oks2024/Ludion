import type { Command, ResponseBody } from '@ludion/protocol'
import { describe, expect, it, vi } from 'vitest'
import { executeUndo, UndoHistory, type UndoEntry } from '../../editor/undo'
import type { Plan } from './plan.ts'
import { runPlan } from './runPlan.ts'

function fake(failAt = -1) {
  const sent: { method: string; params: Record<string, unknown> }[] = []
  let next = 100
  const call = async (cmd: Command): Promise<ResponseBody> => {
    const c = cmd as unknown as (typeof sent)[number]
    sent.push(c)
    if (sent.length - 1 === failAt) throw new Error('refused by the engine')
    if (c.method === 'entity.spawn') return { kind: 'spawned', entity: { index: next++, generation: 0 } } as never
    if (c.method === 'component.set') return { kind: 'component_set' } as never
    return { kind: 'entity_destroyed', components: {} } as never
  }
  const recorded: [UndoEntry[], string][] = []
  return { sent, recorded, deps: { call, record: (e: UndoEntry[], l: string) => void recorded.push([e, l]) } }
}

const old = { index: 1, generation: 0 }
const paste: Plan = {
  label: 'Paste 2 objects',
  notes: [],
  ops: [
    { op: 'spawn', key: 'a', from: old, components: { Trail: { tip: old } }, links: [{ component: 'Trail', path: ['tip'], key: 'b' }] },
    { op: 'spawn', key: 'b', from: old, components: { Parent: old }, links: [{ component: 'Parent', path: [], key: 'a' }] },
  ],
}

describe('running a plan', () => {
  it('links objects that name each other, as one step', async () => {
    const engine = fake()
    expect(await runPlan(paste, engine.deps)).toMatchObject({ ok: true })
    expect(engine.sent.map((c) => c.method)).toEqual(['entity.spawn', 'entity.spawn', 'component.set'])
    expect(engine.sent[1]!.params.components).toEqual({ Parent: { index: 100, generation: 0 } })
    expect(engine.sent[2]!.params.value).toEqual({ tip: { index: 101, generation: 0 } })
    expect(engine.recorded).toHaveLength(1)
    expect(engine.recorded[0]![1]).toBe('Paste 2 objects')
  })

  it('puts back what was done when a command fails', async () => {
    const engine = fake(1)
    const result = await runPlan(paste, engine.deps)
    expect(result).toMatchObject({ ok: false, restored: true })
    expect(engine.sent.at(-1)!.method).toBe('entity.destroy')
    expect(engine.recorded).toEqual([])
  })

  it('records what could not be put back', async () => {
    const engine = fake(1)
    const call = engine.deps.call
    const result = await runPlan(paste, {
      ...engine.deps,
      call: (c) => ((c as { method: string }).method === 'entity.destroy' ? Promise.reject(new Error('no')) : call(c)),
    })
    expect(result).toMatchObject({ ok: false, restored: false })
    expect(engine.recorded).toHaveLength(1)
  })

  it('changes the settings first and puts them back on failure', async () => {
    const engine = fake(0)
    const seen: unknown[] = []
    await runPlan(
      { label: 'x', notes: [], settings: { physics: { space: 'free' } }, ops: [{ op: 'set', entity: old, component: 'Collider', value: {} }] },
      { ...engine.deps, settings: async (set) => (seen.push(set), { physics: null }) },
    )
    expect(seen).toEqual([{ physics: { space: 'free' } }, { physics: null }])
  })

  it('records the settings with the step, and says what happened to physics only once', async () => {
    const plan: Plan = { label: 'x', notes: [], settings: { physics: { space: 'free' } }, ops: [{ op: 'set', entity: old, component: 'Collider', value: {} }] }
    const record = vi.fn()
    const done = await runPlan(plan, { ...fake().deps, record, settings: async () => ({ physics: null }) })
    expect(done).toMatchObject({ notes: ['Also turned on physics for this scene.'] })
    expect(record.mock.calls[0]![2]).toEqual({ previous: { physics: null }, next: plan.settings })
    const without = await runPlan(plan, fake().deps)
    expect(without).toMatchObject({ notes: [expect.stringContaining('Physics is off')] })
  })

  it('keeps the engine text out of the message', async () => {
    expect(await runPlan(paste, fake(0).deps)).toMatchObject({
      message: 'Paste 2 objects did not work. Nothing was changed.',
      detail: expect.stringContaining('refused by the engine'),
    })
  })

  it('leaves Undo exactly what a half rollback could not take back', async () => {
    const world = new Set<number>()
    let next = 100
    let failDestroy = true
    const call = async (cmd: Command): Promise<ResponseBody> => {
      const c = cmd as unknown as { method: string; params: { entity?: { index: number } } }
      if (c.method === 'component.set') throw new Error('no')
      if (c.method === 'entity.spawn') {
        world.add(next)
        return { kind: 'spawned', entity: { index: next++, generation: 0 } } as never
      }
      if (failDestroy) {
        failDestroy = false
        throw new Error('no')
      }
      world.delete(c.params.entity!.index)
      return { kind: 'entity_destroyed', components: {} } as never
    }
    const history = new UndoHistory()
    const two: Plan = {
      label: 'x',
      notes: [],
      ops: [
        { op: 'spawn', key: 'a', from: old, components: {}, links: [] },
        { op: 'spawn', key: 'b', from: old, components: {}, links: [] },
        { op: 'set', entity: { key: 'a' }, component: 'Mesh', value: {} },
      ],
    }
    const result = await runPlan(two, { call, record: (entries) => history.pushGroup(entries) })
    expect(result).toMatchObject({ ok: false, restored: false })
    expect(world.size).toBe(1)
    expect(await executeUndo(history, call)).toMatchObject({ ok: true })
    expect(world.size).toBe(0)
  })
})
