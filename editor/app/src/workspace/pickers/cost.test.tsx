// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { find, key, mount, settle, type } from '../ui/testDom.ts'
import * as assetFilter from './assetFilter.ts'
import { AssetPicker } from './AssetPicker.tsx'
import { createFakeAssets } from './fakeAssets.ts'
import { createFakeObjects } from './fakeObjects.ts'
import { ObjectPicker } from './ObjectPicker.tsx'
import * as objects from './objects.ts'
import { fakeLayout } from './testLayout.ts'

vi.mock('./assetFilter.ts', async (original) => {
  const real = await original<typeof assetFilter>()
  return { ...real, searchAssets: vi.fn(real.searchAssets) }
})
vi.mock('./objects.ts', async (original) => {
  const real = await original<typeof objects>()
  return { ...real, searchObjects: vi.fn(real.searchObjects), findObject: vi.fn(real.findObject) }
})

fakeLayout()

let view: ReturnType<typeof mount>
afterEach(() => view.unmount())

const click = async (selector: string) => {
  act(() => find(selector).click())
  await settle()
}

describe('the cost of the pickers', () => {
  it('filters objects once per text, not once per key', async () => {
    const source = createFakeObjects()
    const draw = () => (
      <ObjectPicker
        objects={source}
        label="Target"
        needs={['Camera']}
        value={null}
        onChange={() => {}}
      />
    )
    view = mount(draw())
    await settle()
    await click('[aria-label^="Target"]')
    const search = find<HTMLInputElement>('[data-object-popup] input')
    type(search, 'ca')
    const calls = vi.mocked(objects.searchObjects).mock.calls.length
    key(search, 'ArrowDown')
    key(search, 'ArrowUp')
    view.render(draw())
    expect(objects.searchObjects).toHaveBeenCalledTimes(calls)
  })

  it('looks chosen objects up without searching the list for each', async () => {
    const source = createFakeObjects()
    view = mount(
      <ObjectPicker
        objects={source}
        label="Targets"
        several
        value={[1, 2, 3].map((index) => ({ index, generation: 0 }))}
        onChange={() => {}}
      />,
    )
    await settle()
    expect(document.body.textContent).toContain('smith')
    expect(objects.findObject).not.toHaveBeenCalled()
  })

  it('does not sort files again for an inline kinds array', async () => {
    const source = createFakeAssets()
    const draw = () => (
      <AssetPicker
        source={source}
        label="Model"
        kinds={['voxel']}
        value={null}
        onChange={() => {}}
      />
    )
    view = mount(draw())
    await settle()
    await click('[aria-label^="Model"]')
    const calls = vi.mocked(assetFilter.searchAssets).mock.calls.length
    view.render(draw())
    view.render(draw())
    expect(assetFilter.searchAssets).toHaveBeenCalledTimes(calls)
  })
})
