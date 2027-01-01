// @vitest-environment jsdom
import { act, createRef, useState } from 'react'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import type { EntityId } from '../store/types.ts'
import { find, key, mount, settle, type } from '../ui/testDom.ts'
import { eyedropperStore } from './eyedropper.ts'
import { createFakeObjects, fakeObject, SAMPLE_OBJECTS } from './fakeObjects.ts'
import type { ObjectSource } from './objects.ts'
import { ObjectPicker, type ObjectPickerHandle } from './ObjectPicker.tsx'
import { fakeLayout } from './testLayout.ts'

fakeLayout()

const id = (index: number): EntityId => ({ index, generation: 0 })
const source = createFakeObjects()

let view: ReturnType<typeof mount>
let commits: unknown[]

function One({ initial, needs }: { initial: EntityId | null; needs?: string[] }) {
  const [value, setValue] = useState(initial)
  return (
    <ObjectPicker
      objects={source}
      label="Target"
      needs={needs}
      value={value}
      mayBeEmpty
      onChange={(next) => {
        commits.push(next?.index ?? null)
        setValue(next)
      }}
    />
  )
}

function Many() {
  const [value, setValue] = useState<EntityId[]>([])
  return (
    <ObjectPicker
      objects={source}
      label="Targets"
      several
      value={value}
      onChange={(next) => {
        commits.push(next.map((entity) => entity.index))
        setValue(next)
      }}
    />
  )
}

const field = () => find('[aria-label^="Target"]')
const dropper = () => find('[aria-label^="Pick "]')
const row = (name: string) =>
  [...document.querySelectorAll<HTMLElement>('[role="option"]')].find((o) => o.textContent === name)!
const click = async (element: HTMLElement) => {
  act(() => element.click())
  await settle()
}
const show = async (node: React.ReactNode) => {
  view = mount(node)
  await settle()
}
const offer = async (index: number) => {
  await act(() => eyedropperStore.getState().offer(id(index)))
}

beforeEach(() => {
  commits = []
})
afterEach(() => view.unmount())

