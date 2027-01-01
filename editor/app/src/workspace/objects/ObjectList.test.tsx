// @vitest-environment jsdom
import { act, memo, type ReactNode } from 'react'
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ProtocolClient } from '../../protocol/client'
import { createFakeEngine } from '../dev/fakeEngine.ts'
import { courtyard, type SampleEntity } from '../dev/sampleScene.ts'
import { runCommand } from '../commands/dispatch.ts'
import { OBJECT_COMMANDS } from '../commands/object.ts'
import { installServices, type EditorServices } from '../services.ts'
import { editLock } from '../store/editLock.ts'
import { projectStore } from '../store/project.ts'
import { sceneStore } from '../store/scene.ts'
import { selectionStore } from '../store/selection.ts'
import { sessionStore } from '../store/session.ts'
import { find, key, mount, pointer, settle, type } from '../ui/testDom.ts'
import { listStore } from './listState.ts'
import { ObjectList } from './ObjectList.tsx'
import { objectsStore, refreshObjects, useObjectsPoll } from './objectsStore.ts'
import type { ObjectRowProps } from './ObjectRow.tsx'

const renders = vi.hoisted(() => [] as string[])

// The row as it is, counting how often each one renders.
vi.mock('./ObjectRow.tsx', async (original) => {
  const actual = await original<typeof import('./ObjectRow.tsx')>()
  const inner = (actual.ObjectRow as unknown as { type: (p: ObjectRowProps) => ReactNode }).type
  return {
    ...actual,
    ObjectRow: memo((props: ObjectRowProps) => {
      renders.push(props.name)
      return inner(props)
    }),
  }
})

// jsdom has no layout: every element gets a 600 px viewport.
const size = { offsetHeight: 600, offsetWidth: 240, clientHeight: 600 }
const previous = new Map<string, PropertyDescriptor | undefined>()
beforeAll(() => {
  for (const [name, value] of Object.entries(size)) {
    previous.set(name, Object.getOwnPropertyDescriptor(HTMLElement.prototype, name))
    Object.defineProperty(HTMLElement.prototype, name, { configurable: true, get: () => value })
  }
})
afterAll(() => {
  for (const [name, descriptor] of previous) {
    if (descriptor) Object.defineProperty(HTMLElement.prototype, name, descriptor)
    else delete (HTMLElement.prototype as unknown as Record<string, unknown>)[name]
  }
})

/** The list beside the poll the window mounts. */
function Polled() {
  useObjectsPoll()
  return <ObjectList />
}

const renameCommand = OBJECT_COMMANDS.find((c) => c.id === 'object.rename')!
const destroy = (entity: { index: number; generation: number }) =>
  ({ method: 'entity.destroy', params: { entity } }) as const

let view: ReturnType<typeof mount>
let engine: ReturnType<typeof createFakeEngine>
let restore: () => void
const record = vi.fn()
let project = 0

beforeEach(async () => {
  engine = createFakeEngine(courtyard())
  restore = installServices({ record, report: vi.fn() } as unknown as EditorServices)
  // A project of its own, so that no test starts with another's folds.
  void projectStore.getState().commit(`C:/test-${++project}`)
  sessionStore.getState().set({ client: engine as unknown as ProtocolClient })
  sessionStore.getState().setMode('edit')
  sceneStore.setState((s) => ({ work: { ...s.work, savePath: 'scenes/a.yaml' } }))
  selectionStore.getState().clear()
  view = mount(<Polled />)
  await act(() => refreshObjects())
  await settle()
})

afterEach(() => {
  view.unmount()
  sessionStore.getState().set({ client: null })
  restore()
  record.mockReset()
})

const tree = () => find('[role="tree"]')
const rows = () => [...document.querySelectorAll<HTMLElement>('[role="treeitem"]')]
const named = (name: string) => {
  const found = rows().find((r) => r.textContent === name)
  if (found === undefined) throw new Error(`no row "${name}"`)
  return found
}
const active = () =>
  document.getElementById(tree().getAttribute('aria-activedescendant') ?? '')?.textContent
const selected = () =>
  rows()
    .filter((r) => r.getAttribute('aria-selected') === 'true')
    .map((r) => r.textContent)
