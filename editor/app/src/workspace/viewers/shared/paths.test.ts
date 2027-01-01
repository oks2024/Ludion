import { describe, expect, it } from 'vitest'
import { besideFile, fromContentRoot, toContentPath, type Roots } from './paths.ts'

const roots: Roots = { project: 'C:\\games\\ship', content: 'c:/games/ship/scenes/' }

describe('besideFile', () => {
  it('reads from the folder of the file', () => {
    expect(besideFile('sprites/a.atlas.yaml', 'a.png')).toBe('sprites/a.png')
    expect(besideFile('a.yaml', 'b.png')).toBe('b.png')
    expect(besideFile('sprites/a.yaml', '../art/./a.png')).toBe('art/a.png')
  })

  it('refuses what leaves the project', () => {
    for (const ref of ['../../a.png', '/a.png', 'C:/a.png', 'c:a.png', '..\\a.png', '', '..']) {
      expect(besideFile('sprites/a.yaml', ref), ref).toBeNull()
    }
  })
})

describe('content root', () => {
  it('names a project file from the content root', () => {
    expect(toContentPath('scenes/voxels/a.voxel.yaml', roots)).toBe('voxels/a.voxel.yaml')
    expect(toContentPath('assets/x.yaml', roots)).toBe('../assets/x.yaml')
  })

  it('finds the project file a content path means', () => {
    expect(fromContentRoot('voxels/a.voxel.yaml', roots)).toBe('scenes/voxels/a.voxel.yaml')
    expect(fromContentRoot('../assets/x.yaml', roots)).toBe('assets/x.yaml')
    expect(fromContentRoot('../../other/x.yaml', roots)).toBeNull()
    expect(fromContentRoot('C:/x.yaml', roots)).toBeNull()
  })

  it('works when the content root is the project, or outside it', () => {
    const flat = { project: '/p', content: '/p' }
    expect(toContentPath('a.yaml', flat)).toBe('a.yaml')
    expect(fromContentRoot('a.yaml', flat)).toBe('a.yaml')
    const apart = { project: '/p/game', content: '/p/shared' }
    expect(toContentPath('a.yaml', apart)).toBe('../game/a.yaml')
    expect(fromContentRoot('../game/a.yaml', apart)).toBe('a.yaml')
  })

  it('is unknown without the roots, or across drives', () => {
    const unknown = { project: '', content: '' }
    expect(toContentPath('a.yaml', unknown)).toBeNull()
    expect(fromContentRoot('a.yaml', unknown)).toBeNull()
    expect(toContentPath('a.yaml', { project: 'C:/p', content: 'D:/p' })).toBeNull()
  })
})