describe('ObjectPicker', () => {
  it('chooses from the list with two clicks', async () => {
    await show(<One initial={null} />)
    await click(field())
    await click(row('guard'))
    expect(commits).toEqual([1])
    expect(field().textContent).toBe('guard')
  })

  it('chooses with the eyedropper with two clicks', async () => {
    await show(<One initial={null} />)
    await click(dropper())
    expect(dropper().getAttribute('aria-pressed')).toBe('true')
    await offer(2)
    expect(commits).toEqual([2])
    expect(eyedropperStore.getState().request).toBeNull()
  })

  it('starts the eyedropper from outside', async () => {
    const handle = createRef<ObjectPickerHandle>()
    await show(
      <ObjectPicker ref={handle} objects={source} label="Target" value={null} onChange={() => {}} />,
    )
    act(() => handle.current!.arm())
    expect(eyedropperStore.getState().request?.label).toBe('Target')
  })

  it('opens from outside and gives focus back to the field', async () => {
    const open = (value: boolean) => (
      <ObjectPicker
        objects={source}
        label="Target"
        value={null}
        open={value}
        onChange={() => {}}
        onOpenChange={(next) => view.render(open(next))}
      />
    )
    await show(open(false))
    field().focus()
    view.render(open(true))
    await settle()
    const search = find<HTMLInputElement>('[data-object-popup] input')
    expect(document.activeElement).toBe(search)
    key(search, 'Escape')
    await settle()
    expect(document.querySelector('[data-object-popup]')).toBeNull()
    expect(document.activeElement).toBe(field())
  })

  it('disarms on a second click, on Escape and on unmount', async () => {
    await show(<One initial={null} />)
    await click(dropper())
    await click(dropper())
    expect(eyedropperStore.getState().request).toBeNull()
    await click(dropper())
    key(window, 'Escape')
    expect(eyedropperStore.getState().request).toBeNull()
    await click(dropper())
    view.render(null)
    expect(eyedropperStore.getState().request).toBeNull()
    expect(commits).toEqual([])
  })

  // A native button turns Enter into a click in a browser; jsdom does not, so the click stands in.
  it('arms from the focused button, and Escape brings the focus back to it', async () => {
    await show(<One initial={null} />)
    expect(dropper().tagName).toBe('BUTTON')
    dropper().focus()
    await click(document.activeElement as HTMLElement)
    expect(eyedropperStore.getState().request).not.toBeNull()
    dropper().blur()
    key(window, 'Escape')
    expect(eyedropperStore.getState().request).toBeNull()
    expect(document.activeElement).toBe(dropper())
  })

  it('names an object without a name by its number', async () => {
    await show(<One initial={id(8)} />)
    expect(field().textContent).toBe('Object 8')
  })

  it('says why a target does not fit and lists only those that do', async () => {
    await show(<One initial={null} needs={['Camera']} />)
    await click(dropper())
    await offer(1)
    expect(document.body.textContent).toContain('“guard” does not have a camera')
    expect(commits).toEqual([])
    await offer(3)
    expect(commits).toEqual([3])
    await click(field())
    expect(row('guard')).toBeUndefined()
    expect(row('main camera')).toBeTruthy()
  })

  it('searches, takes Enter, and changes nothing on Escape', async () => {
    await show(<One initial={id(1)} />)
    await click(field())
    let search = find<HTMLInputElement>('[data-object-popup] input')
    key(search, 'ArrowDown')
    key(search, 'Escape')
    await settle()
    expect(commits).toEqual([])
    await click(field())
    search = find<HTMLInputElement>('[data-object-popup] input')
    type(search, 'anv')
    key(search, 'Enter')
    await settle()
    expect(commits).toEqual([7])
  })

  it('shows a gone object and offers another', async () => {
    await show(<One initial={id(99)} />)
    expect(field().textContent).toBe('Missing object')
    await click([...document.querySelectorAll('button')].find((b) => b.textContent === 'Choose another')!)
    await click(row('smith'))
    expect(commits).toEqual([2])
  })

  const search = () => find<HTMLInputElement>('[data-object-popup] input')
  const press = async (...names: string[]) => {
    for (const name of names) key(search(), name)
    await settle()
  }
  const current = () => {
    const id = search().getAttribute('aria-activedescendant')
    return id ? document.getElementById(id)!.textContent : null
  }
  const list = () => find('[role="listbox"]')
  const picker = (
    props: {
      objects?: ObjectSource
      value?: EntityId | null
      mixed?: boolean
      disabledReason?: string
      open?: boolean
      onOpenChange?: (open: boolean) => void
      label?: string
      ref?: React.Ref<ObjectPickerHandle>
    } = {},
  ) => (
    <ObjectPicker
      objects={source}
      label="Target"
      value={null}
      mayBeEmpty
      onChange={(next) => commits.push(next?.index ?? null)}
      {...props}
    />
  )

  it('disarms when the list opens, and closes the list when it arms', async () => {
    const handle = createRef<ObjectPickerHandle>()
    await show(picker({ ref: handle }))
    await click(dropper())
    await click(field())
    expect(eyedropperStore.getState().request).toBeNull()
    act(() => handle.current!.arm())
    await settle()
    expect(document.querySelector('[data-object-popup]')).toBeNull()
    expect(eyedropperStore.getState().request).not.toBeNull()
  })

  it('disarms when written from a list a command holds open', async () => {
    const handle = createRef<ObjectPickerHandle>()
    await show(picker({ ref: handle, open: true }))
    act(() => handle.current!.arm())
    await click(row('smith'))
    expect(commits).toEqual([2])
    expect(eyedropperStore.getState().request).toBeNull()
  })

  it('moves with the arrow keys without choosing, then chooses with Enter', async () => {
    await show(picker())
    await click(field())
    act(() => list().focus())
    key(list(), 'ArrowDown')
    key(list(), 'ArrowDown')
    expect(commits).toEqual([])
    const name = current()
    expect(name).not.toBe('None')
    key(list(), 'Enter')
    await settle()
    expect(commits).toHaveLength(1)
    expect(document.querySelector('[data-object-popup]')).toBeNull()
  })

  it('keeps Enter on the same object when the list reloads', async () => {
    const objects = createFakeObjects()
    await show(picker({ objects, value: id(2) }))
    await click(field())
    act(() => objects.set([fakeObject(20, 'aaa'), ...SAMPLE_OBJECTS]))
    await settle()
    expect(current()).toBe('smith')
    act(() => objects.set(SAMPLE_OBJECTS.filter((object) => object.id.index !== 2)))
    await settle()
    expect(current()).toBeNull()
    await press('Enter')
    expect(commits).toEqual([])
  })

  it.each([
    ['a missing object', { value: id(99) }],
    ['several values', { mixed: true }],
  ])('writes nothing on Enter at opening with %s', async (_, props) => {
    await show(picker(props))
    await click(field())
    expect(current()).toBeNull()
    await press('Enter')
    expect(commits).toEqual([])
  })

  it('says when the values differ', async () => {
    await show(picker({ mixed: true }))
    expect(field().textContent).toBe('Several values')
  })

  it('takes no Enter while the objects are being read', async () => {
    const objects: ObjectSource = { list: () => new Promise(() => {}), watch: () => () => {} }
    await show(picker({ objects }))
    await click(field())
    expect(document.body.textContent).toContain('Reading the scene’s objects')
    await press('Enter')
    expect(commits).toEqual([])
  })

  it('says the objects cannot be read, and takes no Enter', async () => {
    const objects: ObjectSource = {
      list: () => Promise.reject(new Error('the engine stopped')),
      watch: () => () => {},
    }
    await show(picker({ objects }))
    await click(field())
    const popup = find('[data-object-popup]')
    expect(popup.textContent).toContain('The objects could not be read: the engine stopped')
    expect(popup.textContent).toContain('Try again')
    await press('Enter')
    expect(commits).toEqual([])
  })

  it('stays closed while disabled and after it is enabled', async () => {
    const opened: boolean[] = []
    const onOpenChange = (next: boolean) => void opened.push(next)
    await show(picker({ disabledReason: 'Stop the game first.', onOpenChange }))
    expect(field().getAttribute('aria-disabled')).toBe('true')
    expect(field().getAttribute('aria-description')).toBe('Stop the game first.')
    expect(dropper().getAttribute('aria-description')).toBe('Stop the game first.')
    await click(field())
    await click(dropper())
    expect(eyedropperStore.getState().request).toBeNull()
    expect(opened).toEqual([])
    view.render(picker({ onOpenChange }))
    await settle()
    expect(document.querySelector('[data-object-popup]')).toBeNull()
  })

  it('leaves only the last of two pickers armed', async () => {
    await show(
      <>
        {picker({ label: 'First' })}
        {picker({ label: 'Second' })}
      </>,
    )
    await click(find('[aria-label="Pick First in the view"]'))
    await click(find('[aria-label="Pick Second in the view"]'))
    const pressed = (label: string) =>
      find(`[aria-label="Pick ${label} in the view"]`).getAttribute('aria-pressed')
    expect([pressed('First'), pressed('Second')]).toEqual(['false', 'true'])
    await offer(2)
    expect(commits).toEqual([2])
  })

  it('keeps both of two quick picks when the value arrives late', async () => {
    const draw = (value: EntityId[]) => (
      <ObjectPicker
        objects={source}
        label="Targets"
        several
        value={value}
        onChange={(next) => commits.push(next.map((entity) => entity.index))}
      />
    )
    await show(draw([]))
    await click(field())
    await click(row('guard'))
    view.render(draw([]))
    await click(row('smith'))
    view.render(draw([id(1)]))
    await click(row('anvil'))
    expect(commits).toEqual([[1], [1, 2], [1, 2, 7]])
    // A value nobody here wrote replaces what was held.
    view.render(draw([id(6)]))
    await click(row('guard'))
    expect(commits.at(-1)).toEqual([6, 1])
  })

  it('collects several objects', async () => {
    await show(<Many />)
    await click(dropper())
    await offer(1)
    await offer(2)
    await offer(1)
    expect(commits).toEqual([[1], [1, 2]])
    await click(find('[aria-label="Remove guard"]'))
    expect(commits.at(-1)).toEqual([2])
  })
})
