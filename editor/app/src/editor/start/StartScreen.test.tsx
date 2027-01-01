// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { find, mount, type } from '../../workspace/ui/testDom.ts'
import type { BuildReadiness, FolderReport, RecentProject } from './host.ts'
import { StartScreen, type StartScreenProps } from './StartScreen.tsx'

const host = vi.hoisted(() => ({
  invoke: vi.fn(),
  pick: vi.fn(),
}))
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }))
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: host.pick }))

const project = (name: string): RecentProject => ({
  path: `D:\\Games\\${name}`,
  name,
  opened: null,
})

let projects: RecentProject[]
let reports: Record<string, FolderReport>
let readiness: BuildReadiness
let commands: Record<string, (args: Record<string, string>) => unknown>
let view: ReturnType<typeof mount>
let open: ReturnType<typeof vi.fn<StartScreenProps['open']>>

beforeEach(() => {
  vi.useFakeTimers()
  projects = [project('one'), project('two'), project('three')]
  reports = {}
  readiness = { rust: true, engineSource: true }
  commands = {
    recent_projects: () => ({ projects, notice: null }),
    recent_project_forget: ({ path }) => {
      projects = projects.filter((each) => each.path !== path)
      return { projects, notice: null }
    },
    inspect_folder: ({ dir }) => reports[dir] ?? { kind: 'project', dir, name: 'x' },
    project_picture: () => null,
    build_readiness: () => readiness,
    new_project_place: () => ({ dir: 'D:\\Games', exists: true }),
    project_new: ({ name, place }) => ({ dir: `${place}\\${name}`, warning: null }),
  }
  host.invoke.mockReset()
  host.invoke.mockImplementation(async (command: string, args: Record<string, string>) =>
    commands[command](args),
  )
  host.pick.mockReset()
  host.pick.mockResolvedValue(null)
  open = vi.fn<StartScreenProps['open']>(async () => {})
})

afterEach(() => {
  view.unmount()
  document.body.innerHTML = ''
  vi.useRealTimers()
})

const wait = (ms = 50) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)))

async function show(folder?: string) {
  view = mount(<StartScreen open={open} folder={folder} />)
  await wait()
}

const cards = () => [...document.querySelectorAll<HTMLButtonElement>('[data-card]')]
const buttons = (label: string) =>
  [...document.querySelectorAll<HTMLElement>('button, [role="menuitem"]')].filter(
    (each) => (each.getAttribute('aria-label') ?? each.textContent) === label,
  )
const button = (label: string) => {
  const found = buttons(label)[0]
  if (!found) throw new Error(`no button ${label}`)
  return found
}
async function click(element: HTMLElement) {
  act(() => element.focus())
  act(() => element.click())
  await wait()
}
async function press(name: string, mods: KeyboardEventInit = {}, target?: EventTarget) {
  const event = new KeyboardEvent('keydown', {
    key: name,
    bubbles: true,
    cancelable: true,
    ...mods,
  })
  act(() => void (target ?? document.activeElement ?? document.body).dispatchEvent(event))
  await wait()
  return event
}
async function paste(text: string, target: EventTarget = document.body) {
  const event = new Event('paste', { bubbles: true, cancelable: true })
  Object.defineProperty(event, 'clipboardData', { value: { getData: () => text } })
  act(() => void target.dispatchEvent(event))
  await wait()
}
const forgotten = () =>
  host.invoke.mock.calls
    .filter(([command]) => command === 'recent_project_forget')
    .map(([, args]) => args.path)
const text = () => document.body.textContent ?? ''
const dialog = () => document.querySelector<HTMLElement>('[role="dialog"]')
const nameField = () => find<HTMLInputElement>('[role="dialog"] input')

