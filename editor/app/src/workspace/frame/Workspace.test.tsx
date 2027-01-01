// @vitest-environment jsdom
import { act } from 'react'
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest'
import { COMMANDS } from '../commands/commands.ts'
import { DEMO_KINDS } from '../dev/demoDocuments.tsx'
import { createFakeEngine } from '../dev/fakeEngine.ts'
import { createFakeServices, openSampleProject, PROJECT_DIR } from '../dev/fakeServices.ts'
import { SAMPLE_ASSETS } from '../dev/sampleAssets.ts'
import { courtyard } from '../dev/sampleScene.ts'
import type { DocumentKind } from '../documents/contract.ts'
import { DOCUMENT_KINDS } from '../documents/kinds.ts'
import type { PanelDef } from '../panels/contract.ts'
import { objectsStore, refreshObjects } from '../objects/objectsStore.ts'
import { installServices } from '../services.ts'
import { getAppState } from '../store/appState.ts'
import { documentsStore } from '../store/documents.ts'
import { panelsStore } from '../store/panels.ts'
import { projectStore } from '../store/project.ts'
import { sceneStore } from '../store/scene.ts'
import { selectionStore } from '../store/selection.ts'
import { sessionStore } from '../store/session.ts'
import { find, key, mount, pointer, settle, type } from '../ui/testDom.ts'
import { installWindowServices, windowServices } from '../windowServices.ts'
import { connectDialogStore } from './connectDialog.ts'
import { tabOrderStore } from './tabOrder.ts'
import { Workspace } from './Workspace.tsx'

const engine = createFakeEngine(courtyard(), async () => ({}))
const asked: string[] = []
let answer = 'cancel'

// A document that always holds unsaved work, so that closing it asks.
const UNSAVED: DocumentKind = {
  id: 'unsaved',
  label: 'Note',
  icon: 'code',
  opens: { kinds: ['texture', 'sound', 'patrol'], priority: 1 },
  load: async () => ({
    createModel: (_, host) => {
      host.setUnsaved(true, () => {})
      return { dispose: () => {} }
    },
    Main: () => <p>Note</p>,
  }),
}

let renders = 0
const counted: PanelDef = {
  id: 'counted',
  title: 'Counted',
  icon: 'clock',
  load: async () => ({
    default: () => {
      renders += 1
      return <p>Counted</p>
    },
  }),
}
const broken: PanelDef = {
  id: 'broken',
  title: 'Broken',
  icon: 'bot',
  load: async () => ({
    default: () => {
      throw new Error('broken on purpose')
    },
  }),
}

const Box = () => null
const hosted = { Start: () => <p>Start screen</p>, Build: Box, RebuildHint: Box }

let view: ReturnType<typeof mount>
const undo: (() => void)[] = []

const open = async (name: string) => {
  await act(async () => {
    await documentsStore.getState().openAsset(SAMPLE_ASSETS.find((a) => a.name === name)!)
  })
}
const titles = () => [...document.querySelectorAll('[role="tab"][data-tab]')].map((t) => t.textContent)
const tab = (title: string) =>
  [...document.querySelectorAll<HTMLElement>('[data-tab]')].find((t) => t.textContent === title)!
const button = (label: string) => find<HTMLButtonElement>(`button[aria-label="${label}"]`)
const click = async (element: Element) => {
  act(() => (element as HTMLElement).click())
  await settle()
}

beforeAll(() => {
  ;(DOCUMENT_KINDS as DocumentKind[]).push(...DEMO_KINDS, UNSAVED)
  const services = createFakeServices(engine, async (request) => {
    asked.push(request.title)
    return answer
  })
  undo.push(installServices(services.editor), installWindowServices(services.window))
})
afterAll(() => {
  undo.forEach((put) => put())
  ;(DOCUMENT_KINDS as DocumentKind[]).length = 0
})

beforeEach(async () => {
  Object.assign(window, { innerWidth: 1600, innerHeight: 900 })
  localStorage.clear()
  asked.length = 0
  answer = 'cancel'
  openSampleProject(engine, PROJECT_DIR)
  view = mount(<Workspace hosted={hosted} panels={[counted, broken]} />)
  await open('courtyard')
  await open('ship')
  await open('guard')
})
afterEach(async () => {
  view.unmount()
  await documentsStore.getState().closeAll()
  tabOrderStore.setState({ order: [] })
  panelsStore.getState().open('')
})

