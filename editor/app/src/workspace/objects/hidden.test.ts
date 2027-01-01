import { afterEach, describe, expect, it, vi } from 'vitest'
import { installServices, type EditorServices } from '../services.ts'
import { sceneStore } from '../store/scene.ts'
import { hiddenRows, hiddenStore, hide, remapHidden, show, showAll } from './hidden.ts'
import { id, row } from './testRows.ts'

const indexes = () => hiddenStore.getState().ids.map((other) => other.index)
const newScene = () => sceneStore.getState().set({ epoch: sceneStore.getState().epoch + 1 })

/** An engine that hides what it is told to. */
function connect(reply = (ids: readonly ReturnType<typeof id>[]) => ids) {
  const send = vi.fn(async (ids: readonly ReturnType<typeof id>[]) => reply(ids))
  hiddenStore.setState({ send })
  return send
}

afterEach(() => {
  newScene()
  hiddenStore.setState({ send: null })
})

describe('hiding', () => {
  it('is off until something can send it', async () => {
    await hide([id(1)])
    expect(indexes()).toEqual([])
    expect(hiddenStore.getState().send).toBeNull()
  })

  it('sends the whole list each time', async () => {
    const send = connect()
    await hide([id(1)])
    await hide([id(1), id(2)])
    await show([id(1)])
    await showAll()
    expect(send.mock.calls.map(([ids]) => ids.map((other) => other.index))).toEqual([
      [1],
      [1, 2],
      [2],
      [],
    ])
  })

  it('believes the reply, not the request', async () => {
    connect(() => [id(7)])
    await hide([id(1)])
    expect(indexes()).toEqual([7])
  })

  it('changes nothing and says why when refused', async () => {
    const report = vi.fn()
    const restore = installServices({ report } as unknown as EditorServices)
    connect()
    await hide([id(1)])
    hiddenStore.setState({ send: () => Promise.reject(new Error('No.')) })
    await hide([id(2)])
    expect(indexes()).toEqual([1])
    expect(report).toHaveBeenCalledWith(expect.objectContaining({ message: 'No.' }))
    restore()
  })

  it('forgets with the scene, a late reply included', async () => {
    connect()
    await hide([id(1)])
    newScene()
    expect(indexes()).toEqual([])
    const late = hide([id(2)])
    newScene()
    await late
    expect(indexes()).toEqual([])
  })

  it('follows an object respawned under a new id', async () => {
    connect()
    await hide([id(1), id(2)])
    remapHidden(id(1), id(9))
    remapHidden(id(5), id(6))
    expect(indexes()).toEqual([9, 2])
  })
})

describe('hiddenRows', () => {
  const rows = [row(0, 'Forge'), row(1, 'anvil', 0), row(2, 'tip', 1), row(3, 'sun')]

  it('greys the children of a hidden object and says whose doing it is', () => {
    expect([...hiddenRows(rows, new Set(['0:0']))]).toEqual([
      ['0:0', null],
      ['1:0', 'Forge'],
      ['2:0', 'Forge'],
    ])
    expect(hiddenRows(rows, new Set()).size).toBe(0)
  })

  it('ends on a loop', () => {
    const loop = [row(0, 'a', 1), row(1, 'b', 0)]
    expect(hiddenRows(loop, new Set(['9:0'])).size).toBe(0)
  })
})