describe('cards', () => {
  it('focuses the first card, and Enter opens it', async () => {
    await show()
    expect(document.activeElement).toBe(cards()[0])
    await press('Enter')
    expect(open).toHaveBeenCalledWith('D:\\Games\\one')
  })

  it('opens once on a double click', async () => {
    await show()
    act(() => {
      cards()[1].click()
      cards()[1].click()
    })
    await wait()
    expect(open).toHaveBeenCalledTimes(1)
  })

  it('moves with the arrows, Home and End', async () => {
    await show()
    await press('ArrowRight')
    expect(document.activeElement).toBe(cards()[1])
    await press('End')
    expect(document.activeElement).toBe(cards()[2])
    await press('Home')
    expect(document.activeElement).toBe(cards()[0])
  })

  it('shows an error and works again when opening fails', async () => {
    open.mockRejectedValueOnce('The build is running elsewhere.')
    await show()
    await click(cards()[0])
    expect(text()).toContain('The build is running elsewhere.')
    await click(cards()[0])
    expect(open).toHaveBeenCalledTimes(2)
  })

  it('keeps a missing card and offers what to do', async () => {
    reports['D:\\Games\\two'] = { kind: 'missing', dir: 'D:\\Games\\two' }
    await show()
    expect(text()).toContain('Not found. It was moved')
    await click(cards()[1])
    expect(cards()).toHaveLength(3)
    expect(button('Open folder')).toBeDefined()
    expect(buttons('Remove from this list')).toHaveLength(1)
    expect(open).not.toHaveBeenCalled()
  })

  it('keeps a card whose answer fails', async () => {
    commands.inspect_folder = () => Promise.reject(new Error('slow drive'))
    await show()
    expect(cards()).toHaveLength(3)
  })

  it('asks about at most four folders at a time', async () => {
    projects = Array.from({ length: 9 }, (_, index) => project(`p${index}`))
    const asked: string[] = []
    commands.inspect_folder = ({ dir }) => {
      asked.push(dir)
      return new Promise(() => {})
    }
    await show()
    expect(asked).toEqual(projects.slice(0, 4).map((each) => each.path))
    expect(cards()).toHaveLength(9)
  })
})

describe('remove', () => {
  const remove = async () => {
    await press('Delete', {}, cards()[0])
  }

  it('sends no forget after Undo', async () => {
    await show()
    await remove()
    expect(cards()).toHaveLength(2)
    await click(button('Undo'))
    expect(cards()).toHaveLength(3)
    await wait(10_000)
    expect(forgotten()).toEqual([])
  })

  it('forgets when the time is over', async () => {
    await show()
    await remove()
    expect(forgotten()).toEqual([])
    await wait(8000)
    expect(forgotten()).toEqual(['D:\\Games\\one'])
    expect(cards()).toHaveLength(2)
    expect(buttons('Undo')).toHaveLength(0)
  })

  it('forgets when the screen closes', async () => {
    await show()
    await remove()
    view.render(null)
    expect(forgotten()).toEqual(['D:\\Games\\one'])
  })

  it('sends no forget for a removed project that is opened again', async () => {
    await show()
    await remove()
    await paste('D:\\Games\\one')
    expect(open).toHaveBeenCalledWith('D:\\Games\\one')
    await wait(10_000)
    view.render(null)
    expect(forgotten()).toEqual([])
  })

  it.each(['dots', 'right click'])('leaves the keys working after the %s menu', async (way) => {
    await show()
    if (way === 'dots') await click(button('More for one'))
    else {
      act(() => {
        cards()[0].dispatchEvent(
          new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }),
        )
      })
      await wait()
    }
    await click(button('Remove from this list'))
    await wait(500)
    expect(cards()).toHaveLength(2)
    await press('n', { ctrlKey: true, code: 'KeyN' }, document.body)
    expect(dialog()).not.toBeNull()
  })
})

