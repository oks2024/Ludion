import type { Command, ResponseBody } from '@ludion/protocol'
import { describe, expect, it } from 'vitest'
import type { EditOutcome } from '../../shell/playSession'
import type { DiagnosticView } from '../../viewer/diagnostic'
import type { EditorMode } from '../store/types.ts'
import { createTransport, type Shown } from './transport.ts'

interface Sent {
  readonly method: string
  readonly params?: Record<string, unknown>
  readonly answer: () => void
  readonly refuse: (why: string) => void
}

/** A client that records what is sent and answers by hand, or at once when `auto` is set. */
function fakeClient(log: Sent[], auto: () => boolean) {
  return {
    call: (command: Command) =>
      new Promise<ResponseBody>((resolve, reject) => {
        const { method, params } = command as { method: string; params?: Record<string, unknown> }
        const sent: Sent = {
          method,
          params,
          answer: () => resolve({ kind: 'ack' } as unknown as ResponseBody),
          refuse: (why) => reject(new Error(why)),
        }
        log.push(sent)
        if (auto()) sent.answer()
      }),
  }
}

const tick = () => new Promise<void>((done) => setTimeout(done, 0))

function setup(start: EditorMode = 'edit') {
  const log: Sent[] = []
  const state = {
    label: start,
    speed: 1,
    held: false,
    busy: false,
    auto: true,
    outcome: 'back' as EditOutcome,
  }
  const shown: Shown[] = []
  const problems: DiagnosticView[] = []
  let client = fakeClient(log, () => state.auto)
  /** The way into Play and back, as `PlaySession` moves the label. */
  const play = {
    held: () => state.held,
    busy: () => state.busy,
    play: async () => {
      if (state.busy) return
      state.busy = true
      if (!state.held && state.label === 'edit') {
        state.label = 'play'
        void client.call({ method: 'engine.snapshot' })
        state.held = true
      }
      await client.call({ method: 'sim.resume' })
      state.label = 'play'
      state.busy = false
    },
    edit: async (): Promise<EditOutcome> => {
      if (state.busy) return 'busy'
      state.busy = true
      const held = state.held
      await client.call({ method: 'sim.pause' })
      if (held) await client.call({ method: 'engine.restore', params: { snapshot: {} } })
      state.held = false
      state.label = 'edit'
      state.busy = false
      return held ? state.outcome : 'paused'
    },
  }
  const transport = createTransport({
    client: () => client,
    play,
    label: () => state.label,
    setLabel: (label) => void (state.label = label),
    pressed: () => {},
    speed: () => state.speed,
    show: (next) => void shown.push(next),
    report: (problem) => void (problem !== null && problems.push(problem)),
  })
  return {
    transport,
    state,
    log,
    problems,
    now: () => shown.at(-1)!,
    methods: () => log.map((sent) => sent.method),
    speeds: () =>
      log.filter((sent) => sent.method === 'sim.set_speed').map((sent) => sent.params?.speed),
    replaceClient: () => void (client = fakeClient(log, () => state.auto)),
  }
}

describe('pause and resume', () => {
  it('stays in Play, paused', async () => {
    const t = setup()
    await t.transport.play()
    await t.transport.pause()
    expect(t.state.label).toBe('edit')
    expect(t.now()).toMatchObject({ mode: 'play', paused: true, held: true })
  })

  it('resumes a held scene without a second snapshot', async () => {
    const t = setup()
    await t.transport.play()
    await t.transport.pause()
    await t.transport.play()
    expect(t.now()).toMatchObject({ mode: 'play', paused: false })
    expect(t.methods().filter((m) => m === 'engine.snapshot')).toHaveLength(1)
  })

  it('keeps Play over a game that already ran, and takes no snapshot to resume', async () => {
    const t = setup('play')
    await t.transport.pause()
    expect(t.now()).toMatchObject({ mode: 'play', paused: true, held: false })
    await t.transport.play()
    expect(t.now()).toMatchObject({ mode: 'play', paused: false })
    expect(t.methods()).toEqual(['sim.pause', 'sim.resume'])
  })

  it('leaves Play on Stop after such a pause', async () => {
    const t = setup('play')
    await t.transport.pause()
    expect(await t.transport.stop()).toBe('paused')
    expect(t.now()).toMatchObject({ mode: 'edit', paused: false })
  })

  it('shows another client’s pause and resume', async () => {
    const t = setup()
    await t.transport.play()
    t.state.label = 'edit'
    t.transport.publish()
    expect(t.now()).toMatchObject({ mode: 'play', paused: true })
    t.state.label = 'play'
    t.transport.publish()
    expect(t.now()).toMatchObject({ mode: 'play', paused: false })
  })

  it('reports a refused pause and keeps the label', async () => {
    const t = setup('play')
    t.state.auto = false
    const pausing = t.transport.pause()
    t.log[0]!.refuse('no')
    await pausing
    expect(t.state.label).toBe('play')
    expect(t.problems).toHaveLength(1)
  })
})

