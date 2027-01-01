import type { Command, ResponseBody } from '@ludion/protocol'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { UndoHistory, executeRedo, executeUndo, type CallFn } from '../../editor/undo'
import { runUndoStep } from '../../editor/undoStep'
import { createFakeEngine, type FakeEngine } from '../dev/fakeEngine.ts'
import type { SampleEntity } from '../dev/sampleScene.ts'
import { sceneStore } from '../store/scene.ts'
import type { EntityId } from '../store/types.ts'
import { ProtocolClientError, ProtocolError, type ProtocolClient } from '../../protocol/client'
import { EDIT_COMMANDS } from '../commands/edit.ts'
import { createFakeServices } from '../dev/fakeServices.ts'
import { undoStore } from '../store/undo.ts'
import { toastManager } from '../ui/toasts.ts'
import { getAppState } from '../store/appState.ts'
import { ANSWER_LIMIT_MS, answered } from '../store/answered.ts'
import { editLock } from '../store/editLock.ts'
import { installServices, type EditorServices } from '../services.ts'
import { selectionStore } from '../store/selection.ts'
import { sessionStore } from '../store/session.ts'
import { createObjectOps, runObjectOp, type ObjectOps, type OpResult } from './objectOps.ts'
import { REFUSED } from './tree.ts'

const id = (index: number): EntityId => ({ index, generation: 0 })

const entity = (
  index: number,
  name: string,
  x: number,
  parent?: number,
  more: Record<string, unknown> = {},
): SampleEntity => ({
  id: id(index),
  components: {
    Name: name,
    Transform: { translation: [x, 0, 0], rotation: [0, 0, 0], scale: [1, 1, 1] },
    ...(parent !== undefined && { Parent: id(parent) }),
    ...more,
  },
})

const stall = (root: number, part: string) => ({
  PrefabInstance: { source: 'prefabs/stall.prefab.yaml', part, root: id(root) },
})

const world = (): SampleEntity[] => [
  entity(0, 'forge', 10),
  entity(1, 'anvil', 1, 0),
  entity(2, 'a', 2),
  entity(3, 'b', 4),
  entity(4, 'c', 6),
  entity(5, 'stall/stall', 0, undefined, stall(5, 'stall')),
  entity(6, 'stall/awning', 0, 5, stall(5, 'stall/awning')),
]

/** The world by name, so that a respawn under a new id compares equal. */
function picture(engine: FakeEngine) {
  const all = engine.entities()
  const nameOf = (ref: unknown) =>
    all.find((e) => e.id.index === (ref as EntityId).index)?.components.Name
  return all
    .map(({ components }): Record<string, unknown> => ({
      ...components,
      ...(components.Parent !== undefined && { Parent: nameOf(components.Parent) }),
    }))
    .sort((a, b) => String(a.Name).localeCompare(String(b.Name)) || JSON.stringify(a).localeCompare(JSON.stringify(b)))
}

const names = (engine: FakeEngine) => engine.entities().map((e) => e.components.Name as string)
const find = (engine: FakeEngine, name: string) =>
  engine.entities().find((e) => e.components.Name === name)!
const xOf = (engine: FakeEngine, name: string) =>
  (find(engine, name).components.Transform as { translation: number[] }).translation[0]

function setup(wrap: (call: CallFn) => CallFn = (call) => call) {
  const engine = createFakeEngine(world())
  const sent: string[] = []
  const call: CallFn = (command: Command) => {
    sent.push(command.method)
    return engine.call(command)
  }
  /** One operation as one undo step, then undone and redone. */
  const roundTrip = async (run: (ops: ObjectOps) => Promise<OpResult>) => {
    const history = new UndoHistory()
    const before = picture(engine)
    const result = await run(createObjectOps(wrap(call)))
    history.pushGroup(result.entries)
    const after = picture(engine)
    const step = async (which: typeof executeUndo) => {
      const report = await runUndoStep(history, which, engine.call)
      expect(report.diagnostic).toBeNull()
    }
    if (result.entries.length > 0) {
      await step(executeUndo)
      expect(picture(engine)).toEqual(before)
      expect(history.canUndo).toBe(false)
      await step(executeRedo)
      expect(picture(engine)).toEqual(after)
    }
    return { result, before, after }
  }
  const changes = () =>
    sent.filter((m) => !['query.entities', 'engine.describe', 'component.get'].includes(m))
  return { engine, roundTrip, changes }
}

