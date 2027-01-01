import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createLeave } from '../../shell/leave'
import { INITIAL_SESSION } from '../../shell/session'
import { UnsavedList } from '../../shell/unsaved'
import type { DocumentHost, DocumentKind, DocumentModel, DocumentModule } from '../documents/contract.ts'
import { installServices, type EditorServices } from '../services.ts'
import { createDocuments, DISPOSE_LIMIT_MS, SAVE_LIMIT_MS } from './documents.ts'

let hosts: Map<string, DocumentHost>
let log: string[]

const moduleFor = (): DocumentModule => ({
  createModel: (asset, host): DocumentModel => {
    hosts.set(asset.name, host)
    return {
      setShown: (shown) => void log.push(`${asset.name} ${shown ? 'shown' : 'hidden'}`),
      dispose: () => void log.push(`${asset.name} disposed`),
    }
  },
  Main: () => null,
})

const kind = (over: Partial<DocumentKind> = {}): DocumentKind => ({
  id: 'k',
  label: 'K',
  icon: 'code',
  opens: { kinds: ['k'] },
  load: async () => moduleFor(),
  ...over,
})

const asset = (name: string, type = 'k') => ({ file: `${name}.yaml`, kind: type, name })

const choose = vi.fn<EditorServices['choose']>()
const report = vi.fn<EditorServices['report']>()
const reports = () => report.mock.calls.map(([problem]) => problem.message)
let uninstall: () => void

beforeEach(() => {
  hosts = new Map()
  log = []
  choose.mockReset()
  report.mockReset()
  uninstall = installServices({
    choose,
    report,
    confirmLeave: async () => true,
  } as unknown as EditorServices)
})

afterEach(() => {
  uninstall()
  vi.useRealTimers()
})

const never = new Promise<never>(() => {})
const tick = () => vi.advanceTimersByTimeAsync(0)

/** A kind whose models are `make`'s, each with the host it was given. */
const kindOf = (
  make: (name: string, host: DocumentHost) => Partial<DocumentModel>,
  over: Partial<DocumentKind> = {},
) =>
  kind({
    load: async () => ({
      createModel: (asset, host): DocumentModel => {
        hosts.set(asset.name, host)
        return { dispose: () => {}, ...make(asset.name, host) }
      },
      Main: () => null,
    }),
    ...over,
  })