const press = async (name: string, mods: KeyboardEventInit = {}) => {
  act(() => {
    tree().dispatchEvent(
      new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...mods }),
    )
  })
  await settle()
}
const click = (target: Element, mods: MouseEventInit = {}) =>
  act(() => {
    target.dispatchEvent(new MouseEvent('click', { bubbles: true, ...mods }))
  })
const foot = () => find('footer').textContent

describe('ObjectList', () => {
  it('renders two rows when the selection moves from one object to another', async () => {
    click(named('anvil'))
    await settle()
    renders.length = 0
    click(named('hammer'))
    await settle()
    expect([...new Set(renders)].sort()).toEqual(['anvil', 'hammer'])
    expect(renders.length).toBeLessThanOrEqual(4)
  })

  it('renders no row for a poll that found nothing new', async () => {
    renders.length = 0
    await act(() => refreshObjects())
    const first = objectsStore.getState().frame!
    await act(() => refreshObjects())
    await settle()
    expect(objectsStore.getState().frame).toBeGreaterThan(first)
    expect(renders).toEqual([])
  })

  it('selects with Ctrl and Shift and says how many', async () => {
    const total = foot()
    expect(total).toMatch(/^\d+ objects$/)
    click(named('anvil'))
    click(named('crate-1'), { shiftKey: true })
    expect(selected()).toEqual(['anvil', 'hammer', 'crate-1'])
    expect(foot()).toBe('3 selected')
    click(named('hammer'), { ctrlKey: true })
    expect(selected()).toEqual(['anvil', 'crate-1'])
  })

  it('is used whole by keyboard', async () => {
    act(() => tree().focus())
    await press('Home')
    expect(active()).toBe('Characters')
    expect(selected()).toEqual(['Characters'])
    await press('ArrowLeft')
    expect(named('Characters').getAttribute('aria-expanded')).toBe('false')
    await press('ArrowRight')
    await press('ArrowRight')
    expect(selected()).toEqual(['guard'])
    await press('ArrowDown', { shiftKey: true })
    expect(selected()).toEqual(['guard', 'smith'])
    await press('ArrowDown', { ctrlKey: true })
    expect(selected()).toEqual(['guard', 'smith'])
    await press(' ', { ctrlKey: true })
    expect(selected()).toEqual(['guard', 'smith', 'Forge'])
    await press('a')
    expect(active()).toBe('anvil')
    await press('End')
    expect(active()).toBe('camera')
    await press('ArrowUp')
    await press('Enter')
    expect(selected()).toEqual(['sun'])
  })

  it('leaves the tool keys to the window', async () => {
    click(named('anvil'))
    await press('g')
    await press('f')
    expect(active()).toBe('anvil')
  })

  const rename = async (name: string) => {
    click(named(name))
    await act(async () => {
      named(name).dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))
    })
    await settle()
    return find<HTMLInputElement>('input[aria-label="Name"]')
  }
  const nameOf = (before: string) => engine.entities().find((e) => e.components.Name === before)

  it('renames in place: Enter keeps', async () => {
    const input = await rename('anvil')
    expect(document.activeElement).toBe(input)
    type(input, 'big anvil')
    key(input, 'Enter')
    await settle()
    expect(nameOf('big anvil')).toBeDefined()
    expect(named('big anvil')).toBeDefined()
    expect(record).toHaveBeenCalledTimes(1)
    expect(document.activeElement).toBe(tree())
  })

  it('renames in place: Escape leaves', async () => {
    const input = await rename('anvil')
    type(input, 'big anvil')
    key(input, 'Escape')
    await settle()
    expect(nameOf('anvil')).toBeDefined()
    expect(record).not.toHaveBeenCalled()
    expect(document.querySelector('input[aria-label="Name"]')).toBeNull()
  })

  it('renames in place: leaving the field keeps', async () => {
    const input = await rename('anvil')
    type(input, 'big anvil')
    act(() => input.blur())
    await settle()
    expect(nameOf('big anvil')).toBeDefined()
    expect(record).toHaveBeenCalledTimes(1)
  })

  it('finds by name, and says when nothing matches', async () => {
    const search = find<HTMLInputElement>('input[aria-label="Find an object"]')
    type(search, 'lantern-2')
    expect(rows().map((r) => r.textContent)).toEqual(['Props', 'lantern-2'])
    type(search, 'zzz')
    expect(rows()).toEqual([])
    expect(tree().textContent).toBe('No object matches.')
    type(search, '')
    expect(rows().length).toBeGreaterThan(10)
  })

  it('unfolds and shows a selection made elsewhere', async () => {
    act(() => tree().focus())
    await press('Home')
    await press('ArrowLeft')
    expect(rows().map((r) => r.textContent)).not.toContain('smith')
    const smith = engine.entities().find((e) => e.components.Name === 'smith')!
    act(() => selectionStore.getState().select([smith.id]))
    await settle()
    expect(selected()).toEqual(['smith'])
  })
})