/** Refuses the second command of one method. */
const secondFails =
  (method: string) =>
  (call: CallFn): CallFn => {
    let seen = 0
    return (command) => {
      if (command.method === method && ++seen === 2) return Promise.reject(new Error('Refused.'))
      return call(command)
    }
  }

const message = (result: OpResult) => (result.error as Error | undefined)?.message

afterEach(() => sceneStore.getState().set({ base: null }))

const inherit = (index: number) =>
  sceneStore.getState().set({
    base: {
      scene: 'scenes/night.yaml',
      base: 'day.yaml',
      layers: ['scenes/day.yaml'],
      inherited: new Map([[`${index}:0`, 0]]),
    },
  })

describe.each([
  ['one object', [2]],
  ['three objects', [2, 3, 4]],
])('on %s, one step', (_, chosen) => {
  const ids = chosen.map(id)

  it('deletes', async () => {
    const { engine, roundTrip } = setup()
    const { result } = await roundTrip((ops) => ops.remove(ids))
    expect(result.select).toEqual([])
    expect(names(engine)).toHaveLength(world().length - ids.length)
  })

  it('duplicates and selects the copies', async () => {
    const { engine, roundTrip } = setup()
    const { result } = await roundTrip((ops) => ops.duplicate(ids))
    expect(result.select).toHaveLength(ids.length)
    expect(names(engine)).toHaveLength(world().length + ids.length)
  })

  it('changes the parent and keeps each object where it was', async () => {
    const { engine, roundTrip } = setup()
    const { result } = await roundTrip((ops) => ops.setParent(ids, id(0)))
    expect(result.select).toEqual(ids)
    expect(find(engine, 'a').components.Parent).toEqual(id(0))
    expect(xOf(engine, 'a')).toBe(-8)
  })

  it('groups them at their middle', async () => {
    const { engine, roundTrip } = setup()
    const { result } = await roundTrip((ops) => ops.group(ids, 'group'))
    expect(result.error).toBeUndefined()
    const group = find(engine, 'group')
    // The one id past the scene's: Redo has respawned the group since.
    expect(result.select).toEqual([id(world().length)])
    expect(group.components.Parent).toBeUndefined()
    expect(xOf(engine, 'group')).toBe(ids.length === 1 ? 2 : 4)
    expect(find(engine, 'a').components.Parent).toEqual(group.id)
    expect(xOf(engine, 'a')).toBe(ids.length === 1 ? 0 : -2)
  })
})

describe('a parent chosen with its child', () => {
  const both = [id(1), id(0)]

  it.each<[string, (ops: ObjectOps) => Promise<OpResult>, string, number]>([
    ['delete', (ops) => ops.remove(both), 'entity.destroy', 1],
    // The copy takes the child with it, once.
    ['duplicate', (ops) => ops.duplicate(both), 'entity.spawn', 2],
    ['change of parent', (ops) => ops.setParent(both, id(2)), 'entity.reparent', 1],
    ['group', (ops) => ops.group(both, 'group'), 'entity.reparent', 1],
  ])('is one subject of a %s', async (_, run, method, times) => {
    const { roundTrip, changes } = setup()
    const { result } = await roundTrip(run)
    expect(result.error).toBeUndefined()
    expect(changes().filter((m) => m === method)).toHaveLength(times)
  })
})

describe('when the second of three fails', () => {
  const three = [2, 3, 4].map(id)

  it.each<[string, string, (ops: ObjectOps) => Promise<OpResult>, string]>([
    ['delete', 'entity.destroy', (ops) => ops.remove(three), 'b could not be deleted.'],
    ['duplicate', 'entity.spawn', (ops) => ops.duplicate(three), 'b could not be duplicated.'],
    ['change of parent', 'entity.reparent', (ops) => ops.setParent(three, id(0)), 'b could not be moved.'],
    ['group', 'entity.reparent', (ops) => ops.group(three, 'group'), 'b could not be moved.'],
  ])('a %s says which, and Undo takes back what landed', async (_, method, run, said) => {
    const { roundTrip } = setup(secondFails(method))
    const { result, before, after } = await roundTrip(run)
    expect(message(result)).toContain(said)
    expect(message(result)).toContain('Refused.')
    expect(after).not.toEqual(before)
  })
})

