// @vitest-environment jsdom
import { act, useState } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { SAMPLE_ASSETS } from './sampleFiles.ts'
import { find, key, mount, pointer, settle, type } from '../ui/testDom.ts'
import { AssetPicker, type AssetPickerProps } from './AssetPicker.tsx'
import { assetDragStore, beginAssetDrag, registerDropTarget } from './assetDrag.ts'
import { createFakeAssets, type FakeAssets } from './fakeAssets.ts'
import { fakeLayout } from './testLayout.ts'

fakeLayout()

const ANVIL = 'voxels/anvil.voxel.yaml'
const TREE = 'voxels/tree.voxel.yaml'

let view: ReturnType<typeof mount>
let commits: (string | null)[]
let source: FakeAssets

function Field({ initial, kinds = ['voxel'] }: { initial: string | null; kinds?: string[] }) {
  const [value, setValue] = useState(initial)
  return (
    <AssetPicker
      source={source}
      label="Model"
      kinds={kinds}
      value={value}
      mayBeEmpty
      extras={[{ value: 'cube', label: 'Cube' }]}
      onChange={(next) => {
        commits.push(next)
        setValue(next)
      }}
    />
  )
}

const field = () => find('[aria-label^="Model:"]')
const popup = () => document.querySelector('[data-asset-popup]')
const card = (name: string) => find(`[data-choice="${name}"]`)
const click = async (element: HTMLElement) => {
  act(() => element.click())
  await settle()
}
const show = async (initial: string | null, kinds?: string[]) => {
  view = mount(<Field initial={initial} kinds={kinds} />)
  await settle()
}

beforeEach(() => {
  commits = []
  source = createFakeAssets()
  localStorage.clear()
})
afterEach(() => view.unmount())

