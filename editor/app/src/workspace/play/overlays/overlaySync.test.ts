// @vitest-environment jsdom
// jsdom for the browser storage the choice is kept in.
import { beforeEach, describe, expect, it } from 'vitest'
import { ProtocolError, type ProtocolClient } from '../../../protocol/client.ts'
import type { DiagnosticView } from '../../../viewer/diagnostic.ts'
import { sessionStore } from '../../store/session.ts'
import { createOverlayStore, overlayStore } from './overlayStore.ts'
import { chooseOverlay, createOverlaySync, installOverlays, type DebugClient } from './overlaySync.ts'
import { DEFAULT_CHOICE, OVERLAYS, partly, shownChoice, type OverlayId } from './overlays.ts'

function engine(enabled: string[] = [], known?: string[]) {
  const e = {
    enabled,
    writes: [] as string[][],
    calls: 0,
    refuse: false,
    silent: false,
    call: (async (command: { params: { categories?: string[] } }) => {
      e.calls += 1
      if (e.silent) return new Promise(() => {})
      const { categories } = command.params
      if (categories !== undefined) {
        if (e.refuse) {
          throw new ProtocolError({ code: 'L0001', message: 'No.', help: null } as never)
        }
        e.writes.push(categories)
        e.enabled = categories
      }
      return { kind: 'render_debug', enabled: e.enabled, drawn: ['colliders'], known }
    }) as unknown as DebugClient['call'],
  }
  return e
}