describe('rename', () => {
  it('trims, and is one step', async () => {
    const { engine, roundTrip } = setup()
    const { result } = await roundTrip((ops) => ops.rename(id(2), '  tongs '))
    expect(result.select).toEqual([id(2)])
    expect(find(engine, 'tongs').id).toEqual(id(2))
  })

  it.each(['', '   ', 'a'])('does nothing for "%s"', async (name) => {
    const { roundTrip, changes } = setup()
    const { result } = await roundTrip((ops) => ops.rename(id(2), name))
    expect(result).toEqual({ entries: [], error: undefined })
    expect(changes()).toEqual([])
  })

  it('refuses a taken name, an inherited object and a prefab part before sending', async () => {
    const { roundTrip, changes } = setup()
    const rename = async (n: number, name: string) =>
      message((await roundTrip((ops) => ops.rename(id(n), name))).result)
    expect(await rename(2, 'b')).toBe('Another object is called b.')
    expect(await rename(6, 'roof')).toBe(REFUSED.partName)
    inherit(2)
    expect(await rename(2, 'tongs')).toBe(REFUSED.inherited)
    expect(changes()).toEqual([])
  })
})

describe('what cannot be moved', () => {
  it.each<[string, (ops: ObjectOps) => Promise<OpResult>, string]>([
    ['a group of a part', (ops) => ops.group([id(2), id(6)], 'group'), REFUSED.part],
    ['a move of a part', (ops) => ops.setParent([id(6)], null), REFUSED.part],
    ['a move into a prefab', (ops) => ops.setParent([id(2)], id(5)), REFUSED.partTarget],
    ['a move into itself', (ops) => ops.setParent([id(0)], id(1)), REFUSED.self],
  ])('refuses %s before sending anything', async (_, run, reason) => {
    const { roundTrip, changes } = setup()
    const { result } = await roundTrip(run)
    expect(message(result)).toBe(reason)
    expect(changes()).toEqual([])
  })

  it('refuses to group, move or delete an inherited object', async () => {
    inherit(3)
    const { roundTrip, changes } = setup()
    for (const run of [
      (ops: ObjectOps) => ops.group([id(2), id(3)], 'group'),
      (ops: ObjectOps) => ops.setParent([id(3)], id(0)),
      (ops: ObjectOps) => ops.remove([id(2), id(3)]),
      (ops: ObjectOps) => ops.duplicate([id(3)]),
    ]) {
      expect(message((await roundTrip(run)).result)).toBe(REFUSED.inherited)
    }
    expect(changes()).toEqual([])
  })
})

describe('add', () => {
  it('puts the piece at the point, under a free name, in one step', async () => {
    const { engine, roundTrip } = setup()
    await roundTrip((ops) => ops.add('empty', [1, 2, 3]))
    const { result } = await roundTrip((ops) => ops.add('sound', null, 'sounds/step.wav'))
    expect(result.select).toHaveLength(1)
    expect(find(engine, 'Empty object').components.Transform).toMatchObject({ translation: [1, 2, 3] })
    expect(find(engine, 'Sound').components.AudioEmitter).toEqual({ sound: 'sounds/step.wav' })
  })

  it('gives a second camera a view of its own, off', async () => {
    const engine = createFakeEngine(world())
    const ops = createObjectOps(engine.call)
    await ops.add('camera', null)
    await ops.add('camera', null)
    expect(find(engine, 'Camera view').components.RenderView).toBeUndefined()
    expect(find(engine, 'Camera view-2').components.RenderView).toEqual({
      name: 'camera',
      enabled: false,
    })
  })

  it('numbers a second one and says so for a piece it does not have', async () => {
    const engine = createFakeEngine(world())
    const ops = createObjectOps(engine.call)
    await ops.add('empty', null)
    await ops.add('empty', null)
    expect(names(engine)).toContain('Empty object-2')
    expect(message(await ops.add('nothing', null))).toContain('nothing')
  })

  it('places a prefab and records every part of it in one step', async () => {
    const engine = createFakeEngine(world())
    const call: CallFn = async (command) => {
      if ((command.method as string) !== 'prefab.spawn') return engine.call(command)
      const spawned = (await engine.call({
        method: 'entity.spawn',
        params: { name: 'cart', components: {} },
      })) as unknown as { entity: EntityId }
      return { kind: 'prefab_spawned', entities: [spawned.entity] } as unknown as ResponseBody
    }
    const result = await createObjectOps(call).addPrefab('prefabs/cart.prefab.yaml', [0, 0, 0])
    expect(result.error).toBeUndefined()
    expect(result.select).toHaveLength(1)
    expect(result.entries).toHaveLength(1)
  })

  it('answers with the error of a refused prefab', async () => {
    const engine = createFakeEngine(world())
    const result = await createObjectOps(engine.call).addPrefab('prefabs/cart.prefab.yaml', [0, 0, 0])
    expect(result.entries).toEqual([])
    expect(message(result)).toContain('prefab.spawn')
  })
})