describe('Workspace', () => {
  it('hides and shows each side by its key and by its button', async () => {
    const sides = [
      ['left', '[', 'Left panel', () => document.querySelector('aside[aria-label="Left panel"]')],
      ['right', ']', 'Right panel', () => document.querySelector('aside[aria-label="Right panel"]')],
      ['bottom', '`', 'Bottom panel', () => document.querySelector('[aria-label="Resize the bottom panel"]')],
    ] as const
    for (const [side, shortcut, label, part] of sides) {
      expect(part(), side).not.toBeNull()
      key(document.body, shortcut)
      await settle()
      expect(part(), side).toBeNull()
      await click(button(label))
      expect(part(), side).not.toBeNull()
    }
  })

  it('asks before it closes unsaved work, and Cancel keeps the tab', async () => {
    await open('brick-wall')
    await click(button('Close brick-wall'))
    expect(asked).toEqual(['Save changes to brick-wall?'])
    expect(titles()).toContain('brick-wall')
    answer = 'discard'
    await click(button('Close brick-wall'))
    expect(titles()).not.toContain('brick-wall')
  })

  it('stops Close others at a Cancel', async () => {
    await open('brick-wall')
    await open('footstep')
    await open('yard-loop')
    act(() => {
      tab('ship').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }))
    })
    await settle()
    const item = [...document.querySelectorAll('[role="menuitem"]')].find(
      (i) => i.textContent === 'Close others',
    )!
    await click(item)
    await settle()
    // guard closes, the first unsaved tab asks, and nothing after it is touched.
    expect(titles()).toEqual(['courtyard', 'ship', 'brick-wall', 'footstep', 'yard-loop'])
    expect(asked).toEqual(['Save changes to brick-wall?'])
  })

  it('reorders by dragging, and Escape puts the tab back', () => {
    const boxes = () =>
      document.querySelectorAll<HTMLElement>('[data-tab]').forEach((element) => {
        element.getBoundingClientRect = () => {
          const at = [...element.parentElement!.children].indexOf(element)
          return { left: at * 100, width: 100 } as DOMRect
        }
      })
    boxes()
    pointer(tab('guard'), 'pointerdown', 250)
    pointer(window, 'pointermove', 252)
    expect(titles()).toEqual(['courtyard', 'ship', 'guard'])
    pointer(window, 'pointermove', 20)
    expect(titles()).toEqual(['guard', 'courtyard', 'ship'])
    key(window, 'Escape')
    expect(titles()).toEqual(['courtyard', 'ship', 'guard'])
    boxes()
    pointer(tab('guard'), 'pointerdown', 250)
    pointer(window, 'pointermove', 120)
    pointer(window, 'pointerup', 120)
    expect(titles()).toEqual(['courtyard', 'guard', 'ship'])
  })

  it('stays usable when a part throws', async () => {
    const quiet = console.error
    console.error = () => {}
    try {
      await click([...document.querySelectorAll('button')].find((b) => b.textContent === 'Broken')!)
      await settle()
    } finally {
      console.error = quiet
    }
    expect(document.body.textContent).toContain('Broken stopped working')
    await click(tab('ship'))
    expect(documentsStore.getState().activeId).toContain('ship')
  })

  it('renders no part while a splitter is dragged', async () => {
    await settle()
    const grid = find('[aria-label="Resize the left panel"]').closest<HTMLElement>('[style]')!
    const before = renders
    const bar = find('[aria-label="Resize the left panel"]')
    pointer(bar, 'pointerdown', 248)
    pointer(window, 'pointermove', 300)
    expect(grid.style.getPropertyValue('--left')).toBe('300px')
    expect(renders).toBe(before)
    expect(panelsStore.getState().leftWidth).toBe(248)
    pointer(window, 'pointerup', 300)
    expect(panelsStore.getState().leftWidth).toBe(300)
  })

  it('gives every button that cannot be pressed a reason', async () => {
    const check = () => {
      for (const element of document.querySelectorAll('button')) {
        const off = element.disabled || element.getAttribute('aria-disabled') === 'true'
        if (off) expect(element.getAttribute('aria-description'), element.outerHTML).toBeTruthy()
      }
    }
    check()
    await act(async () => sessionStore.getState().set({ playBusy: true }))
    check()
    await act(async () => sessionStore.getState().set({ playBusy: false }))
  })

  it('shows the start screen without a project', async () => {
    await act(async () => {
      await documentsStore.getState().closeAll()
      projectStore.setState({ storedDir: '', info: null })
    })
    expect(document.body.textContent).toContain('Start screen')
    expect(document.querySelector('[role="tablist"]')).toBeNull()
  })
})

