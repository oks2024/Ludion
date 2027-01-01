import { describe, expect, it } from 'vitest'
import { meshHead } from './meshHead.ts'
import { galleryFiles } from './testFiles.ts'

describe('meshHead', () => {
  it('finds the joint tree of the mannequin', async () => {
    const head = meshHead(await galleryFiles().readText('meshes/skin-mannequin.mesh.yaml'))
    expect(head.name).toBe('skin-mannequin')
    expect(head.joints).toHaveLength(11)
    expect(head.joints[0]).toEqual({ name: 'pelvis', parent: null })
    expect(head.joints[1]).toEqual({ name: 'torso', parent: 0 })
    expect(Number.isInteger(head.vertices)).toBe(true)
    expect(Number.isInteger(head.triangles)).toBe(true)
  })

  it('reads joints at any indent, with comments', () => {
    const text = [
      'joints: # the tree',
      '- name: hips # root',
      '  rest:',
      '    t:',
      '    - 0.0',
      '- name: "chest"',
      '  parent: 0 # on the hips',
    ].join('\n')
    expect(meshHead(text).joints).toEqual([
      { name: 'hips', parent: null },
      { name: 'chest', parent: 0 },
    ])
  })

  it('counts points, triangles and textures, also with CRLF', () => {
    const text = [
      'name: "quad"',
      'positions:',
      '  # a comment',
      ...Array<string>(12).fill('  - 0.0'),
      'normal_texture:',
      '  path: "../n.png"',
      'indices:',
      ...Array<string>(6).fill('  - 0'),
    ].join('\r\n')
    expect(meshHead(text)).toEqual({
      name: 'quad',
      vertices: 4,
      triangles: 2,
      textures: ['normal_texture'],
      textureFiles: ['../n.png'],
      joints: [],
    })
  })
})