describe('one operation at a time', () => {
  let restore = () => {}
  afterEach(() => {
    restore()
    sessionStore.getState().set({ client: null })
    selectionStore.getState().clear()
  })

  /** A client whose spawns wait for `answer()`. */
  function connect() {
    const engine = createFakeEngine(world())
    let answer = () => {}
    const answered = new Promise<void>((done) => (answer = done))
    const call: CallFn = async (command) => {
      if (command.method === 'entity.spawn') await answered
      return engine.call(command)
    }
    const report = vi.fn()
    restore = installServices({ record: vi.fn(), report } as unknown as EditorServices)
    sessionStore.getState().set({ client: { call } as unknown as ProtocolClient })
    sessionStore.getState().setMode('edit')
    selectionStore.getState().select([id(2)])
    return { engine, answer, report }
  }

  const duplicate = () => runObjectOp((ops) => ops.duplicate(selectionStore.getState().ids))
  const remove = () => runObjectOp((ops) => ops.remove(selectionStore.getState().ids))
  const originals = (engine: FakeEngine) =>
    engine.entities().filter((e) => e.components.Name === 'a').map((e) => e.id.index)

  it('refuses a delete while a duplicate waits, then deletes the copy', async () => {
    const { engine, answer, report } = connect()
    const first = duplicate()

    expect(message(await remove())).toBe('Wait for the last change to finish.')
    expect(report).toHaveBeenCalledTimes(1)
    expect(originals(engine)).toEqual([2])

    answer()
    await first
    await remove()
    expect(originals(engine)).toEqual([2])
  })

  it('is free again after a thrown error', async () => {
    connect()
    await runObjectOp(() => Promise.reject(new Error('Broke.')))
    expect(message(await remove())).toBeUndefined()
  })

  it('is free for the next client when one is dropped while it waits', async () => {
    const old = connect()
    const first = duplicate()
    restore()
    const { engine } = connect()
    // The client that is gone never answers.
    await first

    expect(message(await remove())).toBeUndefined()
    expect(originals(engine)).toEqual([])
    old.answer()
  })
})

