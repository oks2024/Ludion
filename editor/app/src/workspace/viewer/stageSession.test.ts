import { describe, expect, it, vi } from 'vitest'
import type { ProtocolClient } from '../../protocol/client.ts'
import { ProtocolError } from '../../protocol/client.ts'
import type { StageStatus } from '../../shell/host.ts'
import {
  createStageSession,
  LOAD_TIMEOUT_MS,
  STOP_AFTER_MS,
  type StageHost,
} from './stageSession.ts'

const SCENE = 'C:/game/scenes/model-stage.yaml'

const status = (phase: StageStatus['phase'], scene: string | null = SCENE): StageStatus => ({
  slot: 'model',
  phase,
  url: phase === 'listening' ? 'ws://stage' : null,
  scene,
  message: phase === 'exited' ? 'boom' : null,
  code: null,
  listener: null,
})

const NIGHT = 'C:/game/scenes/model-stage-night.yaml'
const OTHER = 'C:/other/scenes/model-stage.yaml'

const settle = () => new Promise((done) => setTimeout(done, 0))

/** What a connection sends before it goes live. */
const loaded = (file: string) => [
  `scene.load ${file}`,
  'sim.set_speed {"speed":1}',
  'sim.resume',
  'render.debug {"categories":[],"view":null}',
]

class FakeClient {
  closed = false
  sent: string[] = []
  loadError: Error | null = null
  /** A method that is never answered. */
  silent: string | null = null
  /** Held open until the test settles it. */
  dial!: { resolve: () => void; reject: () => void }
  private closers: (() => void)[] = []
  connect(): Promise<object> {
    return new Promise((resolve, reject) => {
      this.dial = { resolve: () => resolve({}), reject: () => reject(new Error('refused')) }
    })
  }
  call({ method, params }: { method: string; params?: { path?: string } }): Promise<object> {
    const detail = params?.path ?? (params && JSON.stringify(params))
    this.sent.push(detail ? `${method} ${detail}` : method)
    if (method === this.silent) return new Promise(() => {})
    return this.loadError ? Promise.reject(this.loadError) : Promise.resolve({})
  }
  onClose(fn: () => void) {
    this.closers.push(fn)
    return () => {}
  }
  close() {
    this.closed = true
  }
  drop() {
    this.closed = true
    for (const fn of this.closers) fn()
  }
}

interface SetupOptions {
  available?: boolean
  missing?: boolean
  /** Starts are answered by `answerStart`. */
  held?: boolean
  /** How often listening to the host fails first. */
  watchFails?: number
  addFails?: boolean
}

function setup(options: SetupOptions = {}) {
  let watchFails = options.watchFails ?? 0
  let answerStart: (answer: StageStatus) => void = () => {}
  const calls: string[] = []
  const clients: FakeClient[] = []
  let clock = 0
  let timers: { at: number; fn: () => void }[] = []
  let handler: (s: StageStatus) => void = () => {}
  let current = status('stopped', null)
  let missing = options.missing ?? false
  const begin = (verb: string, scene: string) => {
    calls.push(`${verb} ${scene}`)
    if (missing) return Promise.reject(`no scene at \`${scene}\`. Add it.`)
    if (options.held) {
      current = status('starting', scene)
      return new Promise<StageStatus>((done) => (answerStart = done))
    }
    current = status('listening', scene)
    return Promise.resolve(current)
  }
  const host: StageHost = {
    available: options.available ?? true,
    status: () => Promise.resolve(current),
    start: (_slot, opts) => begin('start', opts.scene),
    restart: (_slot, opts) => begin('restart', opts.scene),
    stop: () => {
      calls.push('stop')
      current = status('stopped', null)
      return Promise.resolve()
    },
    watchStatus: (_slot, fn) => {
      if (watchFails-- > 0) return Promise.reject(new Error('ipc'))
      handler = fn
      return Promise.resolve(() => {})
    },
    addScenes: () => {
      calls.push('addScenes')
      if (options.addFails) return Promise.reject(new Error('disk full'))
      missing = false
      return Promise.resolve([])
    },
  }
  const stage = createStageSession({
    slot: 'model',
    host,
    createClient: () => {
      const client = new FakeClient()
      clients.push(client)
      return client as unknown as ProtocolClient
    },
    timers: {
      set: (fn, ms) => {
        const timer = { at: clock + ms, fn }
        timers.push(timer)
        return timer
      },
      clear: (handle) => {
        timers = timers.filter((t) => t !== handle)
      },
    },
    now: () => clock,
  })
  return {
    stage,
    calls,
    clients,
    last: () => clients[clients.length - 1]!,
    async answerStart(answer: StageStatus) {
      answerStart(answer)
      await settle()
    },
    /** An event from an engine that has been replaced: the host's present status stands. */
    async late(old: StageStatus) {
      handler(old)
      await settle()
    },
    async emit(next: StageStatus) {
      current = next
      handler(next)
      await settle()
    },
    async advance(ms: number) {
      const end = clock + ms
      for (;;) {
        const due = timers.filter((t) => t.at <= end).sort((a, b) => a.at - b.at)[0]
        if (!due) break
        timers = timers.filter((t) => t !== due)
        clock = due.at
        due.fn()
        await settle()
      }
      clock = end
    },
    async answer(ok = true) {
      const dial = clients[clients.length - 1]!.dial
      if (ok) dial.resolve()
      else dial.reject()
      await settle()
    },
    async live() {
      const lease = stage.lease(SCENE)
      await settle()
      const attached = stage.attach(SCENE)
      await this.answer()
      return { lease, attached }
    },
  }
}