describe('overlay sync', () => {
  let store: ReturnType<typeof createOverlayStore>
  let client: DebugClient | null
  let problems: DiagnosticView[]

  beforeEach(() => {
    localStorage.clear()
    store = createOverlayStore()
    client = null
    problems = []
  })

  const sync = () =>
    createOverlaySync({ client: () => client, store, report: (p) => void problems.push(p) })

  const shown = () => {
    const { wanted, pending, enabled, known } = store.getState()
    return shownChoice(wanted, pending, enabled, known)
  }

  /** A click on the menu: the opposite of the tick. */
  const click = async (s: ReturnType<typeof sync>, id: OverlayId) => {
    store.getState().setChoice(id, !shown()[id])
    s.chosen()
    await s.idle()
  }

  const attached = async () => {
    const s = sync()
    s.clientChanged()
    await s.idle()
    return s
  }

  const LATER = ['icons', 'zones', 'colliders', 'nav', 'perception', 'path']

  it('shows what the engine has, and a click changes only that, after another’s "all"', async () => {
    const e = engine(['all'], LATER)
    client = e
    const s = await attached()
    expect(Object.values(shown())).toEqual([true, true, true, true, true, true])
    e.enabled = []
    s.refresh()
    await s.idle()
    expect(Object.values(shown())).toEqual([false, false, false, false, false, false])
    await click(s, 'colliders')
    expect(e.writes).toEqual([['colliders']])
    expect(store.getState().wanted).toEqual({ ...DEFAULT_CHOICE, colliders: true })
  })

  it('keeps an overlay that another switched on when a different one is clicked', async () => {
    const e = engine()
    client = e
    const s = await attached()
    e.enabled = ['perception']
    await click(s, 'colliders')
    expect(e.enabled).toEqual(['perception', 'colliders'])
    expect(shown().sight).toBe(true)
  })

  it('counts quick clicks on several overlays, the newest of each', async () => {
    const e = engine(['motor'])
    client = e
    const s = sync()
    for (const [id, on] of [
      ['colliders', true],
      ['navigation', true],
      ['sight', true],
      ['sight', false],
    ] as const) {
      store.getState().setChoice(id, on)
      s.chosen()
    }
    await s.idle()
    expect(e.writes).toEqual([['motor', 'colliders', 'nav']])
  })

  it('removes an overlay the person switches off, whoever switched it on', async () => {
    const e = engine(['nav'])
    client = e
    const s = await attached()
    await click(s, 'navigation')
    expect(e.enabled).toEqual([])
  })

  it('takes off on leaving only what this window switched on', async () => {
    const e = engine(['perception'])
    client = e
    const s = await attached()
    await click(s, 'navigation')
    e.enabled = [...e.enabled, 'path']
    await s.leave(500)
    expect(e.enabled).toEqual(['perception', 'path'])
  })

  it('counts what is wanted as its own on a new connection to the same engine', async () => {
    const e = engine(['colliders', 'motor'])
    client = e
    store.getState().setChoice('colliders', true)
    const s = await attached()
    expect(e.writes).toEqual([])
    await s.leave(500)
    expect(e.enabled).toEqual(['motor'])
  })

  it('shows a part as off, adds the whole and leaves the part', async () => {
    const e = engine(['nav:grid', 'perception:rays'])
    client = e
    const s = await attached()
    const of = (id: string) => OVERLAYS.find((o) => o.id === id)!
    for (const id of ['navigation', 'sight'] as const) {
      expect(shown()[id]).toBe(false)
      expect(partly(of(id), e.enabled)).toBe(true)
    }
    await click(s, 'navigation')
    expect(e.enabled).toEqual(['nav:grid', 'perception:rays', 'nav'])
    expect(partly(of('navigation'), e.enabled)).toBe(false)
    await click(s, 'navigation')
    expect(e.enabled).toEqual(['nav:grid', 'perception:rays'])
  })

  it('sends the choice on a new connection and keeps what others switched on', async () => {
    const e = engine(['motor', 'perception', 'cover'])
    client = e
    store.getState().setChoice('colliders', true)
    const s = sync()
    s.clientChanged()
    await s.idle()
    expect(e.enabled).toEqual(['motor', 'perception', 'cover', 'colliders'])
    expect(store.getState().drawn).toEqual(['colliders'])
    expect(store.getState().known).toBeNull()
  })

  it('goes by the engine’s list when there is one', async () => {
    const e = engine([], ['icons', 'zones', 'colliders'])
    client = e
    const s = sync()
    s.clientChanged()
    await s.idle()
    expect(e.enabled).toEqual(['icons'])
    expect(store.getState().known).toEqual(['icons', 'zones', 'colliders'])
  })

  it('ends on the last of three quick clicks', async () => {
    const e = engine()
    client = e
    const s = sync()
    for (const [id, on] of [
      ['colliders', true],
      ['navigation', true],
      ['colliders', false],
    ] as const) {
      store.getState().setChoice(id, on)
      s.chosen()
    }
    await s.idle()
    expect(e.writes).toEqual([['nav']])
  })

  it('does not write to a client that was replaced meanwhile', async () => {
    const old = engine(['colliders'])
    const next = engine()
    client = old
    const s = sync()
    s.chosen()
    await Promise.resolve()
    client = next
    s.clientChanged()
    await s.idle()
    expect(old.writes).toEqual([])
    expect(next.calls).toBeGreaterThan(0)
  })

  it('reports a refusal at each click and shows what the engine has', async () => {
    const e = engine(['perception'])
    e.refuse = true
    client = e
    const s = await attached()
    expect(problems).toEqual([])
    await click(s, 'colliders')
    await click(s, 'navigation')
    expect(problems.map((p) => p.code)).toEqual(['L0001', 'L0001'])
    expect(shown()).toMatchObject({ colliders: false, navigation: false, sight: true })
    // What the person wanted is still kept.
    const reopened = createOverlayStore()
    expect(reopened.getState().wanted).toMatchObject({ colliders: true, navigation: true })
    // And a refused click is not sent again with the next one.
    e.refuse = false
    await click(s, 'paths')
    expect(e.enabled).toEqual(['perception', 'path'])
  })

  it('leaves another program’s "all" alone and says so at each click', async () => {
    const e = engine(['all'])
    client = e
    const s = await attached()
    expect(problems).toEqual([])
    await click(s, 'colliders')
    await click(s, 'colliders')
    expect(e.writes).toEqual([])
    expect(problems).toHaveLength(2)
    expect(shown().colliders).toBe(true)
  })

  it('says a refusal once for one click', async () => {
    const e = engine()
    e.refuse = true
    client = e
    const s = sync()
    store.getState().setChoice('colliders', true)
    s.chosen()
    s.chosen()
    await s.idle()
    s.chosen()
    await s.idle()
    expect(problems).toHaveLength(1)
  })

  it('takes our categories off on leaving', async () => {
    const e = engine(['motor'])
    client = e
    store.getState().setChoice('colliders', true)
    store.getState().setChoice('navigation', true)
    const s = await attached()
    await s.leave(500)
    expect(e.enabled).toEqual(['motor'])
  })

  it('leaves a silent client after the limit, and writes nothing later', async () => {
    const e = engine()
    e.silent = true
    client = e
    const s = sync()
    s.chosen()
    await s.leave(20)
    s.chosen()
    expect(e.writes).toEqual([])
  })

  it('keeps the choice per project and survives broken text', () => {
    store.getState().open('D:/a')
    store.getState().setChoice('sight', true)
    store.getState().open('D:/b')
    expect(store.getState().wanted).toEqual(DEFAULT_CHOICE)
    store.getState().open('D:/a')
    expect(store.getState().wanted.sight).toBe(true)
    localStorage.setItem('ludion.overlays:D:/c', '{not json')
    store.getState().open('D:/c')
    expect(store.getState().wanted).toEqual(DEFAULT_CHOICE)
  })

  it('follows the connection of the window', async () => {
    const e = engine()
    const installed = installOverlays(() => {})
    try {
      sessionStore.getState().set({
        client: e as unknown as ProtocolClient,
        connection: 'connected',
      })
      chooseOverlay('colliders', true)
      await new Promise((done) => setTimeout(done, 0))
      expect(e.enabled).toEqual(['colliders'])
      await installed.leave()
      expect(e.enabled).toEqual([])
    } finally {
      installed.uninstall()
      sessionStore.getState().set({ client: null, connection: 'idle' })
      overlayStore.setState({ wanted: DEFAULT_CHOICE, pending: {} })
    }
  })
})