describe('a call that ends badly', () => {
  let restore = () => {}
  afterEach(() => {
    vi.useRealTimers()
    restore()
    sessionStore.getState().set({ client: null })
    selectionStore.getState().clear()
  })

  function connect(wrap: (call: CallFn) => CallFn) {
    const engine = createFakeEngine(world())
    const record = vi.fn()
    const report = vi.fn()
    const undo = vi.fn(async () => {})
    const markEdited = vi.fn()
    restore = installServices({ record, report, undo, markEdited } as unknown as EditorServices)
    const client = { call: wrap((command) => engine.call(command)) } as unknown as ProtocolClient
    sessionStore.getState().set({ client, connection: 'connected' })
    sessionStore.getState().setMode('edit')
    const said = () => report.mock.calls.map(([problem]) => (problem as { message: string }).message)
    return { engine, record, undo, said, markEdited }
  }

  it('is given up when no answer comes, and its late answer records nothing', async () => {
    vi.useFakeTimers()
    let answer = () => {}
    const late = new Promise<void>((done) => (answer = done))
    const { record, said } = connect((call) => async (command) => {
      if (command.method === 'entity.spawn') await late
      return call(command)
    })
    const running = runObjectOp((ops) => ops.add('empty', null))
    await vi.advanceTimersByTimeAsync(ANSWER_LIMIT_MS)
    await running
    expect(editLock.busy()).toBe(false)
    expect(said().join()).toContain('The game did not answer.')
    answer()
    await vi.advanceTimersByTimeAsync(0)
    expect(record).not.toHaveBeenCalled()
  })

  it.each<[string, string, number]>([
    ['a change', 'entity.spawn', 1],
    ['a read', 'query.entities', 0],
  ])('marks the scene unsaved when %s gets no answer: %s', async (_, method, marks) => {
    vi.useFakeTimers()
    const { markEdited } = connect((call) => (command) =>
      command.method === method ? new Promise<never>(() => {}) : call(command),
    )
    const running = runObjectOp((ops) => ops.add('empty', null))
    await vi.advanceTimersByTimeAsync(ANSWER_LIMIT_MS)
    await running
    expect(markEdited).toHaveBeenCalledTimes(marks)
  })

  it('marks it when the connection drops a change, and not when the engine refuses one', async () => {
    let error: Error = new ProtocolClientError('connection closed')
    const { markEdited } = connect((call) => async (command) => {
      if (command.method === 'entity.destroy') throw error
      return call(command)
    })
    await runObjectOp((ops) => ops.remove([id(2)]))
    expect(markEdited).toHaveBeenCalledTimes(1)
    error = new ProtocolError({ code: 'L0000', message: 'no' })
    await runObjectOp((ops) => ops.remove([id(2)]))
    expect(markEdited).toHaveBeenCalledTimes(1)
  })

  it('says once what the copies could not take over', async () => {
    const toasts = vi.spyOn(toastManager, 'add')
    const { engine } = connect((call) => call)
    const suns: EntityId[] = []
    for (const name of ['sun', 'moon']) {
      const body = await engine.call({
        method: 'entity.spawn',
        // Something besides the sun, or there is nothing to copy.
        params: { name, components: { DirectionalLight: {}, Mesh: {} } },
      })
      suns.push((body as unknown as { entity: EntityId }).entity)
    }
    await runObjectOp((ops) => ops.duplicate(suns))
    expect(toasts.mock.calls.map(([toast]) => toast.title)).toEqual([
      'The copy has no sun: a scene uses only one.',
    ])
    toasts.mockRestore()
  })

  it('says how far a delete came when the connection was lost', async () => {
    let destroys = 0
    const { record, said } = connect((call) => async (command) => {
      if (command.method === 'entity.destroy' && ++destroys === 2) {
        sessionStore.getState().set({ client: null })
        throw new ProtocolClientError('connection closed')
      }
      return call(command)
    })
    await runObjectOp((ops) => ops.remove([id(2), id(3), id(4)]))
    expect(said()).toEqual([
      'The connection was lost while deleting. 1 of 3 objects is gone.',
    ])
    expect(record).not.toHaveBeenCalled()
    expect(editLock.busy()).toBe(false)
  })

  it('lets the queue go on past a call that is never answered', async () => {
    vi.useFakeTimers()
    connect(() => () => new Promise<never>(() => {}))
    const { client } = sessionStore.getState()
    const stuck = expect(
      editLock.turn(() => answered(client!, { method: 'engine.describe' })),
    ).rejects.toThrow('did not answer')
    const next = editLock.turn(async () => 'next')
    await vi.advanceTimersByTimeAsync(ANSWER_LIMIT_MS)
    await stuck
    expect(await next).toBe('next')
  })

  it('runs an undo pressed during an edit after it, on the history that edit recorded', async () => {
    const engine = createFakeEngine(world())
    const fake = createFakeServices(engine, async () => 'cancel')
    restore = installServices(fake.editor)
    undoStore.getState().clear()
    let answer = () => {}
    const held = new Promise<void>((done) => (answer = done))
    const client = {
      call: async (command: Command) => {
        if (command.method === 'entity.spawn') await held
        return engine.call(command)
      },
    } as unknown as ProtocolClient
    sessionStore.getState().set({ client, connection: 'connected' })
    sessionStore.getState().setMode('edit')
    const before = picture(engine)

    const running = runObjectOp((ops) => ops.add('empty', null))
    const step = EDIT_COMMANDS.find((c) => c.id === 'edit.undo')!.run(getAppState())
    await new Promise((r) => setTimeout(r, 5))
    expect(editLock.busy()).toBe(true)
    answer()
    await Promise.all([running, step])

    expect(picture(engine)).toEqual(before)
    expect(undoStore.getState().canRedo).toBe(true)
  })
})