describe('stage session', () => {
  it('starts the engine once for two leases', async () => {
    const t = setup()
    t.stage.lease(SCENE)
    t.stage.lease(SCENE)
    await settle()
    expect(t.calls).toEqual([`start ${SCENE}`])
  })

  it('restarts for a lease of another folder while nothing is shown', async () => {
    const t = setup()
    t.stage.lease(SCENE)
    await settle()
    t.stage.lease(NIGHT)
    await settle()
    expect(t.calls).toEqual([`start ${SCENE}`])
    t.stage.lease(OTHER)
    await settle()
    expect(t.calls).toEqual([`start ${SCENE}`, `restart ${OTHER}`])
  })

  it('shows the scene of the attached picture, without a restart in one folder', async () => {
    const t = setup()
    const { attached: first } = await t.live()
    first.detach()
    const night = t.stage.lease(NIGHT)
    const second = t.stage.attach(NIGHT)
    await t.answer()
    expect(t.last().sent).toEqual(loaded('model-stage-night.yaml'))
    second.detach()
    t.stage.attach(SCENE)
    await t.answer()
    expect(t.last().sent).toEqual(loaded('model-stage.yaml'))
    const shown = t.last()
    night.release()
    await settle()
    expect(t.stage.getState()).toMatchObject({ kind: 'live', client: shown })
    expect(t.calls).toEqual([`start ${SCENE}`])
  })

  it('leaves an attached picture alone when a hidden tab takes a lease', async () => {
    const t = setup()
    await t.live()
    t.stage.lease(OTHER)
    await settle()
    expect(t.stage.getState()).toMatchObject({ kind: 'live', client: t.last() })
    expect(t.calls).toEqual([`start ${SCENE}`])
  })

  it('restarts for an attachment of another folder, and for the one left behind', async () => {
    const t = setup()
    await t.live()
    const other = t.stage.attach(OTHER)
    await settle()
    await t.answer()
    expect(t.calls).toEqual([`start ${SCENE}`, `restart ${OTHER}`])
    other.detach()
    await settle()
    await t.answer()
    expect(t.calls.at(-1)).toBe(`restart ${SCENE}`)
    expect(t.stage.getState().kind).toBe('live')
  })

  it('keeps a running engine of the same folder when it starts', async () => {
    const t = setup()
    await t.emit(status('listening'))
    t.stage.lease(NIGHT)
    await settle()
    expect(t.calls).toEqual([`start ${NIGHT}`])
  })

  it('keeps the engine when a new lease follows within 30 s', async () => {
    const t = setup()
    const first = t.stage.lease(SCENE)
    await settle()
    first.release()
    await t.advance(STOP_AFTER_MS - 1)
    t.stage.lease(SCENE)
    await t.advance(STOP_AFTER_MS)
    expect(t.calls).toEqual([`start ${SCENE}`])
  })

  it('stops once after the last release', async () => {
    const t = setup()
    const first = t.stage.lease(SCENE)
    await settle()
    first.release()
    first.release()
    await t.advance(STOP_AFTER_MS)
    expect(t.calls).toEqual([`start ${SCENE}`, 'stop'])
    expect(t.stage.getState()).toEqual({ kind: 'off' })
  })

  it('loads the stage scene before it goes live, at every attach', async () => {
    const t = setup()
    const { attached } = await t.live()
    expect(t.last().sent).toEqual(loaded('model-stage.yaml'))
    expect(t.stage.getState()).toMatchObject({ kind: 'live', client: t.last() })
    attached.detach()
    expect(t.clients[0]!.closed).toBe(true)
    t.stage.attach(SCENE)
    expect(t.stage.getState().kind).toBe('connecting')
    await t.answer()
    expect(t.clients).toHaveLength(2)
    expect(t.last().sent).toEqual(loaded('model-stage.yaml'))
    expect(t.stage.getState().kind).toBe('live')
  })

  it('closes the client of a dial that was detached', async () => {
    const t = setup()
    t.stage.lease(SCENE)
    await settle()
    const attached = t.stage.attach(SCENE)
    attached.detach()
    await t.answer()
    expect(t.last().closed).toBe(true)
    expect(t.last().sent).toEqual([])
    expect(t.stage.getState().kind).toBe('connecting')
  })

  it('reconnects by itself after the socket closes', async () => {
    const t = setup()
    await t.live()
    t.last().drop()
    expect(t.stage.getState().kind).toBe('lost')
    await t.advance(250)
    await t.answer(false)
    expect(t.stage.getState().kind).toBe('lost')
    await t.advance(500)
    await t.answer()
    expect(t.stage.getState().kind).toBe('live')
    expect(t.last().sent).toEqual(loaded('model-stage.yaml'))
  })

  it('gives up, and retry dials again', async () => {
    const t = setup()
    await t.live()
    t.last().drop()
    for (let i = 0; i < 20 && t.stage.getState().kind === 'lost'; i++) {
      await t.advance(4000)
      await t.answer(false)
    }
    expect(t.stage.getState()).toMatchObject({ kind: 'failed', reason: 'stopped' })
    t.stage.retry()
    await t.answer()
    expect(t.stage.getState().kind).toBe('live')
    expect(t.calls).toEqual([`start ${SCENE}`])
  })

  it('reports an engine that exited, and retry restarts it', async () => {
    const t = setup()
    await t.live()
    await t.emit(status('exited'))
    expect(t.stage.getState()).toEqual({ kind: 'failed', reason: 'stopped', detail: 'boom' })
    expect(t.last().closed).toBe(true)
    t.stage.retry()
    await settle()
    await t.answer()
    expect(t.calls).toEqual([`start ${SCENE}`, `restart ${SCENE}`])
    expect(t.stage.getState().kind).toBe('live')
  })

  it('goes off when the slot is stopped from outside, and stays off', async () => {
    const t = setup()
    await t.live()
    await t.emit(status('stopped'))
    await t.advance(STOP_AFTER_MS)
    expect(t.stage.getState()).toEqual({ kind: 'off' })
    expect(t.calls).toEqual([`start ${SCENE}`])
  })

  it('offers the stage scenes when they are missing, then goes live', async () => {
    const t = setup({ missing: true })
    t.stage.lease(SCENE)
    t.stage.attach(SCENE)
    await settle()
    expect(t.stage.getState()).toMatchObject({ kind: 'failed', reason: 'missingScenes' })
    await t.stage.addScenes('C:/game')
    await t.answer()
    expect(t.calls).toEqual([`start ${SCENE}`, 'addScenes', `restart ${SCENE}`])
    expect(t.stage.getState().kind).toBe('live')
  })

  it('shows an engine that refuses the stage scene', async () => {
    const t = setup()
    t.stage.lease(SCENE)
    await settle()
    t.stage.attach(SCENE)
    t.last().loadError = new ProtocolError({ code: 'L0001', message: 'bad scene' })
    await t.answer()
    expect(t.stage.getState()).toMatchObject({ kind: 'failed', reason: 'other' })
    expect(t.last().closed).toBe(true)
  })

  it('needs the desktop app', async () => {
    const t = setup({ available: false })
    t.stage.lease(SCENE).release()
    t.stage.attach(SCENE)
    await settle()
    expect(t.stage.getState()).toMatchObject({ kind: 'failed', reason: 'noDesktop' })
    expect(t.calls).toEqual([])
  })

  it.each(['exited', 'failed', 'busy', 'stopped'] as const)(
    'does not believe a late `%s` of the engine before a restart',
    async (phase) => {
      const t = setup({ held: true })
      t.stage.lease(SCENE)
      t.stage.attach(SCENE)
      await settle()
      await t.late(status(phase))
      await t.answerStart(status('starting'))
      expect(t.stage.getState().kind).toBe('starting')
      await t.emit(status('listening'))
      await t.answer()
      await t.late(status(phase))
      expect(t.stage.getState().kind).toBe('live')
      expect(t.last().closed).toBe(false)
    },
  )

  it('shows an engine that died before the start was answered', async () => {
    const t = setup({ held: true })
    t.stage.lease(SCENE)
    await settle()
    await t.emit(status('exited'))
    await t.answerStart(status('starting'))
    expect(t.stage.getState()).toEqual({ kind: 'failed', reason: 'stopped', detail: 'boom' })
  })

  it('ignores what the host said before a newer event', async () => {
    const t = setup()
    await t.live()
    const other = { ...status('listening'), url: 'ws://newer' }
    const asked = t.emit(status('exited'))
    const newer = t.emit(other)
    await asked
    await newer
    expect(t.stage.getState().kind).not.toBe('failed')
  })

  it.each(['sim.set_speed', 'scene.load'])(
    'gives up on an engine that never answers `%s`, and retry restarts it',
    async (method) => {
      const t = setup()
      t.stage.lease(SCENE)
      await settle()
      t.stage.attach(SCENE)
      t.last().silent = method
      await t.answer()
      await t.advance(LOAD_TIMEOUT_MS - 1)
      expect(t.stage.getState().kind).toBe('connecting')
      await t.advance(1)
      expect(t.stage.getState()).toEqual({ kind: 'failed', reason: 'noAnswer', detail: null })
      expect(t.last().closed).toBe(true)
      t.stage.retry()
      await settle()
      await t.answer()
      expect(t.calls).toEqual([`start ${SCENE}`, `restart ${SCENE}`])
      expect(t.stage.getState().kind).toBe('live')
    },
  )

  it('stops counting once it is live, refused or disconnected', async () => {
    const t = setup()
    const { attached } = await t.live()
    await t.advance(LOAD_TIMEOUT_MS)
    expect(t.stage.getState().kind).toBe('live')

    attached.detach()
    t.stage.attach(SCENE)
    t.last().loadError = new ProtocolError({ code: 'L0001', message: 'bad scene' })
    await t.answer()
    await t.advance(LOAD_TIMEOUT_MS)
    expect(t.stage.getState()).toMatchObject({ kind: 'failed', reason: 'other' })

    t.stage.retry()
    t.last().silent = 'scene.load'
    await t.answer()
    t.last().drop()
    await t.advance(250)
    await t.answer()
    await t.advance(LOAD_TIMEOUT_MS)
    expect(t.stage.getState().kind).toBe('live')
  })

  it('listens to the host again after that failed', async () => {
    const t = setup({ watchFails: 1 })
    t.stage.lease(SCENE)
    t.stage.attach(SCENE)
    await settle()
    expect(t.stage.getState().kind).toBe('failed')
    t.stage.retry()
    await settle()
    await t.answer()
    expect(t.stage.getState().kind).toBe('live')
    await t.emit(status('exited'))
    expect(t.stage.getState().kind).toBe('failed')
  })

  it.each([false, true])(
    'leaves a running engine alone after adding the stage scenes (failing: %s)',
    async (addFails) => {
      const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
      const t = setup({ addFails })
      await t.live()
      await t.stage.addScenes('C:/game')
      expect(t.stage.getState()).toMatchObject({ kind: 'live', client: t.last() })
      expect(t.calls).toEqual([`start ${SCENE}`, 'addScenes'])
      expect(warn).toHaveBeenCalledTimes(addFails ? 1 : 0)
      warn.mockRestore()
    },
  )

  it('gives an attachment the connection only while it is the latest', async () => {
    const t = setup()
    const { attached: first } = await t.live()
    expect(first.getState()).toBe(t.stage.getState())
    const second = t.stage.attach(SCENE)
    await t.answer()
    expect(first.getState()).toEqual({ kind: 'connecting' })
    expect(second.getState()).toBe(t.stage.getState())
    second.detach()
    await t.answer()
    expect(second.getState()).toEqual({ kind: 'connecting' })
    expect(first.getState()).toMatchObject({ kind: 'live', client: t.last() })
  })
})