describe('step', () => {
  it('pauses a running game first', async () => {
    const t = setup('play')
    await t.transport.step()
    expect(t.methods()).toEqual(['sim.pause', 'sim.step'])
    expect(t.log[1]!.params).toEqual({ ticks: 1 })
    expect(t.now()).toMatchObject({ mode: 'play', paused: true, stepping: false })
  })

  it('remembers one press while a step is unanswered', async () => {
    const t = setup('play')
    await t.transport.pause()
    t.state.auto = false
    const first = t.transport.step()
    expect(t.now().stepping).toBe(true)
    for (let i = 0; i < 4; i += 1) void t.transport.step()
    const steps = () => t.log.filter((sent) => sent.method === 'sim.step')
    steps()[0]!.answer()
    await tick()
    steps()[1]!.answer()
    await first
    expect(steps()).toHaveLength(2)
    expect(t.now().stepping).toBe(false)
  })

  const attached = async () => {
    const t = setup('play')
    await t.transport.pause()
    t.state.auto = false
    return t
  }

  it('sends no step while our resume is unanswered, and stays in Play', async () => {
    const t = await attached()
    const resuming = t.transport.play()
    void t.transport.step()
    t.log.at(-1)!.answer()
    await resuming
    expect(t.methods()).toEqual(['sim.pause', 'sim.resume'])
    expect(t.now()).toMatchObject({ mode: 'play', paused: false })
  })

  it('drops the remembered press when Resume follows', async () => {
    const t = await attached()
    const stepping = t.transport.step()
    void t.transport.step()
    const resuming = t.transport.play()
    t.log[1]!.answer()
    t.log[2]!.answer()
    await Promise.all([stepping, resuming])
    expect(t.methods()).toEqual(['sim.pause', 'sim.step', 'sim.resume'])
    expect(t.now().mode).toBe('play')
  })

  it('stays paused in Play when another client resumes during our step', async () => {
    const t = await attached()
    const stepping = t.transport.step()
    t.state.label = 'play'
    t.transport.publish()
    t.log.at(-1)!.answer()
    await stepping
    expect(t.now()).toMatchObject({ mode: 'play', paused: true })
  })

  it('sends no step behind the restore of a Stop', async () => {
    const t = setup()
    await t.transport.play()
    await t.transport.pause()
    t.state.auto = false
    const stepping = t.transport.step()
    void t.transport.step()
    const stopping = t.transport.stop()
    // The step, then Stop's own pause and restore.
    for (let i = 4; i < 7; i += 1) {
      await tick()
      t.log[i]?.answer()
    }
    await Promise.all([stepping, stopping])
    expect(t.methods().slice(4, 7)).toEqual(['sim.step', 'sim.pause', 'engine.restore'])
    expect(t.methods().slice(7)).toEqual(['sim.set_speed'])
  })

  it('drops the remembered press after a failed step', async () => {
    const t = setup('play')
    await t.transport.pause()
    t.state.auto = false
    const first = t.transport.step()
    void t.transport.step()
    t.log.at(-1)!.refuse('a system panicked')
    await first
    expect(t.methods()).toEqual(['sim.pause', 'sim.step'])
    expect(t.problems).toHaveLength(1)
  })

  it('changes nothing when the client was replaced meanwhile', async () => {
    const t = setup('play')
    t.state.auto = false
    const stepping = t.transport.step()
    t.replaceClient()
    t.log[0]!.answer()
    await stepping
    expect(t.state.label).toBe('play')
    expect(t.methods()).toEqual(['sim.pause'])
  })
})