describe('a folder that is not a project', () => {
  const dir = 'D:\\Stuff'
  const notProject = (part: Partial<Extract<FolderReport, { kind: 'notProject' }>>) => {
    reports[dir] = { kind: 'notProject', dir, above: null, inside: [], more: false, ...part }
  }

  it('lists the projects inside and opens one', async () => {
    notProject({ inside: [{ dir: `${dir}\\game`, name: 'game' }], more: true })
    await show(dir)
    expect(text()).toContain('but it holds some')
    expect(text()).toContain('There are more')
    expect(document.activeElement).toBe(button('Open game'))
    await click(button('Open game'))
    expect(open).toHaveBeenCalledWith(`${dir}\\game`)
  })

  it('offers the project above', async () => {
    notProject({ above: { dir: 'D:\\', name: 'Top' } })
    await show(dir)
    await click(button('Open Top'))
    expect(open).toHaveBeenCalledWith('D:\\')
  })

  it('offers to make a project there', async () => {
    notProject({})
    await show(dir)
    expect(text()).toContain('There is no project in this folder')
    await click(button('Make a new project here'))
    expect(dialog()!.textContent).toContain(dir)
  })

  it.each<[FolderReport, string]>([
    [{ kind: 'broken', dir, details: 'line 3' }, 'has a mistake'],
    [{ kind: 'missing', dir }, 'This folder was not found'],
    [{ kind: 'notFolder', dir }, 'This is a file, not a folder'],
    [{ kind: 'unreadable', dir, details: 'denied' }, 'This folder cannot be read'],
  ])('answers for %j', async (report, title) => {
    reports[dir] = report
    await show(dir)
    expect(text()).toContain(title)
    expect(text()).toContain(dir)
    await press('Escape', {}, document.body)
    expect(cards()).toHaveLength(3)
  })

  it('answers a missing launch folder even when it is on the list', async () => {
    reports['D:\\Games\\one'] = { kind: 'missing', dir: 'D:\\Games\\one' }
    await show('D:\\Games\\one')
    expect(text()).toContain('This folder was not found')
  })

  it('opens after Check again finds a project', async () => {
    reports[dir] = { kind: 'broken', dir, details: 'x' }
    await show(dir)
    delete reports[dir]
    await click(button('Check again'))
    expect(open).toHaveBeenCalledWith(dir)
  })
})

describe('paste and shortcuts', () => {
  it('checks a pasted quoted path at once', async () => {
    await show()
    await paste('"D:\\Else\\game"')
    expect(open).toHaveBeenCalledWith('D:\\Else\\game')
    expect(find<HTMLInputElement>('#start-path').value).toBe('"D:\\Else\\game"')
  })

  it('leaves a paste in a field alone, and says what is not a path', async () => {
    await show()
    const field = find<HTMLInputElement>('#start-path')
    await paste('D:\\a', field)
    expect(open).not.toHaveBeenCalled()
    type(field, 'games')
    await click(button('Open'))
    expect(text()).toContain('That is not a folder path')
  })

  it('takes Mod+O while mounted', async () => {
    await show()
    const later = vi.fn((event: KeyboardEvent) => event.defaultPrevented)
    window.addEventListener('keydown', later)
    await press('o', { ctrlKey: true, code: 'KeyO' })
    expect(later).toHaveLastReturnedWith(true)
    expect(host.pick).toHaveBeenCalledTimes(1)
    view.render(null)
    await press('o', { ctrlKey: true, code: 'KeyO' }, document.body)
    expect(later).toHaveLastReturnedWith(false)
    window.removeEventListener('keydown', later)
  })

  it('takes no shortcut while the dialog is open', async () => {
    await show()
    await click(button('New project'))
    await press('o', { ctrlKey: true, code: 'KeyO' })
    await paste('D:\\a')
    expect(host.pick).not.toHaveBeenCalled()
    expect(open).not.toHaveBeenCalled()
  })

  it('leaves keys and pastes to a dialog of the window', async () => {
    reports['D:\\Stuff'] = { kind: 'notFolder', dir: 'D:\\Stuff' }
    await show('D:\\Stuff')
    const foreign = document.body.appendChild(document.createElement('div'))
    foreign.setAttribute('role', 'dialog')
    await press('Escape', {}, document.body)
    await paste('D:\\a')
    expect(text()).toContain('This is a file, not a folder')
    expect(open).not.toHaveBeenCalled()
    foreign.remove()
    await press('Escape', {}, document.body)
    expect(cards()).toHaveLength(3)
    await paste('D:\\a')
    expect(open).toHaveBeenCalledWith('D:\\a')
  })

  it('still offers both buttons when the list cannot be loaded', async () => {
    const load = commands.recent_projects
    commands.recent_projects = () => Promise.reject('disk says no')
    await show()
    expect(text()).toContain('disk says no')
    expect(button('Open folder')).toBeDefined()
    expect(buttons('New project').length).toBeGreaterThan(0)
    expect(text()).not.toContain('No projects yet')
    commands.recent_projects = load
    act(() => void window.dispatchEvent(new Event('focus')))
    await wait()
    expect(text()).not.toContain('disk says no')
    expect(cards()).toHaveLength(3)
  })

  it('keeps the cards when a later load fails', async () => {
    await show()
    commands.recent_projects = () => Promise.reject('disk says no')
    act(() => void window.dispatchEvent(new Event('focus')))
    await wait()
    expect(text()).toContain('disk says no')
    expect(cards()).toHaveLength(3)
  })
})

