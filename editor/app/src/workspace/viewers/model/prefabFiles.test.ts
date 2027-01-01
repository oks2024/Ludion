import { describe, expect, it } from 'vitest'
import { readYaml } from '../shared/yaml.ts'
import { prefabFiles } from './prefabFiles.ts'
import { galleryFiles } from './testFiles.ts'

const follow = async (text: string, changed: Record<string, string | null> = {}) => {
  const files = galleryFiles(changed)
  await prefabFiles('p/a.prefab.yaml', readYaml(text, 'p/a.prefab.yaml').value, files)
  return files.asked
}

const parts = (...components: string[]) =>
  ['kind: prefab', 'entities:', ...components.map((c) => `  - components: ${c}`)].join('\n')

/** Every file named is there. */
const there = (...names: string[]) => Object.fromEntries(names.map((name) => [name, '{a: 1}']))

describe('prefabFiles', () => {
  it('follows the file fields of every component, and no bare key', async () => {
    const needed = ['p/a.png', 'p/s.atlas.yaml', 'p/c.mesh.yaml', 'p/d.png', 'p/t.terrain.yaml']
    const asked = await follow(
      parts(
        '{Sprite: {atlas: s.atlas.yaml, texture: a.png}}',
        '{Collider: {shape: {mesh: {path: c.mesh.yaml}}}}',
        '{Decal: {normal_texture: {path: d.png}}, Terrain: {source: t.terrain.yaml}}',
        '{AudioEmitter: {sound: no.wav}, PatrolFollower: {route: no.route.yaml}}',
        '{PatternPlayer: {pattern: no.pattern.yaml}, Other: {path: x, source: y, asset: z}}',
      ),
      { ...there(...needed), 'p/no.wav': null, 'p/no.route.yaml': null, 'p/no.pattern.yaml': null },
    )
    expect([...asked].sort()).toEqual(
      [...needed, 'p/no.pattern.yaml', 'p/no.route.yaml', 'p/no.wav'].sort(),
    )
  })

  it('reads a nested prefab and its overrides, and stops at a loop', async () => {
    const outer = [
      'kind: prefab',
      'entities:',
      '  - name: in',
      '    prefab: b.prefab.yaml',
      '    overrides: {x: {Mesh: {shape: {asset: o.mesh.yaml}}}}',
    ].join('\n')
    const inner = 'kind: prefab\nentities:\n  - {name: back, prefab: a.prefab.yaml}\n  - components: {Sprite: {texture: b.png}}\n'
    const asked = await follow(outer, {
      'p/b.prefab.yaml': inner,
      ...there('p/o.mesh.yaml', 'p/b.png'),
    })
    expect([...asked].sort()).toEqual(['p/b.png', 'p/b.prefab.yaml', 'p/o.mesh.yaml'])
    await expect(
      follow(outer, { 'p/b.prefab.yaml': inner, 'p/b.png': null, ...there('p/o.mesh.yaml') }),
    ).rejects.toMatchObject({ file: 'p/b.png' })
  })

  it('walks an assembly: parts, palette, mesh, its pictures and clips', async () => {
    const assembly = [
      'kind: assembly',
      'palette: {from: c.palette.yaml}',
      'mesh: m.mesh.yaml',
      'parts: [{name: a, file: a.part.yaml}]',
      'clips: {walk: {clip: w.anim.yaml}}',
    ].join('\n')
    const asked = await follow(
      parts('{Mesh: {shape: {assembly: x.assembly.yaml}}, SkinBone: {}}'),
      {
        'p/x.assembly.yaml': assembly,
        'p/m.mesh.yaml': 'base_color_texture:\n  path: m.png\n',
        ...there('p/c.palette.yaml', 'p/a.part.yaml', 'p/w.anim.yaml', 'p/m.png'),
      },
    )
    expect([...asked].sort()).toEqual([
      'p/a.part.yaml',
      'p/c.palette.yaml',
      'p/m.mesh.yaml',
      'p/m.png',
      'p/w.anim.yaml',
      'p/x.assembly.yaml',
    ])
  })

  it('only stamps a mesh that the prefab names itself', async () => {
    const files = galleryFiles({ 'p/m.mesh.yaml': 'base_color_texture:\n  path: none.png\n' })
    const read: string[] = []
    const noting = { ...files, readText: (f: string) => (read.push(f), files.readText(f)) }
    const prefab = readYaml(parts('{Mesh: {shape: {asset: m.mesh.yaml}}}'), 'p/a.prefab.yaml')
    await prefabFiles('p/a.prefab.yaml', prefab.value, noting)
    expect(read).toEqual([])
  })
})