describe('documents', () => {
  it('opens once, brings an open tab to the front and tells both models', async () => {
    const docs = createDocuments([kind()], new UnsavedList())
    expect(await docs.getState().openAsset(asset('a'))).toBe('opened')
    await docs.getState().openAsset(asset('b'))
    await docs.getState().openAsset(asset('a'))
    expect(docs.getState().tabs.map((t) => t.id)).toEqual(['k:a.yaml', 'k:b.yaml'])
    expect(docs.getState().activeId).toBe('k:a.yaml')
    expect(log).toEqual(['a shown', 'a hidden', 'b shown', 'b hidden', 'a shown'])
    expect(await docs.getState().openAsset(asset('x', 'unknown'))).toBe('noViewer')
  })

  it('opens nothing when beforeOpen says no', async () => {
    const docs = createDocuments([kind({ beforeOpen: async () => false })], new UnsavedList())
    expect(await docs.getState().openAsset(asset('a'))).toBe('refused')
    expect(docs.getState().tabs).toEqual([])
  })

  it('makes no model for a tab closed during its load', async () => {
    let arrive!: () => void
    const gate = new Promise<void>((resolve) => (arrive = resolve))
    const docs = createDocuments(
      [kind({ load: async () => (await gate, moduleFor()) })],
      new UnsavedList(),
    )
    const opened = docs.getState().openAsset(asset('a'))
    await Promise.resolve()
    expect(docs.getState().tabs[0]?.status).toBe('loading')
    await docs.getState().closeTab('k:a.yaml')
    arrive()
    await opened
    expect(docs.getState().tabs).toEqual([])
    expect(log).toEqual([])
  })

  it('shows a failed load, and loads again on retry', async () => {
    const load = vi
      .fn<DocumentKind['load']>()
      .mockRejectedValueOnce(new Error('no module'))
      .mockImplementation(async () => moduleFor())
    const docs = createDocuments([kind({ load })], new UnsavedList())
    await docs.getState().openAsset(asset('a'))
    expect(docs.getState().tabs[0]).toMatchObject({ status: 'failed', error: 'no module' })
    await docs.getState().retry('k:a.yaml')
    expect(docs.getState().tabs[0]?.status).toBe('ready')
  })

  it('keeps one tab of a single kind, and asks before it drops unsaved work', async () => {
    const unsaved = new UnsavedList()
    const docs = createDocuments([kind({ single: true })], unsaved)
    await docs.getState().openAsset(asset('a'))
    const discard = vi.fn()
    hosts.get('a')!.setUnsaved(true, discard)
    expect(unsaved.entries().map((e) => e.label)).toEqual(['a.yaml'])

    choose.mockResolvedValueOnce(null)
    expect(await docs.getState().openAsset(asset('b'))).toBe('refused')
    expect(docs.getState().tabs.map((t) => t.title)).toEqual(['a'])

    choose.mockResolvedValueOnce('discard')
    expect(await docs.getState().openAsset(asset('b'))).toBe('opened')
    expect(discard).toHaveBeenCalledOnce()
    expect(docs.getState().tabs.map((t) => t.title)).toEqual(['b'])
    expect(docs.getState().activeId).toBe('k:b.yaml')
    expect(log).toContain('a disposed')
    expect(unsaved.entries()).toEqual([])
  })

  it('closes on Discard even when discard leaves the mark to the host', async () => {
    const unsaved = new UnsavedList()
    const docs = createDocuments([kind()], unsaved)
    await docs.getState().openAsset(asset('a'))
    await docs.getState().openAsset(asset('b'))
    hosts.get('b')!.setUnsaved(true, () => {})
    choose.mockResolvedValueOnce('discard')
    expect(await docs.getState().closeTab('k:b.yaml')).toBe(true)
    expect(choose.mock.calls[0]![0].buttons.map((b) => b.id)).toEqual(['discard', 'cancel'])
    expect(unsaved.entries()).toEqual([])
    expect(docs.getState().activeId).toBe('k:a.yaml')
  })

  it('keeps the tab when the way out is refused, and clears its flags', async () => {
    uninstall()
    uninstall = installServices({
      report: () => {},
      confirmLeave: async () => false,
    } as unknown as EditorServices)
    const docs = createDocuments([kind()], new UnsavedList())
    await docs.getState().openAsset(asset('a'))
    expect(await docs.getState().closeTab('k:a.yaml')).toBe(false)
    expect(docs.getState().tabs[0]?.closing).toBe(false)
    expect(docs.getState().closingId).toBeNull()
  })

  it('disposes every model on closeAll', async () => {
    const docs = createDocuments([kind()], new UnsavedList())
    await docs.getState().openAsset(asset('a'))
    await docs.getState().openAsset(asset('b'))
    await docs.getState().closeAll()
    expect(docs.getState().tabs).toEqual([])
    expect(log.filter((line) => line.endsWith('disposed'))).toEqual(['a disposed', 'b disposed'])
  })

  it('asks about a marked tab that has nothing in the list', async () => {
    const docs = createDocuments([kind()], new UnsavedList())
    await docs.getState().openAsset(asset('a'))
    hosts.get('a')!.setUnsaved(true, { listedAs: 'draft:nowhere' })
    expect(docs.getState().tabs[0]?.unsaved).toBe(true)
    choose.mockResolvedValueOnce('cancel')
    expect(await docs.getState().closeTab('k:a.yaml')).toBe(false)
    choose.mockResolvedValueOnce('discard')
    expect(await docs.getState().closeTab('k:a.yaml')).toBe(true)
  })

  it('asks once on Discard with the real leave question, whatever discard does to the mark', async () => {
    const unsaved = new UnsavedList()
    const docs = createDocuments([kind()], unsaved)
    const asked: string[] = []
    const ask = async ({ title }: { title: string }) => (asked.push(title), 'discard')
    const leave = createLeave({
      leaveField: () => 'none',
      settle: async () => 'settled',
      pending: () => false,
      refusals: () => 0,
      rejectedField: () => null,
      flush: async () => {},
      session: () => INITIAL_SESSION,
      entries: () => unsaved.entries(),
      closes: (entry) => docs.getState().closesEntry(entry),
      terminals: () => [],
      canSave: () => false,
      scene: () => 0,
      probePlayed: async () => false,
      inPlay: () => false,
      choose: ask,
      save: async () => ({ kind: 'cancelled' }),
      report: () => {},
    })
    uninstall()
    uninstall = installServices({ choose: ask, report, confirmLeave: leave } as unknown as EditorServices)
    await docs.getState().openAsset(asset('a'))
    hosts.get('a')!.setUnsaved(true, () => {})
    expect(await docs.getState().closeTab('k:a.yaml')).toBe(true)
    expect(asked).toEqual(['Save changes to a?'])
  })

  it('marks and lists each part of a tab on its own', async () => {
    const unsaved = new UnsavedList()
    const docs = createDocuments([kind()], unsaved)
    await docs.getState().openAsset(asset('a'))
    const host = hosts.get('a')!
    host.setUnsaved(true, () => {})
    host.setUnsaved(true, () => {}, 'palette')
    expect(unsaved.entries().map((e) => [e.key, e.label])).toEqual([
      ['tab:k:a.yaml', 'a.yaml'],
      ['tab:k:a.yaml#palette', 'a.yaml (palette)'],
    ])
    host.setUnsaved(false)
    expect(docs.getState().tabs[0]?.unsaved).toBe(true)
    await unsaved.entries()[0]!.discard()
    expect(unsaved.entries()).toEqual([])
    expect(docs.getState().tabs[0]?.unsaved).toBe(false)
  })

  it('does not let an entry listed before discard later edits', async () => {
    const unsaved = new UnsavedList()
    const docs = createDocuments([kind()], unsaved)
    await docs.getState().openAsset(asset('a'))
    const host = hosts.get('a')!
    const discard = vi.fn()
    host.setUnsaved(true, discard)
    const answered = unsaved.entries()[0]!
    host.setUnsaved(false)
    host.setUnsaved(true, discard)
    await answered.discard()
    expect(discard).not.toHaveBeenCalled()
    expect(unsaved.entries()).toHaveLength(1)
  })

  it('gives up a save without an answer, and lets a new one start', async () => {
    vi.useFakeTimers()
    let late!: (result: { saved: false; why: string }) => void
    const save = vi
      .fn<NonNullable<DocumentModel['save']>>()
      .mockReturnValueOnce(new Promise((resolve) => (late = resolve)))
      .mockResolvedValue({ saved: true })
    const docs = createDocuments([kindOf(() => ({ save }))], new UnsavedList())
    await docs.getState().openAsset(asset('a'))
    const first = docs.getState().save('k:a.yaml')
    await vi.advanceTimersByTimeAsync(SAVE_LIMIT_MS)
    expect(await first).toBe(false)
    expect(docs.getState().tabs[0]?.saving).toBe(false)
    expect(reports()).toEqual(['Saving a is taking too long. Try again.'])
    expect(await docs.getState().save('k:a.yaml')).toBe(true)
    late({ saved: false, why: 'too late' })
    await tick()
    expect(reports()).toHaveLength(1)
  })

  it('does not hand a reopened file the save of its old tab', async () => {
    const save = vi
      .fn<NonNullable<DocumentModel['save']>>()
      .mockReturnValueOnce(never)
      .mockResolvedValue({ saved: true })
    const docs = createDocuments([kindOf(() => ({ save }))], new UnsavedList())
    await docs.getState().openAsset(asset('a'))
    vi.useFakeTimers()
    void docs.getState().save('k:a.yaml')
    const closed = docs.getState().closeTab('k:a.yaml')
    await vi.advanceTimersByTimeAsync(3000)
    expect(await closed).toBe(true)
    await docs.getState().openAsset(asset('a'))
    expect(await docs.getState().save('k:a.yaml')).toBe(true)
    expect(save).toHaveBeenCalledTimes(2)
  })

  it('does not let a dispose that never answers hold up other closes, or a reopened file', async () => {
    vi.useFakeTimers()
    const unsaved = new UnsavedList()
    const docs = createDocuments(
      [kindOf((name) => ({ dispose: () => (name === 'a' ? never : undefined) }))],
      unsaved,
    )
    await docs.getState().openAsset(asset('a'))
    await docs.getState().openAsset(asset('b'))
    const first = docs.getState().closeTab('k:a.yaml')
    await tick()
    expect(docs.getState().tabs.map((t) => t.title)).toEqual(['b'])
    expect(await docs.getState().closeTab('k:b.yaml')).toBe(true)
    await docs.getState().openAsset(asset('a'))
    hosts.get('a')!.setUnsaved(true, () => {})
    await vi.advanceTimersByTimeAsync(DISPOSE_LIMIT_MS)
    expect(await first).toBe(true)
    expect(reports()).toEqual(['a did not close cleanly.'])
    expect(unsaved.entries()).toHaveLength(1)
  })

  it('runs one close at a time, and asks nothing for the second', async () => {
    const docs = createDocuments([kind()], new UnsavedList())
    await docs.getState().openAsset(asset('a'))
    await docs.getState().openAsset(asset('b'))
    hosts.get('a')!.setUnsaved(true, () => {})
    hosts.get('b')!.setUnsaved(true, () => {})
    choose.mockResolvedValue('cancel')
    const first = docs.getState().closeTab('k:a.yaml')
    expect(docs.getState().closingId).toBe('k:a.yaml')
    expect(await docs.getState().closeTab('k:b.yaml')).toBe(false)
    await first
    expect(choose).toHaveBeenCalledOnce()
    expect(docs.getState().closingId).toBeNull()
  })

  it('opens a file once when it is asked for twice', async () => {
    const beforeOpen = vi.fn(async () => true)
    const docs = createDocuments([kind({ single: true, beforeOpen })], new UnsavedList())
    const both = [docs.getState().openAsset(asset('a')), docs.getState().openAsset(asset('a'))]
    expect(await Promise.all(both)).toEqual(['opened', 'opened'])
    expect(beforeOpen).toHaveBeenCalledOnce()
    expect(docs.getState().tabs).toHaveLength(1)
  })

  it('asks about work that appeared while beforeOpen ran', async () => {
    const unsaved = new UnsavedList()
    const discard = vi.fn()
    const docs = createDocuments(
      [
        kind({
          single: true,
          beforeOpen: async (next) => {
            if (next.name === 'b') hosts.get('a')!.setUnsaved(true, discard)
            return true
          },
        }),
      ],
      unsaved,
    )
    await docs.getState().openAsset(asset('a'))
    choose.mockResolvedValueOnce('cancel')
    expect(await docs.getState().openAsset(asset('b'))).toBe('refused')
    expect(choose).toHaveBeenCalledOnce()
    expect(discard).not.toHaveBeenCalled()
    expect(unsaved.entries()).toHaveLength(1)
  })

  it('throws nothing away when beforeOpen refuses after Discard', async () => {
    const unsaved = new UnsavedList()
    const discard = vi.fn()
    const docs = createDocuments(
      [kind({ single: true, beforeOpen: async (next) => next.name !== 'b' })],
      unsaved,
    )
    await docs.getState().openAsset(asset('a'))
    hosts.get('a')!.setUnsaved(true, discard)
    choose.mockResolvedValueOnce('discard')
    expect(await docs.getState().openAsset(asset('b'))).toBe('refused')
    expect(discard).not.toHaveBeenCalled()
    expect(unsaved.entries()).toHaveLength(1)
  })

  it('reports a setShown that throws, and goes on', async () => {
    const docs = createDocuments(
      [
        kindOf(() => ({
          setShown: () => {
            throw new Error('no picture')
          },
        })),
      ],
      new UnsavedList(),
    )
    await docs.getState().openAsset(asset('a'))
    expect(await docs.getState().openAsset(asset('b'))).toBe('opened')
    expect(docs.getState().tabs.map((t) => t.status)).toEqual(['ready', 'ready'])
    expect(reports()).toContain('no picture')
  })

  it('disposes the old model before a retry', async () => {
    const dispose = vi.fn()
    let loads = 0
    const docs = createDocuments([kindOf(() => ({ dispose }))], new UnsavedList())
    await docs.getState().openAsset(asset('a'))
    loads = dispose.mock.calls.length
    docs.setState((s) => ({ tabs: s.tabs.map((t) => ({ ...t, status: 'failed' as const })) }))
    await docs.getState().retry('k:a.yaml')
    expect(dispose).toHaveBeenCalledTimes(loads + 1)
    expect(docs.getState().tabs[0]?.status).toBe('ready')
  })

  it('opens and closes nothing around a closeAll, and disposes within one bound', async () => {
    const docs = createDocuments(
      [kindOf((name) => ({ dispose: () => (log.push(`${name} disposed`), never) }))],
      new UnsavedList(),
    )
    await docs.getState().openAsset(asset('a'))
    await docs.getState().openAsset(asset('b'))
    hosts.get('a')!.setUnsaved(true, () => {})
    let answer!: (id: string) => void
    choose.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)))
    vi.useFakeTimers()
    const closing = docs.getState().closeTab('k:a.yaml')
    const opening = docs.getState().openAsset(asset('c'))
    const all = docs.getState().closeAll()
    expect(docs.getState().tabs).toEqual([])
    expect(log).toEqual(['a disposed', 'b disposed'])
    expect(docs.getState().closeAll()).toBe(all)
    expect(await docs.getState().openAsset(asset('n'))).toBe('refused')
    answer('discard')
    await vi.advanceTimersByTimeAsync(DISPOSE_LIMIT_MS)
    await all
    expect(await closing).toBe(false)
    expect(await opening).toBe('refused')
    expect(docs.getState().tabs).toEqual([])
    expect(await docs.getState().openAsset(asset('n'))).toBe('opened')
  })
})