/** The courtyard as a load gives it: every id new. */
const reloaded = (): SampleEntity[] =>
  courtyard().map(({ id, components }) => {
    const parent = components.Parent as { index: number } | undefined
    return {
      id: { index: id.index + 500, generation: 0 },
      components: {
        ...components,
        ...(parent && { Parent: { index: parent.index + 500, generation: 0 } }),
      },
    }
  })

const replaceWorld = (savePath: string) =>
  act(() =>
    sceneStore.setState((s) => ({ epoch: s.epoch + 1, work: { ...s.work, savePath } })),
  )

const load = async (savePath: string, entities: SampleEntity[]) => {
  engine = createFakeEngine(entities)
  replaceWorld(savePath)
  await act(async () => sessionStore.getState().set({ client: engine as unknown as ProtocolClient }))
  await act(() => refreshObjects())
  await settle()
}

const isOpen = (name: string) => named(name).getAttribute('aria-expanded') === 'true'
const foldRow = (name: string) => click(named(name).querySelector('[data-fold]')!)

describe('folds across worlds', () => {
  it('keeps each scene its own, whatever the ids', async () => {
    foldRow('Forge')
    await load('scenes/b.yaml', courtyard())
    expect(isOpen('Forge')).toBe(true)
    expect(isOpen('Paving')).toBe(false)
    foldRow('Props')
    await load('scenes/a.yaml', reloaded())
    expect(isOpen('Forge')).toBe(false)
    expect(isOpen('Props')).toBe(true)
    await load('scenes/b.yaml', reloaded())
    expect(isOpen('Forge')).toBe(true)
    expect(isOpen('Props')).toBe(false)
  })

  it('waits for the rows of the new world, then drops the search', async () => {
    foldRow('Forge')
    type(find<HTMLInputElement>('input[aria-label="Find an object"]'), 'anvil')
    replaceWorld('scenes/b.yaml')
    // The old world's rows are dropped until the new one answers.
    expect(rows()).toEqual([])
    await act(() => refreshObjects())
    await settle()
    expect(isOpen('Forge')).toBe(true)
    await load('scenes/a.yaml', reloaded())
    expect(isOpen('Forge')).toBe(false)
  })

  it('keeps what is on screen when the scene is saved under another name', async () => {
    foldRow('Forge')
    await act(async () =>
      sceneStore.setState((s) => ({ work: { ...s.work, savePath: 'scenes/copy.yaml' } })),
    )
    expect(isOpen('Forge')).toBe(false)
    await load('scenes/copy.yaml', reloaded())
    expect(isOpen('Forge')).toBe(false)
  })
})