describe('AssetPicker', () => {
  it('chooses with two clicks, writing once', async () => {
    await show(ANVIL)
    await click(field())
    expect(card('anvil').getAttribute('aria-current')).toBe('true')
    await click(card('tree'))
    expect(commits).toEqual([TREE])
    expect(popup()).toBeNull()
    expect(field().textContent).toContain('tree')
  })

  it('writes nothing when the current one is chosen', async () => {
    await show(ANVIL)
    await click(field())
    await click(card('anvil'))
    expect(commits).toEqual([])
  })

  it('chooses with the keyboard, and moving writes nothing', async () => {
    await show(null)
    await click(field())
    const search = find<HTMLInputElement>('[data-asset-popup] input')
    expect(document.activeElement).toBe(search)
    // None, Cube, anvil, hammer, ...
    key(search, 'ArrowRight')
    key(search, 'ArrowRight')
    key(search, 'ArrowRight')
    expect(commits).toEqual([])
    key(search, 'Enter')
    await settle()
    expect(commits).toEqual(['voxels/hammer.voxel.yaml'])
  })

  it('searches and takes the first match with Enter', async () => {
    await show(null)
    await click(field())
    const search = find<HTMLInputElement>('[data-asset-popup] input')
    type(search, 'lan')
    key(search, 'Enter')
    await settle()
    expect(commits).toEqual(['voxels/lantern.voxel.yaml'])
  })

  it('changes nothing on Escape', async () => {
    await show(ANVIL)
    await click(field())
    const search = find<HTMLInputElement>('[data-asset-popup] input')
    key(search, 'ArrowRight')
    key(search, 'Escape')
    await settle()
    expect(popup()).toBeNull()
    expect(commits).toEqual([])
  })

  it('opens from outside and gives focus back to the field', async () => {
    const open = (value: boolean) => (
      <AssetPicker
        source={source}
        label="Model"
        kinds={['voxel']}
        value={null}
        open={value}
        onChange={() => {}}
        onOpenChange={(next) => view.render(open(next))}
      />
    )
    view = mount(open(false))
    await settle()
    field().focus()
    view.render(open(true))
    await settle()
    const search = find<HTMLInputElement>('[data-asset-popup] input')
    expect(document.activeElement).toBe(search)
    key(search, 'Escape')
    await settle()
    expect(popup()).toBeNull()
    expect(document.activeElement).toBe(field())
  })

  it('offers None and extras', async () => {
    await show(ANVIL)
    await click(field())
    await click(card('Cube'))
    await click(field())
    await click(card('None'))
    expect(commits).toEqual(['cube', null])
  })

  it('says a file is missing and still opens', async () => {
    await show('voxels/gone.voxel.yaml')
    expect(field().textContent).toContain('Missing: gone')
    await click(field())
    expect(popup()).not.toBeNull()
  })

  const picker = (props: Partial<AssetPickerProps> = {}) => (
    <AssetPicker
      source={source}
      label="Model"
      kinds={['voxel']}
      value={ANVIL}
      onChange={(next) => commits.push(next)}
      {...props}
    />
  )
  const search = () => find<HTMLInputElement>('[data-asset-popup] input')
  const press = async (...names: string[]) => {
    for (const name of names) key(search(), name)
    await settle()
  }
  const current = () => {
    const id = search().getAttribute('aria-activedescendant')
    return id ? document.getElementById(id)!.getAttribute('data-choice') : null
  }

  it('says which files fit when there are none', async () => {
    source = createFakeAssets([])
    view = mount(picker({ value: null, kinds: ['mesh'] }))
    await click(field())
    expect(popup()!.textContent).toContain('No files to choose yet')
    expect(popup()!.textContent).toMatch(/Put a .*mesh.* file in the project folder/)
  })

  it('keeps Enter on the same file when the list reloads', async () => {
    view = mount(picker())
    await click(field())
    await press('ArrowRight')
    const chosen = current()
    const added = { ...SAMPLE_ASSETS.find((a) => a.name === 'anvil')!, name: 'aardvark' }
    act(() =>
      source.set([{ ...added, file: 'voxels/aardvark.voxel.yaml', path: 'x' }, ...SAMPLE_ASSETS]),
    )
    await settle()
    expect(current()).toBe(chosen)
    await press('Enter')
    expect(commits).toEqual([`voxels/${chosen}.voxel.yaml`])
  })

  it('has nothing active once the chosen file is gone', async () => {
    view = mount(picker())
    await click(field())
    act(() => source.set(SAMPLE_ASSETS.filter((a) => a.name !== 'anvil')))
    await settle()
    expect(current()).toBeNull()
    await press('Enter')
    expect(commits).toEqual([])
    expect(popup()).not.toBeNull()
  })

  it.each([
    ['a missing file', { value: 'voxels/gone.voxel.yaml', mayBeEmpty: true }],
    ['several values', { value: null, mixed: true, mayBeEmpty: true }],
    ['nothing, where empty is not offered', { value: null }],
  ])('writes nothing on Enter at opening with %s', async (_, props) => {
    view = mount(picker(props))
    await settle()
    await click(field())
    expect(current()).toBeNull()
    await press('Enter')
    expect(commits).toEqual([])
    await press('ArrowDown')
    expect(current()).not.toBeNull()
  })

  it('says when the values differ', async () => {
    view = mount(picker({ value: null, mixed: true }))
    expect(field().textContent).toBe('Several values')
  })

  it('says a list cannot be read, takes no Enter, and tries again', async () => {
    const list = source.list
    source.list = () => Promise.reject(new Error('the engine stopped'))
    view = mount(picker({ value: null, mayBeEmpty: true }))
    await click(field())
    expect(popup()!.textContent).toContain('The list of files could not be read: the engine stopped')
    await press('Enter')
    expect(commits).toEqual([])
    expect(popup()).not.toBeNull()
    source.list = list
    await click([...popup()!.querySelectorAll('button')].find((b) => b.textContent === 'Try again')!)
    expect(card('tree')).toBeTruthy()
  })

  it('offers to try again beside a partial list', async () => {
    let failing = false
    source.list = async () => {
      if (failing) throw new Error('the engine is busy')
      failing = true
      return { complete: false, assets: SAMPLE_ASSETS }
    }
    view = mount(picker())
    await click(field())
    await act(() => new Promise<void>((done) => setTimeout(done, 600)))
    expect(card('tree')).toBeTruthy()
    expect(popup()!.textContent).toContain('Not all files could be read: the engine is busy')
    expect([...popup()!.querySelectorAll('button')].map((b) => b.textContent)).toContain('Try again')
  })

  it('stays closed while disabled and after it is enabled', async () => {
    const opened: boolean[] = []
    const onOpenChange = (next: boolean) => void opened.push(next)
    view = mount(picker({ disabledReason: 'Stop the game first.', onOpenChange }))
    expect(field().getAttribute('aria-disabled')).toBe('true')
    await click(field())
    expect(popup()).toBeNull()
    expect(opened).toEqual([])
    view.render(picker({ onOpenChange }))
    await settle()
    expect(popup()).toBeNull()
  })

  it('tells a command to close what it opened on a disabled field', async () => {
    let open = true
    const draw = (disabledReason?: string): React.ReactNode =>
      picker({
        open,
        disabledReason,
        onOpenChange: (next) => {
          open = next
        },
      })
    view = mount(draw('Stop the game first.'))
    await settle()
    view.render(draw())
    await settle()
    expect(open).toBe(false)
    expect(popup()).toBeNull()
  })

  it('lists a file no scene can name, and does not take it', async () => {
    source = createFakeAssets([{ file: 'lost.voxel.yaml', kind: 'voxel', name: 'lost' }])
    await show(null)
    await click(field())
    expect(card('lost').getAttribute('aria-disabled')).toBe('true')
    await click(card('lost'))
    expect(commits).toEqual([])
    expect(popup()).not.toBeNull()
  })

  it('asks only for the pictures it shows', async () => {
    source = createFakeAssets(
      Array.from({ length: 4000 }, (_, i) => ({
        file: `v/${i}.voxel.yaml`,
        path: `v/${i}.voxel.yaml`,
        kind: 'voxel',
        name: `model ${i}`,
      })),
    )
    await show(null)
    await click(field())
    expect(source.asked.thumbnails.length).toBeGreaterThan(0)
    expect(source.asked.thumbnails.length).toBeLessThan(60)
  })

  const drag = async (name: string) => {
    const asset = SAMPLE_ASSETS.find((candidate) => candidate.name === name)!
    act(() => beginAssetDrag(asset, { button: 0, pointerId: 1, clientX: 0, clientY: 0 }))
    pointer(field(), 'pointermove', 20, 20)
  }

  it('takes a dropped file that fits, once', async () => {
    await show(ANVIL)
    await drag('tree')
    expect(field().closest('[data-drop]')?.getAttribute('data-drop')).toBe('yes')
    pointer(field(), 'pointerup', 20, 20)
    expect(commits).toEqual([TREE])
    expect(document.querySelector('[data-asset-ghost]')).toBeNull()
  })

  it('refuses a file of another kind, with the reason', async () => {
    await show(ANVIL)
    await drag('footstep')
    expect(document.querySelector('[data-asset-ghost]')?.textContent).toContain('needs a voxel model')
    pointer(field(), 'pointerup', 20, 20)
    expect(commits).toEqual([])
  })

  const clicks = () => {
    const seen = vi.fn()
    field().addEventListener('click', seen)
    return seen
  }
  const raw = (type: string, init: PointerEventInit, target: EventTarget = field()) =>
    act(() => {
      target.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 1, ...init }))
    })
  const tree = () => SAMPLE_ASSETS.find((candidate) => candidate.name === 'tree')!

  it('drops where the pointer is at release', async () => {
    const drop = vi.fn()
    view = mount(picker())
    const undo = registerDropTarget(field(), { refusal: () => null, drop })
    await drag('tree')
    raw('pointerup', { clientX: 31, clientY: 42 })
    expect(drop).toHaveBeenCalledWith(tree(), { x: 31, y: 42 })
    undo()
  })

  it('follows only the pointer that began the drag', async () => {
    await show(ANVIL)
    await drag('tree')
    raw('pointerup', { pointerId: 2, clientX: 20, clientY: 20 })
    raw('pointercancel', { pointerId: 2 })
    expect(assetDragStore.getState().asset).toBe(tree())
    raw('pointerup', { clientX: 20, clientY: 20 })
    expect(commits).toEqual([TREE])
  })

  it('cancels on a move with no button pressed', async () => {
    await show(ANVIL)
    await drag('tree')
    raw('pointermove', { buttons: 0, clientX: 25, clientY: 25 })
    expect(assetDragStore.getState().asset).toBeNull()
    expect(commits).toEqual([])
  })

  it('swallows the click after a drop', async () => {
    await show(ANVIL)
    const seen = clicks()
    await drag('tree')
    pointer(field(), 'pointerup', 20, 20)
    act(() => field().click())
    expect(seen).not.toHaveBeenCalled()
  })

  it('swallows the click when the button is released after Escape', async () => {
    await show(ANVIL)
    const seen = clicks()
    await drag('tree')
    key(window, 'Escape')
    await settle()
    pointer(field(), 'pointerup', 20, 20)
    act(() => field().click())
    expect(seen).not.toHaveBeenCalled()
    await settle()
    act(() => field().click())
    expect(seen).toHaveBeenCalledTimes(1)
  })

  it('drops nothing after Escape, and starts only past 4 px', async () => {
    await show(ANVIL)
    const tree = SAMPLE_ASSETS.find((candidate) => candidate.name === 'tree')!
    act(() => beginAssetDrag(tree, { button: 0, pointerId: 1, clientX: 0, clientY: 0 }))
    pointer(field(), 'pointermove', 2, 2)
    expect(assetDragStore.getState().asset).toBeNull()
    pointer(field(), 'pointermove', 9, 0)
    expect(assetDragStore.getState().asset).toBe(tree)
    key(window, 'Escape')
    pointer(field(), 'pointerup', 9, 0)
    expect(commits).toEqual([])
    expect(assetDragStore.getState().asset).toBeNull()
  })
})
