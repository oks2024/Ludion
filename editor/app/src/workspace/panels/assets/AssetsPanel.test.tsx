// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, describe, expect, it } from 'vitest'
import type { AssetRef } from '../../assets.ts'
import { projectStore } from '../../store/project.ts'
import { sceneStore } from '../../store/scene.ts'
import { find, mount, settle, type } from '../../ui/testDom.ts'
import { installWindowServices, type WindowServices } from '../../windowServices.ts'
import AssetsPanel from './AssetsPanel.tsx'

let view: ReturnType<typeof mount>
let undo: () => void

async function show(listAssets: () => Promise<readonly AssetRef[]>) {
  undo = installWindowServices({ listAssets } as unknown as WindowServices)
  projectStore.setState({ storedDir: 'C:/Projects/demo' })
  view = mount(<AssetsPanel />)
  await settle()
}
const text = () => document.body.textContent
const anvil = { file: 'voxels/anvil.voxel.yaml', kind: 'voxel', name: 'anvil' }

afterEach(() => {
  view.unmount()
  undo()
  projectStore.setState({ storedDir: '' })
})

describe('AssetsPanel', () => {
  it('waits for the list without saying that nothing matches', async () => {
    await show(() => new Promise(() => {}))
    expect(document.querySelector('[aria-label="Listing the assets"]')).not.toBeNull()
    expect(text()).not.toContain('No asset matches.')
  })

  it('says that a project has no assets', async () => {
    await show(async () => [])
    expect(text()).toContain('This project has no assets yet.')
    expect(text()).not.toContain('No asset matches.')
  })

  it('says that the list failed, and asks again on Retry', async () => {
    let calls = 0
    await show(async () => {
      if (++calls === 1) throw new Error('the disk is gone')
      return []
    })
    expect(text()).toContain('The assets could not be listed.')
    const retry = [...document.querySelectorAll('button')].find((b) => b.textContent === 'Retry')!
    act(() => retry.click())
    await settle()
    expect(text()).toContain('This project has no assets yet.')
  })

  it('lists again on focus and after a scene change', async () => {
    let calls = 0
    await show(async () => (++calls === 1 ? [] : [anvil]))
    act(() => void window.dispatchEvent(new Event('focus')))
    await settle()
    expect(calls).toBe(2)
    expect(text()).not.toContain('This project has no assets yet.')
    act(() => sceneStore.setState((s) => ({ epoch: s.epoch + 1 })))
    await settle()
    expect(calls).toBe(3)
  })

  it('says that no asset matches only when the search hides them all', async () => {
    await show(async () => [anvil])
    expect(text()).not.toContain('No asset matches.')
    type(find<HTMLInputElement>('input[aria-label="Find an asset"]'), 'hammer')
    expect(text()).toContain('No asset matches.')
  })
})