describe('dragging', () => {
  const HEIGHT = 26
  let box: ReturnType<typeof vi.spyOn>
  beforeEach(() => {
    box = vi
      .spyOn(HTMLElement.prototype, 'getBoundingClientRect')
      .mockReturnValue(new DOMRect(0, 0, 240, 600))
  })
  afterEach(() => box.mockRestore())

  const at = (name: string) => rows().indexOf(named(name)) * HEIGHT + HEIGHT / 2
  const sent = () => {
    const call = vi.spyOn(engine, 'call')
    return () => call.mock.calls.filter(([c]) => c.method === 'entity.reparent').length
  }
  const grab = (name: string) => pointer(named(name), 'pointerdown', 100, at(name))
  const over = (name: string) => pointer(window, 'pointermove', 100, at(name))
  const release = async () => {
    pointer(window, 'pointerup')
    await settle()
  }

  it('changes the parent once on a release, and the click after it selects nothing', async () => {
    const reparents = sent()
    click(named('crate-1'))
    grab('anvil')
    over('Forge')
    expect(named('Forge').dataset.drop).toBe('on')
    await release()
    click(named('anvil'))
    expect(reparents()).toBe(1)
    expect(record).toHaveBeenCalledTimes(1)
    // The operation keeps its subject selected; the click added nothing of its own.
    expect(selected()).toEqual(['anvil'])
  })

  it('sends nothing on Escape and keeps the selection', async () => {
    const reparents = sent()
    click(named('crate-1'))
    grab('anvil')
    over('Forge')
    key(window, 'Escape')
    // The click of a release comes in the same task as it.
    pointer(window, 'pointerup')
    click(named('anvil'))
    await settle()
    expect(reparents()).toBe(0)
    expect(selected()).toEqual(['crate-1'])
  })

  it('leaves the fold arrows working after a drag, ended by Escape too', async () => {
    grab('anvil')
    over('Forge')
    key(window, 'Escape')
    await release()
    const was = isOpen('Forge')
    foldRow('Forge')
    expect(isOpen('Forge')).toBe(!was)
  })

  it('ends at a scene change', async () => {
    const reparents = sent()
    grab('anvil')
    over('Forge')
    act(() => sceneStore.setState((s) => ({ epoch: s.epoch + 1 })))
    expect(document.querySelector('[data-drop]')).toBeNull()
    await release()
    expect(reparents()).toBe(0)
  })

  it('sends nothing when Play starts during it', async () => {
    const reparents = sent()
    grab('anvil')
    over('Forge')
    act(() => sessionStore.getState().setMode('play'))
    expect(document.querySelector('[data-drop]')).toBeNull()
    await release()
    expect(reparents()).toBe(0)
  })

  it('unfolds a folded row it rests on', async () => {
    foldRow('Forge')
    // A fake clock: under load a real wait runs past the delay it is meant to fall short of.
    vi.useFakeTimers()
    try {
      grab('anvil')
      over('Forge')
      await act(async () => void (await vi.advanceTimersByTimeAsync(599)))
      expect(isOpen('Forge')).toBe(false)
      await act(async () => void (await vi.advanceTimersByTimeAsync(1)))
      expect(isOpen('Forge')).toBe(true)
      key(window, 'Escape')
    } finally {
      vi.useRealTimers()
    }
  })
})

describe('a name being typed', () => {
  const input = () => document.querySelector<HTMLInputElement>('input[aria-label="Name"]')
  const idOf = (name: string) => engine.entities().find((e) => e.components.Name === name)!.id
  const startRename = async () => {
    await act(async () => void (await runCommand(renameCommand)))
    await settle()
  }

  it('unfolds the parents of its row first', async () => {
    act(() => selectionStore.getState().select([idOf('anvil')]))
    await settle()
    foldRow('Props')
    await startRename()
    expect(input()).not.toBeNull()
    expect(isOpen('Props')).toBe(true)
  })

  it('is given up when its row cannot be shown', async () => {
    click(named('anvil'))
    await startRename()
    await act(async () => void (await engine.call(destroy(idOf('anvil')))))
    await act(() => refreshObjects())
    await settle()
    expect(listStore.getState().renaming).toBeNull()
  })

  it('goes to the object it started on, whatever is selected meanwhile', async () => {
    click(named('anvil'))
    await startRename()
    type(input()!, 'big anvil')
    act(() => selectionStore.getState().select([idOf('hammer')]))
    await settle()
    key(input()!, 'Enter')
    await settle()
    expect(engine.entities().some((e) => e.components.Name === 'big anvil')).toBe(true)
  })
})

describe('the context menu', () => {
  it('follows the state while it is open', async () => {
    click(named('anvil'))
    let done = () => {}
    const held = editLock.run(() => new Promise<void>((resolve) => (done = resolve)))
    act(() => {
      named('anvil').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, button: 2 }))
    })
    await settle()
    const item = () =>
      [...document.querySelectorAll('[role="menuitem"]')].find((i) =>
        i.textContent?.startsWith('Duplicate'),
      )!
    expect(item().getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      done()
      await held
    })
    expect(item().getAttribute('aria-disabled')).not.toBe('true')
  })
})