describe('new project', () => {
  const start = async (name: string) => {
    await show()
    await click(button('New project'))
    type(nameField(), name)
  }
  const submit = async () => {
    act(() => find<HTMLFormElement>('[role="dialog"] form').requestSubmit())
    await wait()
  }

  it('shows the folder, makes it and opens it', async () => {
    await start('My Game!')
    expect(dialog()!.textContent).toContain('Makes the folder D:\\Games\\my-game')
    await submit()
    expect(open).toHaveBeenCalledWith('D:\\Games\\my-game')
    expect(dialog()).toBeNull()
  })

  it('keeps its values after a problem', async () => {
    commands.project_new = () =>
      Promise.reject({
        kind: 'exists',
        title: 'A folder with this name is already there.',
        advice: 'Choose another name or another place.',
        details: 'L0030',
      })
    await start('one')
    await submit()
    expect(dialog()!.textContent).toContain('already there')
    expect(nameField().value).toBe('one')
    expect(dialog()!.textContent).toContain('D:\\Games')
    expect(document.activeElement).toBe(nameField())
  })

  it('makes nothing without a name', async () => {
    await start('!!')
    await submit()
    expect(host.invoke.mock.calls.some(([command]) => command === 'project_new')).toBe(false)
  })

  it('shows a warning before it opens', async () => {
    commands.project_new = () => ({ dir: 'D:\\Games\\a', warning: 'Node is missing.' })
    await start('a')
    await submit()
    expect(text()).toContain('Node is missing.')
    expect(open).not.toHaveBeenCalled()
    await click(button('Open project'))
    expect(open).toHaveBeenCalledWith('D:\\Games\\a')
  })

  it('says where the project is when only the opening fails', async () => {
    open.mockRejectedValueOnce('no')
    await start('a')
    await submit()
    expect(text()).toContain('The project was made, but it could not be opened.')
    expect(text()).toContain('It is in D:\\Games\\a')
  })
})

describe('the build note', () => {
  it.each<[BuildReadiness, string]>([
    [{ rust: false, engineSource: true }, 'cannot build games yet'],
    [{ rust: true, engineSource: false }, 'but not built yet'],
    [{ rust: false, engineSource: false }, 'cannot build games yet'],
  ])('stands in the screen and the dialog for %j', async (missing, sentence) => {
    readiness = missing
    await show()
    expect(text()).toContain(sentence)
    await click(button('New project'))
    expect(dialog()!.textContent).toContain(sentence)
    type(nameField(), 'a')
    expect(button('Create').getAttribute('aria-disabled')).not.toBe('true')
    expect(text()).not.toMatch(/checkout|published/i)
  })

  it('goes away after a focus that finds Rust', async () => {
    readiness = { rust: false, engineSource: true }
    await show()
    readiness = { rust: true, engineSource: true }
    act(() => void window.dispatchEvent(new Event('focus')))
    await wait()
    expect(text()).not.toContain('cannot build games yet')
  })
})

const focusWindow = async () => {
  act(() => void window.dispatchEvent(new Event('focus')))
  await wait()
}
/** A command that answers only when the test says so. */
function held(command: string) {
  const answers: ((value: unknown) => void)[] = []
  commands[command] = () => new Promise((resolve) => answers.push(resolve))
  return async (value: unknown) => {
    await act(async () => answers.shift()!(value))
    await wait()
  }
}

