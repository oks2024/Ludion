import { describe, expect, it } from 'vitest'
import { SAMPLE_ASSETS } from './sampleFiles.ts'
import { fitting, nameOf, searchAssets } from './assetFilter.ts'

const names = (list: readonly { name: string }[]) => list.map((asset) => asset.name)
const voxels = fitting(SAMPLE_ASSETS, ['voxel'])

describe('asset filter', () => {
  it('keeps the kinds that fit', () => {
    expect(names(fitting(SAMPLE_ASSETS, ['sound']))).toEqual(['forge-loop', 'footstep'])
    expect(fitting(SAMPLE_ASSETS, [])).toHaveLength(SAMPLE_ASSETS.length)
  })

  it('finds words in name, folder and kind, in any order', () => {
    expect(names(searchAssets(SAMPLE_ASSETS, 'loop sound'))).toEqual(['forge-loop'])
    expect(names(searchAssets(SAMPLE_ASSETS, 'model anv'))).toEqual(['anvil'])
    expect(names(searchAssets(SAMPLE_ASSETS, 'effects'))).toEqual(['embers', 'smoke'])
  })

  it('orders by exact start, then recent, then name', () => {
    expect(names(searchAssets(voxels, ''))).toEqual(['anvil', 'hammer', 'lantern', 'tree'])
    const recent = ['voxels/tree.voxel.yaml', 'voxels/lantern.voxel.yaml']
    expect(names(searchAssets(voxels, '', recent))).toEqual(['tree', 'lantern', 'anvil', 'hammer'])
    expect(names(searchAssets(voxels, 'a', recent))).toEqual(['anvil', 'lantern', 'hammer'])
  })

  it('names a file from its path', () => {
    expect(nameOf('voxels/anvil.voxel.yaml')).toBe('anvil')
  })
})
