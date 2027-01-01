import { describe, expect, it } from 'vitest'
import { bindsClip, findBodies, orderBodies } from './bodies.ts'
import { galleryFiles } from './testFiles.ts'
import type { AssetRef } from './types.ts'

const clip = 'm/anims/a.anim.yaml'

describe('bindsClip', () => {
  it('follows a file or a mapping from the folder of the model', () => {
    expect(bindsClip('m/x.assembly.yaml', 'clips:\n  a: anims/a.anim.yaml\n', clip)).toBe(true)
    expect(bindsClip('m/x.assembly.yaml', 'clips: {a: {clip: anims/a.anim.yaml}}', clip)).toBe(true)
    expect(bindsClip('x.assembly.yaml', 'clips: {a: anims/a.anim.yaml}', clip)).toBe(false)
  })

  it('leaves out a prefab whose own clips do not show', () => {
    const prefab = (components: string) =>
      `kind: prefab\nclips: {a: anims/a.anim.yaml}\nentities:\n  - components: ${components}\n`
    expect(bindsClip('m/p.prefab.yaml', prefab('{}'), clip)).toBe(true)
    expect(bindsClip('m/p.prefab.yaml', prefab('{SkinBone: {}}'), clip)).toBe(false)
    const drawn = prefab('{Mesh: {shape: {assembly: b.assembly.yaml}}}')
    expect(bindsClip('m/p.prefab.yaml', drawn, clip)).toBe(false)
  })
})

describe('orderBodies', () => {
  it('takes the nearest folder first, then the name', () => {
    expect(orderBodies(clip, ['z.yaml', 'm/anims/c.yaml', 'm/d.yaml', 'n/b.yaml'])).toEqual([
      'm/anims/c.yaml',
      'm/d.yaml',
      'n/b.yaml',
      'z.yaml',
    ])
  })
})

describe('findBodies', () => {
  const model = (file: string): AssetRef => ({
    file,
    kind: file.endsWith('.prefab.yaml') ? 'prefab' : 'assembly',
    name: file,
  })
  const binds = 'clips: {a: m/anims/a.anim.yaml}'
  const names = Array.from({ length: 70 }, (_, i) => `n${String(i).padStart(2, '0')}.yaml`)

  it('stops after the first batch of 60 in which one binds', async () => {
    const changed: Record<string, string> = { 'bad.yaml': 'a: [' }
    for (const name of names) changed[name] = binds
    const files = galleryFiles(changed)
    const found = await findBodies(clip, ['bad.yaml', ...names].map(model), files)
    expect(files.asked.size).toBe(60)
    expect(found).toHaveLength(59)
  })

  it('reads on until one binds, assemblies before prefabs', async () => {
    const changed: Record<string, string> = {}
    for (const name of names) changed[name] = 'clips: {}'
    changed['z.yaml'] = binds
    // Nearer to the clip than any assembly, and still after them.
    changed['m/p.prefab.yaml'] = `kind: prefab\nclips: {a: anims/a.anim.yaml}\n`
    const files = galleryFiles(changed)
    const all = ['m/p.prefab.yaml', ...names, 'z.yaml'].map(model)
    // The 71st assembly and the prefab share the second batch.
    expect(await findBodies(clip, all, files)).toEqual(['z.yaml', 'm/p.prefab.yaml'])
    changed['z.yaml'] = 'clips: {}'
    expect(await findBodies(clip, all, galleryFiles(changed))).toEqual(['m/p.prefab.yaml'])
  })
})
