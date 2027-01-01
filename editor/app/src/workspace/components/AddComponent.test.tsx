// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { eyedropperStore } from '../pickers/eyedropper.ts'
import { showToast } from '../ui/toasts.ts'
import { find, key, mount, settle, type } from '../ui/testDom.ts'
import { AddComponent, type AddComponentProps } from './AddComponent.tsx'
import type { Run } from './applyPlan.ts'
import { CATALOGUE } from './catalogue.ts'
import type { Plan } from './plan.ts'
import { context, id, object } from './testScene.ts'

vi.mock('../ui/toasts.ts', async (original) => ({ ...(await original<object>()), showToast: vi.fn() }))

const wait = () => act(() => new Promise<void>((done) => setTimeout(done, 80)))
const schemas = Object.fromEntries([...CATALOGUE.keys()].map((name) => [name, {}]))
const done: Awaited<ReturnType<Run>> = { ok: true, spawned: [], notes: [] }

describe('AddComponent', () => {
  let view: ReturnType<typeof mount>
  afterEach(() => {
    view.unmount()
    eyedropperStore.getState().disarm()
    vi.mocked(showToast).mockClear()
  })

  const open = async (more: Partial<AddComponentProps> = {}, objects = [object(1, { Transform: {} })]) => {
    const run = vi.fn<Run>(async () => done)
    const onAdded = vi.fn()
    const props: AddComponentProps = {
      targets: objects.map((o) => o.entity),
      context: async () => context(objects, {}, { schemas }),
      run,
      onAdded,
      renderAssetChoice: ({ label, onChange }) => <button onClick={() => onChange('sounds/hit.wav')}>{label}</button>,
      renderObjectChoice: () => null,
      ...more,
    }
    view = mount(<AddComponent {...props} />)
    const trigger = find<HTMLButtonElement>('button')
    act(() => trigger.focus())
    act(() => trigger.click())
    await settle()
    const change = async (next: Partial<AddComponentProps>) => {
      view.render(<AddComponent {...props} {...next} />)
      await settle()
    }
    return { run: props.run as typeof run, onAdded, trigger, change }
  }
  const search = () => find<HTMLInputElement>('[role="combobox"]')
  const popup = () => document.querySelector('[role="dialog"]:not([data-closed])')
  const planned = (run: { mock: { calls: [Plan][] } }) => run.mock.calls[0]![0].ops
  const enter = async (target: EventTarget = document.activeElement!) => {
    key(target, 'Enter')
    await settle()
  }
  const button = (text: string) => [...document.querySelectorAll('button')].find((b) => b.textContent === text)!

  it('adds a Collider once for "solid" and Enter', async () => {
    const { run, onAdded } = await open()
    type(search(), 'solid')
    key(search(), 'Enter')
    await enter(search())
    expect(run).toHaveBeenCalledTimes(1)
    expect(planned(run)).toMatchObject([{ op: 'set', component: 'Collider' }])
    expect(onAdded).toHaveBeenCalledExactlyOnceWith('Collider')
    expect(popup()).toBeNull()
  })

  it('changes nothing on Escape and gives the focus back', async () => {
    const { run, trigger } = await open()
    key(search(), 'Escape')
    await settle()
    expect(popup()).toBeNull()
    expect(document.activeElement).toBe(trigger)
    expect(run).not.toHaveBeenCalled()
  })

  it('asks for what a component needs, and Enter adds once it is chosen', async () => {
    const { run } = await open()
    type(search(), 'audio')
    await enter(search())
    expect(run).not.toHaveBeenCalled()
    expect(button('Add').getAttribute('aria-disabled') ?? button('Add').getAttribute('data-disabled')).not.toBeNull()
    act(() => button('Sound').click())
    // Enter on the picker's own button is the picker's, and the focus then moves on to Add.
    await enter(button('Sound'))
    expect(run).not.toHaveBeenCalled()
    await wait()
    expect(document.activeElement).toBe(button('Add'))
    act(() => button('Add').click())
    await settle()
    expect(run).toHaveBeenCalledTimes(1)
    expect(planned(run).at(-1)).toMatchObject({ component: 'AudioEmitter', value: { sound: 'sounds/hit.wav' } })
  })

  it('goes back from the choice page with the words still there', async () => {
    await open()
    type(search(), 'audio')
    await enter(search())
    act(() => button('Back').click())
    await settle()
    expect(search().value).toBe('audio')
    expect(document.activeElement).toBe(search())
  })

  it('keeps a failure in the popup, with the engine text behind Details', async () => {
    const run: Run = async () => ({ ok: false, message: 'It did not work.', detail: 'L9 engine text', restored: true })
    const { onAdded } = await open({ run })
    type(search(), 'solid')
    await enter(search())
    expect(find('[role="alert"]').textContent).toBe('"Collider" could not be added to thing-1. Nothing was changed.Details')
    act(() => button('Details').click())
    expect(find('[role="alert"]').textContent).toContain('L9 engine text')
    expect(onAdded).not.toHaveBeenCalled()
    expect(popup()).not.toBeNull()
  })

  it('adds to the object that lacks it, and leaves out what all have', async () => {
    const { run } = await open({}, [
      object(1, { Transform: {}, Collider: {} }),
      object(2, { Transform: {} }),
    ])
    expect(document.querySelector('[role="option"][id$="-Transform"]')).toBeNull()
    type(search(), 'solid')
    await enter(search())
    expect(planned(run)).toMatchObject([{ entity: id(2), component: 'Collider' }])
  })

  it('greys what cannot be added, with the reason, and does not run it', async () => {
    const { run } = await open({}, [object(1, { Transform: {}, CharacterMotor: {} })])
    type(search(), 'solid')
    const row = find('[role="option"]')
    expect(row.getAttribute('aria-disabled')).toBe('true')
    expect(row.textContent).toContain('remove one first')
    await enter(search())
    expect(run).not.toHaveBeenCalled()
  })

  const option = (name: string) => find(`[role="option"][id$="-${name}"]`)
  const selected = () => find('[role="option"][aria-selected="true"]').id
  const click = async (element: HTMLElement) => {
    act(() => element.click())
    await settle()
  }
  const reloading = () => {
    let load = 0
    return async () => context([object(1, { Transform: {} })], { load: String(++load) }, { schemas })
  }
  const pressOutside = async () => {
    for (const name of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) {
      const Kind = name.startsWith('pointer') ? PointerEvent : MouseEvent
      act(() => void document.body.dispatchEvent(new Kind(name, { bubbles: true, button: 0 })))
    }
    await settle()
  }

  it('refuses when the scene was loaded again after the objects were chosen', async () => {
    const { run } = await open({ context: reloading() })
    type(search(), 'solid')
    await enter(search())
    expect(run).not.toHaveBeenCalled()
    expect(find('[role="alert"]').textContent).toContain('loaded again')
  })

  it('stays open under a press outside while an object is being picked', async () => {
    await open()
    const request = { owner: 'x', label: 'Tip', needs: [], several: false, judge: async () => null, take: () => {} }
    act(() => eyedropperStore.getState().arm(request))
    await pressOutside()
    expect(popup()).not.toBeNull()
    key(search(), 'Escape')
    await settle()
    expect(eyedropperStore.getState().request).toBeNull()
    expect(popup()).not.toBeNull()
    await pressOutside()
    expect(popup()).toBeNull()
  })

  it('takes no notice of a held key', async () => {
    const { run, trigger } = await open()
    const held = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true })
    act(() => void search().dispatchEvent(held))
    await settle()
    expect(run).not.toHaveBeenCalled()
    const again = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true })
    act(() => void trigger.dispatchEvent(again))
    expect(again.defaultPrevented).toBe(true)
    await click(option('AudioEmitter'))
    const onBack = new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true, cancelable: true })
    act(() => void button('Back').dispatchEvent(onBack))
    expect(onBack.defaultPrevented).toBe(true)
  })

  it('closes for good when the selection empties', async () => {
    const onOpenChange = vi.fn()
    const { change } = await open({ onOpenChange })
    onOpenChange.mockClear()
    await change({ onOpenChange, targets: [] })
    expect(onOpenChange).toHaveBeenCalledWith(false)
    await change({ onOpenChange })
    expect(popup()).toBeNull()
  })

  it('says a failure in a toast when the popup is gone', async () => {
    let finish!: () => void
    const run: Run = () =>
      new Promise((resolve) => {
        finish = () => resolve({ ok: false, message: 'no', detail: '', restored: true })
      })
    const { change } = await open({ run })
    type(search(), 'solid')
    await enter(search())
    await change({ run, targets: [] })
    await act(async () => finish())
    expect(showToast).toHaveBeenCalledWith(expect.objectContaining({ error: true }))
  })

  it('greys everything, with the reason, while nothing may be added', async () => {
    const { run, change } = await open()
    await change({ run, disabledReason: 'Stop Play first.' })
    expect(option('Collider').textContent).toContain('Stop Play first.')
    await enter(search())
    expect(run).not.toHaveBeenCalled()
  })

  it('takes the letters typed before the scene is read', async () => {
    let read!: () => void
    const ready = new Promise<void>((done) => (read = done))
    const { run } = await open({
      context: async () => {
        await ready
        return context([object(1, { Transform: {} })], {}, { schemas })
      },
    })
    type(search(), 'solid')
    await act(async () => read())
    await enter(search())
    expect(planned(run)).toMatchObject([{ component: 'Collider' }])
  })

  it('says when a selected object is gone', async () => {
    await open({ targets: [id(9)] })
    expect(popup()!.textContent).toContain('no longer in the scene')
  })

  it('moves with the arrows and the pointer, and Enter takes that row', async () => {
    const { run } = await open()
    const first = selected()
    key(search(), 'ArrowDown')
    expect(selected()).not.toBe(first)
    act(() => void option('Collider').dispatchEvent(new PointerEvent('pointermove', { bubbles: true })))
    await enter(search())
    expect(planned(run)).toMatchObject([{ component: 'Collider' }])
  })

  it('opens from outside, with what comes along named, and notes in a toast', async () => {
    const run: Run = async () => ({ ...done, ok: true, notes: ['Also added something.'] })
    const { change } = await open({ run, open: false })
    expect(popup()).toBeNull()
    await change({ run, open: true })
    type(search(), 'walk to')
    expect(popup()!.textContent).toContain('Also adds: ')
    await enter(search())
    expect(showToast).toHaveBeenCalledWith({ message: 'Also added something.' })
  })

  it('gives the focus back to where a command opened it from', async () => {
    const elsewhere = document.body.appendChild(document.createElement('button'))
    const { change } = await open({ open: false })
    act(() => elsewhere.focus())
    await change({ open: true })
    expect(document.activeElement).toBe(search())
    key(search(), 'Escape')
    await change({ open: false })
    expect(document.activeElement).toBe(elsewhere)
    elsewhere.remove()
  })

  it('follows the selection while open', async () => {
    const both = [object(1, { Transform: {} }), object(2, { Transform: {}, Collider: {} })]
    const { change } = await open({ targets: [id(1)], context: async () => context(both, {}, { schemas }) })
    expect(option('Collider')).toBeTruthy()
    await change({ targets: [id(2)], context: async () => context(both, {}, { schemas }) })
    expect(document.querySelector('[role="option"][id$="-Collider"]')).toBeNull()
  })

  it('says when the scene cannot be read', async () => {
    await open({ context: async () => Promise.reject(new Error('gone')) })
    expect(find('[role="alert"]').textContent).toContain('could not be read')
  })

  it('adds with Enter from a typed choice', async () => {
    const { run } = await open()
    await click(option('SurfaceTag'))
    const input = find<HTMLInputElement>('[role="dialog"] input')
    type(input, 'ice')
    await enter(input)
    expect(planned(run).at(-1)).toMatchObject({ component: 'SurfaceTag', value: { surface: 'ice' } })
  })
})
