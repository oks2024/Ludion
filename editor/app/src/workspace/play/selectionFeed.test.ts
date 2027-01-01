import type { Command } from '@ludion/protocol'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ProtocolClient } from '../../protocol/client.ts'
import { sceneStore } from '../store/scene.ts'
import { selectionStore } from '../store/selection.ts'
import { sessionStore } from '../store/session.ts'
import { createSelectionFeed, type FeedAnswer, type FeedDeps, type FeedReader } from './selectionFeed.ts'

const one = { index: 1, generation: 0 }
const two = { index: 2, generation: 0 }
const camera = { index: 9, generation: 0 }

function engine() {
  const state = { frame: 0, running: true, delay: 5, fail: false, flying: 0, most: 0 }
  const sent: { include: string[]; entities: { index: number }[] }[] = []
  const client = {
    async callFull(command: Command) {
      const params = (command as unknown as { params: (typeof sent)[number] }).params
      sent.push(params)
      state.most = Math.max(state.most, ++state.flying)
      await new Promise((done) => setTimeout(done, state.delay))
      state.flying -= 1
      if (state.fail) throw new Error('no')
      if (state.running) state.frame += 6
      return {
        body: { kind: 'query_result', entities: params.entities.map((entity) => ({ entity, components: {} })) },
        frame: state.frame,
        gameFrame: state.frame,
      }
    },
  } as unknown as ProtocolClient
  return { client, sent, state }
}

let visible = true
let turned: () => void = () => {}
const deps: FeedDeps = {
  now: () => Date.now(),
  setTimer: (fn, ms) => {
    const timer = setTimeout(fn, ms)
    return () => clearTimeout(timer)
  },
  visible: () => visible,
  onVisibility: (fn) => {
    turned = fn
    return () => {}
  },
}

const stops: (() => void)[] = []
function reader(over: Partial<FeedReader> = {}) {
  const answers: FeedAnswer[] = []
  return { answers, onAnswer: (answer: FeedAnswer) => void answers.push(answer), ...over }
}
function watching(over: Partial<FeedReader> = {}) {
  const game = engine()
  const feed = createSelectionFeed(game.client, deps)
  const first = reader(over)
  stops.push(feed.read(first))
  return { ...game, feed, first }
}
const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms)

beforeEach(() => {
  vi.useFakeTimers()
  visible = true
  selectionStore.getState().select([one])
  sessionStore.getState().setMode('play')
})
afterEach(() => {
  for (const stop of stops.splice(0)) stop()
  selectionStore.getState().clear()
  vi.useRealTimers()
})

describe('selectionFeed', () => {
  it('asks ten times a second while one selected object plays', async () => {
    const { first } = watching()
    await pass(1000)
    first.answers.length = 0
    await pass(1000)
    expect(first.answers.length).toBeGreaterThanOrEqual(9)
    expect(first.answers.length).toBeLessThanOrEqual(11)
  })

  it('slows down when the game stands still, and for several objects', async () => {
    const { sent, state } = watching()
    await pass(1000)
    state.running = false
    await pass(1000)
    let before = sent.length
    await pass(900)
    expect(sent.length - before).toBe(3)
    state.running = true
    selectionStore.getState().select([one, two])
    await pass(1000)
    before = sent.length
    await pass(900)
    expect(sent.length - before).toBe(3)
  })

  it('gives two readers one request at a time', async () => {
    const { feed, sent, state, first } = watching({ names: () => ['Name'] })
    state.delay = 250
    const second = reader({ shown: () => ['Animation'], also: () => [camera] })
    stops.push(feed.read(second))
    await pass(2000)
    expect(state.most).toBe(1)
    expect(sent[0]!.include.sort()).toEqual(['Animation', 'Name'])
    expect(sent[0]!.entities.map((e) => e.index)).toEqual([1, 9])
    expect(first.answers.length).toBe(second.answers.length)
    const alone = sent.length
    await pass(1000)
    expect(sent.length - alone).toBeLessThanOrEqual(4)
  })

  it('asks for every name once a second and for what is shown in between', async () => {
    const { first, sent } = watching({ names: () => ['A', 'B'], shown: () => ['A'] })
    await pass(3000)
    const full = first.answers.filter((a) => a.full).map((a) => a.at)
    expect(sent.some((params) => params.include.length === 1)).toBe(true)
    for (let i = 1; i < full.length; i++) expect(full[i]! - full[i - 1]!).toBeLessThanOrEqual(1000)
    expect(full.length).toBeGreaterThanOrEqual(3)
  })

  it('keeps no timer on a hidden page, and asks at once when it shows', async () => {
    const { sent } = watching()
    await pass(500)
    visible = false
    turned()
    await pass(0)
    expect(vi.getTimerCount()).toBeLessThanOrEqual(1)
    await pass(100)
    expect(vi.getTimerCount()).toBe(0)
    const before = sent.length
    visible = true
    turned()
    await pass(1)
    expect(sent.length).toBe(before + 1)
  })

  it('keeps no timer with nothing selected or nobody reading', async () => {
    const { sent } = watching()
    selectionStore.getState().clear()
    await pass(100)
    expect(vi.getTimerCount()).toBe(0)
    selectionStore.getState().select([one])
    await pass(100)
    stops.splice(0).forEach((stop) => stop())
    await pass(100)
    expect(vi.getTimerCount()).toBe(0)
    const before = sent.length
    await pass(1000)
    expect(sent.length).toBe(before)
  })

  it('drops a late answer for another selection and asks again', async () => {
    const { first, state, sent } = watching()
    state.delay = 200
    await pass(50)
    selectionStore.getState().select([two])
    await pass(160)
    expect(first.answers).toHaveLength(0)
    await pass(250)
    expect(first.answers.map((a) => a.ids[0]!.index)).toEqual([2])
    expect(sent.at(-1)!.entities[0]!.index).toBe(2)
  })

  it('drops an answer from before the world was replaced', async () => {
    const { first, state } = watching()
    state.delay = 200
    await pass(50)
    sceneStore.getState().set({ epoch: sceneStore.getState().epoch + 1 })
    await pass(160)
    expect(first.answers).toHaveLength(0)
    await pass(250)
    expect(first.answers).toHaveLength(1)
  })

  it('tells nothing of a failed request and asks in full again', async () => {
    const { first, state } = watching({ names: () => ['A'] })
    state.fail = true
    await pass(700)
    expect(first.answers).toHaveLength(0)
    state.fail = false
    await pass(400)
    expect(first.answers[0]!.full).toBe(true)
  })

  it('asks at once when Play changes', async () => {
    const { sent, state } = watching()
    state.running = false
    await pass(1000)
    const before = sent.length
    sessionStore.getState().set({ playBusy: true })
    await pass(1)
    expect(sent.length).toBe(before + 1)
    sessionStore.getState().set({ playBusy: false })
  })

  it.each(['names', 'shown', 'also', 'before'] as const)('goes on past a reader whose %s throws', async (method) => {
    const log = vi.spyOn(console, 'error').mockImplementation(() => {})
    const { feed, first } = watching()
    const broken = reader({
      [method]: () => {
        throw new Error('broken')
      },
    })
    stops.push(feed.read(broken))
    await pass(2500)
    expect(first.answers.length).toBeGreaterThan(10)
    expect(broken.answers.length).toBeLessThan(first.answers.length)
    expect(log).toHaveBeenCalledTimes(1)
    log.mockRestore()
  })

  it('gives each reader the stamp it took before the request', async () => {
    let stamp = 0
    const { first } = watching({ before: () => ++stamp })
    await pass(10)
    expect(first.answers[0]!.asked).toBe(1)
  })
})