describe('speed', () => {
  it('is sent after the resume, 1 included, and 1 again after Stop', async () => {
    const t = setup()
    await t.transport.play()
    await tick()
    expect(t.methods().slice(-2)).toEqual(['sim.resume', 'sim.set_speed'])
    await t.transport.stop()
    await tick()
    t.state.speed = 0.25
    await t.transport.play()
    await tick()
    expect(t.speeds()).toEqual([1, 1, 0.25])
  })

  it('sends 1 after a Stop that went back, though the choice was 1', async () => {
    const t = setup()
    await t.transport.play()
    await tick()
    t.state.held = false
    t.state.label = 'edit'
    t.transport.publish()
    expect(t.speeds()).toEqual([1, 1])
  })

  it('sends nothing on a connection alone', () => {
    const t = setup('play')
    t.transport.publish()
    expect(t.speeds()).toEqual([])
  })

  it('always sends a choice from the menu', async () => {
    const t = setup()
    await t.transport.play()
    await tick()
    t.transport.speedChosen()
    expect(t.speeds()).toEqual([1, 1])
  })

  it('leaves another client’s game alone after our Play ended', async () => {
    const t = setup('play')
    t.state.speed = 0.25
    t.transport.speedChosen()
    await tick()
    t.state.label = 'edit'
    t.transport.publish()
    await tick()
    t.state.label = 'play'
    t.transport.publish()
    expect(t.speeds()).toEqual([0.25, 1])
  })

  it('does not claim a speed in a Play that is not ours', async () => {
    const t = setup('play')
    t.transport.publish()
    expect(t.now().speedApplies).toBe(false)
    t.transport.speedChosen()
    expect(t.now().speedApplies).toBe(true)
    t.state.label = 'edit'
    t.transport.publish()
    expect(t.now().speedApplies).toBe(true)
  })

  const playing = async () => {
    const t = setup()
    t.state.speed = 0.25
    await t.transport.play()
    await tick()
    return t
  }

  it('goes back to 1 on Stop', async () => {
    const t = await playing()
    await t.transport.stop()
    expect(t.speeds()).toEqual([0.25, 1])
  })

  it('goes back to 1 on a way out that saves, which only publishes', async () => {
    const t = await playing()
    t.state.held = false
    t.state.label = 'edit'
    t.transport.publish()
    expect(t.speeds()).toEqual([0.25, 1])
  })

  it('goes back to 1 after a new world, and is sent again by the next Play', async () => {
    const t = await playing()
    t.state.held = false
    t.transport.dropped()
    await tick()
    expect(t.speeds()).toEqual([0.25, 1])
    t.state.label = 'edit'
    await t.transport.play()
    await tick()
    expect(t.speeds()).toEqual([0.25, 1, 0.25])
  })

  it('is left alone on a new session after a drop', async () => {
    const t = await playing()
    t.state.busy = true
    t.state.held = false
    t.state.label = 'edit'
    t.transport.dropped()
    t.replaceClient()
    t.state.busy = false
    t.transport.publish()
    expect(t.speeds()).toEqual([0.25])
  })

  it('ends on the last of three quick choices', async () => {
    const t = await playing()
    t.state.auto = false
    for (const speed of [0.5, 2, 0.1]) {
      t.state.speed = speed
      t.transport.speedChosen()
    }
    t.log.at(-1)!.answer()
    await tick()
    t.log.at(-1)!.answer()
    await tick()
    expect(t.speeds()).toEqual([0.25, 0.5, 0.1])
  })

  it('reports a refusal once and tries again at the next publish', async () => {
    const t = await playing()
    t.state.auto = false
    t.state.speed = 2
    t.transport.speedChosen()
    t.log.at(-1)!.refuse('out of range')
    await tick()
    t.transport.publish()
    t.log.at(-1)!.refuse('out of range')
    await tick()
    expect(t.speeds()).toEqual([0.25, 2, 2])
    expect(t.problems.map((p) => p.message)).toEqual([
      'The speed of the game could not be changed. out of range',
    ])
  })

  it('is sent again after a reconnect', async () => {
    const t = await playing()
    t.replaceClient()
    t.transport.clientChanged()
    expect(t.speeds()).toEqual([0.25, 0.25])
  })

  it('shows and sends at once after a reconnect that follows a drop', async () => {
    const t = await playing()
    t.state.busy = true
    t.transport.dropped()
    t.replaceClient()
    t.state.busy = false
    t.state.held = false
    t.state.label = 'play'
    t.transport.clientChanged()
    expect(t.now()).toMatchObject({ mode: 'play', busy: false })
    t.state.speed = 2
    t.transport.speedChosen()
    await tick()
    expect(t.speeds()).toEqual([0.25, 1, 2])
  })

  it('is not touched after a reconnect when it was never set', async () => {
    const t = setup('play')
    t.replaceClient()
    t.transport.clientChanged()
    expect(t.speeds()).toEqual([])
  })

  it('is set to 1 on leaving', async () => {
    const t = await playing()
    await t.transport.leave()
    expect(t.speeds()).toEqual([0.25, 1])
  })

  it('does not hold up leaving when the game never answers', async () => {
    const t = await playing()
    t.state.auto = false
    const from = Date.now()
    await t.transport.leave(30)
    expect(Date.now() - from).toBeLessThan(5_000)
    expect(t.speeds()).toEqual([0.25, 1])
  })
})