describe('Play without a connection', () => {
  it('shows neither the amber accent nor Stop', async () => {
    await act(async () => {
      sessionStore.getState().setMode('play')
      sessionStore.getState().set({ client: null, connection: 'idle' })
    })
    expect(document.documentElement.dataset.mode).toBeUndefined()
    const labels = [...document.querySelectorAll('button')].map((b) => b.textContent)
    expect(labels).toContain('Play')
    expect(labels).not.toContain('Stop')
    expect(COMMANDS.find((c) => c.id === 'edit.undo')!.reason!(getAppState())).not.toContain('Play')
  })
})

describe('the objects of the scene', () => {
  it('are read also while the list is not there', async () => {
    await act(async () => panelsStore.getState().toggle('left'))
    await act(async () => void (await refreshObjects()))
    expect(objectsStore.getState().rows).toHaveLength(engine.entities().length)
    const made = await engine.call({ method: 'entity.spawn', params: { name: 'late', components: {} } })
    expect(made).toBeDefined()
    await act(() => refreshObjects())
    expect(objectsStore.getState().rows.some((r) => r.name === 'late')).toBe(true)
  })

  it('are dropped at a scene change', async () => {
    await act(() => refreshObjects())
    act(() => sceneStore.setState((s) => ({ epoch: s.epoch + 1 })))
    expect(objectsStore.getState().rows).toEqual([])
  })

  it('are left alone by Delete in another part', async () => {
    await open('courtyard')
    await act(() => refreshObjects())
    const anvil = engine.entities().find((e) => e.components.Name === 'anvil')!
    act(() => selectionStore.getState().select([anvil.id]))
    const before = engine.entities().length
    const elsewhere = button('Bottom panel')
    act(() => elsewhere.focus())
    key(elsewhere, 'Delete')
    await settle()
    expect(engine.entities()).toHaveLength(before)
    act(() => elsewhere.blur())
    key(document.body, 'Delete')
    await settle()
    expect(engine.entities().length).toBeLessThan(before)
  })
})

describe('connecting to another engine', () => {
  it('asks about unsaved work, and Cancel stays', async () => {
    const before = sessionStore.getState().url
    act(() => sceneStore.getState().dispatch({ type: 'edit' }))
    act(() => connectDialogStore.setState({ open: true }))
    await settle()
    type(find<HTMLInputElement>('[role="dialog"] input'), 'ws://127.0.0.1:1')
    await click(
      [...document.querySelectorAll('button')].find((b) => b.textContent === 'Connect')!,
    )
    expect(asked).toEqual(['Leave without saving?'])
    expect(sessionStore.getState().url).toBe(before)
  })
})

describe('the File menu', () => {
  it('says why the scenes are missing and asks again', async () => {
    let calls = 0
    const services = windowServices()
    const put = installWindowServices({
      ...services,
      listScenes: async () => {
        if (++calls === 1) throw new Error('The folder could not be read.')
        return services.listScenes()
      },
    })
    const item = (label: string) =>
      [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((i) =>
        i.textContent?.startsWith(label),
      )!
    const openScenes = async () => {
      await click([...document.querySelectorAll('button')].find((b) => b.textContent === 'File')!)
      act(() => item('Open scene').focus())
      key(item('Open scene'), 'ArrowRight')
      await settle()
    }
    await openScenes()
    expect(document.body.textContent).toContain('The folder could not be read.')
    await click(item('Try again'))
    expect(calls).toBe(2)
    await openScenes()
    expect(document.body.textContent).toContain('gatehouse')
    put()
  })
})
