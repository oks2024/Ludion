import { describe, expect, it, vi } from 'vitest'
import { applyPlan } from './applyPlan.ts'
import { planRemove } from './actions.ts'
import { readClip } from './clipboard.ts'
import { isRefusal } from './plan.ts'
import { showToast } from '../ui/toasts.ts'
import { componentCommands } from './componentCommands.ts'
import { copyComponent } from './clipboard.ts'
import { componentMenu } from './componentMenu.ts'
import type { AppState } from '../store/appState.ts'
import { context, id, object } from './testScene.ts'
import type { MenuItem } from '../ui/menuModel.ts'

vi.mock('../ui/toasts.ts', async (original) => ({ ...(await original<object>()), showToast: vi.fn() }))

const ctx = context([object(1, { Transform: {}, Camera: {}, CameraRig: {} }), object(2, { Transform: {} })], {}, {
  schemas: { Transform: {}, Camera: {}, CameraRig: {} },
})
const run = vi.fn(async () => ({ ok: true as const, spawned: [], notes: [] }))

const menu = (component: string, targets = [id(1)], clip: ReturnType<typeof copyComponent> = null) =>
  Object.fromEntries(
    componentMenu({ ctx, component, targets, clip, run, context: async () => ctx })
      .filter((entry): entry is MenuItem => entry.kind === 'item')
      .map((entry) => [entry.label, entry]),
  )

describe('componentMenu', () => {
  it('says what depends on a component, and removes without asking', async () => {
    const remove = menu('Camera')['Remove component']!
    expect(remove.disabledReason).toBeUndefined()
    expect(remove.hint).toMatch(/will not work without it/)
    remove.run()
    await vi.waitFor(() => expect(run).toHaveBeenCalledTimes(1))
  })

  it('gives a reason for what cannot run', () => {
    const items = menu('Camera')
    for (const label of ['Reset to default', 'Paste values', 'Paste as new component']) {
      expect(items[label]!.disabledReason).toBeTruthy()
    }
  })

  it('pastes values onto the same component, and as new where it is missing', () => {
    const clip = copyComponent(ctx, id(1), 'Camera')
    expect(menu('Camera', [id(1)], clip)['Paste values']!.disabledReason).toBeUndefined()
    expect(menu('Camera', [id(1)], clip)['Paste as new component']!.disabledReason).toMatch(/already/)
    expect(menu('Transform', [id(2)], clip)['Paste as new component']!.disabledReason).toBeUndefined()
  })
})

describe('componentCommands', () => {
  const state = (ids: unknown[], mode = 'edit') => ({ selection: { ids }, session: { mode } }) as unknown as AppState
  const commands = componentCommands({ context: async () => ctx, load: () => ctx.scene.load, run, openAdd: () => {}, card: () => null })

  it('needs a selection and edit mode, and says which is lacking', () => {
    const add = commands.find((c) => c.id === 'component.add')!
    expect(add.when(state([id(2)]))).toBe(true)
    expect(add.reason!(state([]))).toBe('Select an object first.')
    expect(add.reason!(state([id(2)], 'play'))).toBe('Stop Play first.')
  })

  it('adds a Collider once however often it is asked at once', async () => {
    run.mockClear()
    const add = commands.find((c) => c.id === 'component.addCollider')!
    await Promise.all([add.run(state([id(2)])), add.run(state([id(2)]))])
    expect(run).toHaveBeenCalledTimes(1)
  })
})

describe('refusals and guards', () => {
  const items = (entries: ReturnType<typeof componentMenu>) =>
    Object.fromEntries(entries.filter((e): e is MenuItem => e.kind === 'item').map((e) => [e.label, e]))
  const base = { ctx, component: 'Camera', targets: [id(1)], clip: null, run, context: async () => ctx }

  it('does nothing from a menu left open over another load, Reset included', async () => {
    run.mockClear()
    const reset = vi.fn()
    const later = { ...ctx, scene: { ...ctx.scene, load: '2' } }
    const menu = items(componentMenu({ ...base, context: async () => later, reset: { run: reset } }))
    menu['Remove component']!.run()
    menu['Reset to default']!.run()
    await vi.waitFor(() => expect(showToast).toHaveBeenCalledTimes(2))
    expect(run).not.toHaveBeenCalled()
    expect(reset).not.toHaveBeenCalled()
  })

  it('resets through the host, and changes nothing in Play while Copy stays', async () => {
    const reset = vi.fn()
    items(componentMenu({ ...base, reset: { run: reset } }))['Reset to default']!.run()
    await vi.waitFor(() => expect(reset).toHaveBeenCalled())
    const locked = items(componentMenu({ ...base, disabledReason: 'Stop Play first.', reset: { run: reset } }))
    expect(locked['Remove component']!.disabledReason).toBe('Stop Play first.')
    expect(locked['Reset to default']!.disabledReason).toBe('Stop Play first.')
    expect(locked['Copy component']!.disabledReason).toBeUndefined()
  })

  it('says a clip is damaged, or of another version', () => {
    for (const text of ['{"kind":"ludion-component","ver', '{"kind":"ludion-component","version":9}']) {
      const clip = readClip(text)
      const reason = items(componentMenu({ ...base, clip }))['Paste values']!.disabledReason
      expect(reason).toMatch(/damaged|another version/)
    }
  })

  it('says what else needs a removed component', () => {
    const animated = context([object(1, { Mesh: {}, Animation: {} })])
    const planned = planRemove(animated, 'Mesh', [id(1)])
    expect(!isRefusal(planned) && planned.notes).toContain('"Animation" will not work without it.')
  })

  it('keeps the hands off what the engine writes and off a prefab link', () => {
    const linked = context([object(1, { PrefabInstance: {} })])
    const menu = items(componentMenu({ ...base, ctx: linked, component: 'PrefabInstance' }))
    for (const label of ['Copy component', 'Paste as new component', 'Remove component']) {
      expect(menu[label]!.disabledReason).toContain('prefab')
    }
    const written = context([object(1, { State: {} })], {}, { schemas: { State: { 'x-engine-written': true } } })
    const other = items(componentMenu({ ...base, ctx: written, component: 'State' }))
    expect(other['Remove component']!.disabledReason).toContain('engine writes')
  })

  it('gives a toast when the runner rejects', async () => {
    vi.mocked(showToast).mockClear()
    const done = await applyPlan({ label: 'x', ops: [], notes: [] }, async () => Promise.reject(new Error('no')))
    expect(done).toBe(false)
    expect(showToast).toHaveBeenCalledWith(expect.objectContaining({ error: true }))
  })

  it('pastes after the copy asked just before it', async () => {
    run.mockClear()
    let reads = 0
    const commands = componentCommands({
      // The copy's read is slow: a paste that did not wait for it would find nothing.
      context: () => new Promise((done) => setTimeout(() => done(ctx), reads++ === 0 ? 30 : 0)),
      load: () => ctx.scene.load,
      run,
      openAdd: () => {},
      card: () => 'Camera',
    })
    const state = (index: number) => ({ selection: { ids: [id(index)] }, session: { mode: 'edit' } }) as unknown as AppState
    const named = (name: string) => commands.find((c) => c.id === name)!
    const copy = named('component.copy').run(state(1))
    const paste = named('component.paste').run(state(2))
    await Promise.all([copy, paste, named('component.paste').run(state(2))])
    expect(run).toHaveBeenCalledTimes(1)
  })
})