describe('the notice of the list', () => {
  const notice = 'The list of recent projects was damaged.'

  it('shows when an older load brings it late', async () => {
    const answer = held('recent_projects')
    await show()
    commands.recent_projects = () => ({ projects, notice: null })
    await focusWindow()
    await answer({ projects, notice })
    expect(text()).toContain(notice)
  })

  it('stays until it is dismissed', async () => {
    const load = commands.recent_projects
    commands.recent_projects = () => ({ projects, notice })
    await show()
    commands.recent_projects = load
    await focusWindow()
    expect(text()).toContain(notice)
    await click(button('Dismiss'))
    expect(text()).not.toContain(notice)
    commands.recent_projects = () => ({ projects, notice })
    await focusWindow()
    expect(text()).not.toContain(notice)
  })
})

describe('a removal and the host', () => {
  const remove = () => press('Delete', {}, cards()[0])

  it('brings the card back when the host did not write the removal', async () => {
    const notice = 'The list could not be written.'
    commands.recent_project_forget = () => ({ projects, notice })
    await show()
    await remove()
    await wait(8000)
    expect(cards()).toHaveLength(3)
    expect(text()).toContain(notice)
  })

  it('forgets before it opens the folder under another spelling', async () => {
    const order: string[] = []
    commands.recent_project_forget = ({ path }) =>
      new Promise((resolve) => {
        setTimeout(() => {
          order.push('forgot')
          projects = projects.filter((each) => each.path !== path)
          resolve({ projects, notice: null })
        }, 200)
      })
    open.mockImplementation(async () => void order.push('open'))
    await show()
    await remove()
    await paste('d:\\games\\ONE')
    await wait(500)
    expect(order).toEqual(['forgot', 'open'])
    await wait(10_000)
    view.render(null)
    expect(forgotten()).toEqual(['D:\\Games\\one'])
  })

  it('opens the folder also when that forget fails', async () => {
    const order: string[] = []
    commands.recent_project_forget = () => {
      order.push('failed')
      return Promise.reject('disk says no')
    }
    open.mockImplementation(async () => void order.push('open'))
    await show()
    await remove()
    await paste('d:\\games\\ONE')
    expect(order).toEqual(['failed', 'open'])
  })
})

describe('while something is on its way', () => {
  it('leaves the focus where it is when the list is late', async () => {
    const answer = held('recent_projects')
    await show()
    const field = find<HTMLInputElement>('#start-path')
    act(() => field.focus())
    await answer({ projects, notice: null })
    expect(cards()).toHaveLength(3)
    expect(document.activeElement).toBe(field)
  })

  it('opens one folder window from Change', async () => {
    let close!: (chosen: null) => void
    host.pick.mockImplementation(() => new Promise((resolve) => (close = resolve)))
    await show()
    await click(button('New project'))
    await click(button('Change the place'))
    await click(button('Change the place'))
    expect(host.pick).toHaveBeenCalledTimes(1)
    await act(async () => close(null))
    await click(button('Change the place'))
    expect(host.pick).toHaveBeenCalledTimes(2)
  })

  it('disables the buttons of the head while a folder is checked', async () => {
    await show()
    const answer = held('inspect_folder')
    const disabled = () =>
      ['Open folder', 'New project'].map((label) => button(label).getAttribute('aria-disabled'))
    await paste('D:\\Else')
    expect(disabled()).toEqual(['true', 'true'])
    await answer({ kind: 'notFolder', dir: 'D:\\Else' })
    await click(button('Open folder'))
    expect(host.pick).toHaveBeenCalledTimes(1)
    await click(button('New project'))
    expect(dialog()).not.toBeNull()
  })
})

describe('a name without a letter or a digit a folder can take', () => {
  it.each(['Игра', 'ゲーム'])('says what %s needs', async (name) => {
    const needs = 'The name needs a letter from a to z or a digit.'
    await show()
    await click(button('New project'))
    type(nameField(), name)
    expect(dialog()!.textContent).toContain(needs)
    expect(button('Create').getAttribute('aria-description')).toBe(needs)
    act(() => find<HTMLFormElement>('[role="dialog"] form').requestSubmit())
    await wait()
    expect(host.invoke.mock.calls.some(([command]) => command === 'project_new')).toBe(false)
  })
})
