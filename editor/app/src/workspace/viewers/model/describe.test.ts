import { describe, expect, it } from 'vitest'
import { findBodies } from './bodies.ts'
import { describeModel, type DescribeContext } from './describe.ts'
import { galleryFiles, type TestFiles } from './testFiles.ts'
import type { AssetRef } from './types.ts'

const asset = (kind: string, file: string, path: string | undefined = file): AssetRef => ({
  file,
  path,
  kind,
  name: file.slice(file.lastIndexOf('/') + 1).split('.')[0],
})

const context: DescribeContext = {
  placedBy: async () => [],
  bodies: async () => [],
  body: null,
  toContentPath: (file) => file,
}

async function read(
  of: AssetRef,
  files: TestFiles = galleryFiles(),
  more: Partial<DescribeContext> = {},
) {
  return describeModel(of, await files.readText(of.file), files, { ...context, ...more })
}

const HUMANOID = 'voxels/humanoid.assembly.yaml'

describe('voxel assemblies', () => {
  it('reads the parts, the clips and their events', async () => {
    const files = galleryFiles()
    const model = await read(asset('assembly', HUMANOID), files)
    expect(model.typeLabel).toBe('Voxel character')
    expect(model.subject).toEqual({ kind: 'mesh', mesh: { shape: { assembly: HUMANOID } } })
    expect(model.cells).toEqual([8, 16, 2])
    expect(model.partsKind).toBe('assembly')
    expect(model.parts[0]).toMatchObject({ name: 'torso', depth: 0, draws: true })
    expect(model.parts.find((p) => p.name === 'lower-arm-l')).toMatchObject({
      label: 'lower arm, left',
      depth: 2,
    })
    const walk = model.clips.find((clip) => clip.name === 'walk')
    expect(walk).toEqual({
      name: 'walk',
      file: 'voxels/anims/humanoid-walk.anim.yaml',
      length: 1,
      loops: true,
      events: [
        { time: 0, name: 'foot_l' },
        { time: 0.5, name: 'foot_r' },
      ],
    })
    expect(model.colours.length).toBeGreaterThan(0)
    expect(new Set(model.reload)).toEqual(files.asked)
    expect(model.reload).toContain('voxels/parts/ragdoll-torso.part.yaml')
  })

  it('reads another character of the same parts', async () => {
    const model = await read(asset('assembly', 'voxels/guard.assembly.yaml'))
    expect(model.parts).toHaveLength(10)
    expect(model.clips.map((c) => c.name)).toEqual(['carry', 'idle', 'lean', 'run', 'walk'])
  })

  it('sets a mirrored part from its other side', async () => {
    const pivot = '    pivot: [1.0, 2.0, 0.0]'
    const part = (name: string) => [`  - name: ${name}`, '    file: p.part.yaml', pivot]
    // The part readers take block lists only.
    const text = ['parts:', ...part('l'), ...part('r'), '    mirror: x']
      .join('\n')
      .replaceAll(pivot, '    pivot:\n      - 1.0\n      - 2.0\n      - 0.0')
    const files = galleryFiles({
      'a.assembly.yaml': text,
      'p.part.yaml': 'size:\n  - 6\n  - 4\n  - 2\n',
    })
    const model = await read(asset('assembly', 'a.assembly.yaml'), files)
    expect(model.typeLabel).toBe('Voxel assembly')
    expect(model.parts.map((p) => p.offset)).toEqual([
      [2, -2, 1],
      [-2, -2, 1],
    ])
  })

  it('names a part file that is missing, and has asked for it', async () => {
    const part = 'voxels/parts/ragdoll-head.part.yaml'
    const files = galleryFiles({ [part]: null })
    await expect(read(asset('assembly', HUMANOID), files)).rejects.toMatchObject({
      name: 'FileError',
      file: part,
      detail: `no ${part}`,
    })
    expect(files.asked).toContain(part)
  })

  it('names a clip file that is broken, with the line', async () => {
    const clip = 'voxels/anims/humanoid-walk.anim.yaml'
    const files = galleryFiles({ [clip]: 'format: 1\nduration: [\n' })
    await expect(read(asset('assembly', HUMANOID), files)).rejects.toMatchObject({
      file: clip,
      line: expect.any(Number),
    })
  })

  it('says which line of the document is wrong', async () => {
    const files = galleryFiles({ [HUMANOID]: 'format: 1\nname: "a\n' })
    await expect(read(asset('assembly', HUMANOID), files)).rejects.toMatchObject({
      file: HUMANOID,
      line: expect.any(Number),
    })
  })
})

describe('comments after values', () => {
  it('change nothing in an assembly', async () => {
    const text = [
      'kind: assembly',
      'palette:',
      '  A: # skin',
      '    color: "#ff0000" # red',
      '    roughness: 0.5 # matt',
      'parts:',
      '  - name: torso # the body',
      '    file: p.part.yaml # its grid',
      '  - name: arm',
      '    file: p.part.yaml',
      '    parent: torso # hangs here',
      '    pivot:',
      '      - 1.0 # shoulder',
      '      - 2.0',
      '      - 0.0',
      '    mirror: x # the other side',
    ].join('\n')
    const files = galleryFiles({
      'a.assembly.yaml': text,
      'p.part.yaml': 'size:\n  - 6 # wide\n  - 4\n  - 2\n',
    })
    const model = await read(asset('assembly', 'a.assembly.yaml'), files)
    expect(model.parts.map((p) => [p.name, p.depth, p.offset])).toEqual([
      ['torso', 0, [3, 0, 1]],
      ['arm', 1, [-2, -2, 1]],
    ])
    expect(model.colours).toEqual([{ css: 'rgb(255, 0, 0)', title: 'A · #ff0000 · roughness 0.5' }])
  })

  it('change nothing in a voxel model or a placing scene', async () => {
    const files = galleryFiles({
      'v.voxel.yaml': 'size:\n  - 1 # w\n  - 2\n  - 3\nscale: 0.5 # half\npalette:\n  A:\n    color:\n      - 1.0 # r\n      - 0.0\n      - 0.0\n      - 1.0\n',
      's.yaml': 'entities:\n  - components:\n      Mesh:\n        shape:\n          asset: meshes/crystal.mesh.yaml # the gem\n        metallic: 1.0\n',
    })
    const voxel = await read(asset('voxel', 'v.voxel.yaml'), files)
    expect([voxel.cells, voxel.cellSize, voxel.colours[0].css]).toEqual([
      [1, 2, 3],
      0.5,
      'rgb(255, 0, 0)',
    ])
    const mesh = await read(asset('mesh', 'meshes/crystal.mesh.yaml'), files, {
      placedBy: async () => ['s.yaml'],
    })
    expect(mesh.subject).toMatchObject({ mesh: { metallic: 1 } })
  })

  it('give a part without a size its line, in plain words', async () => {
    const files = galleryFiles({
      'a.assembly.yaml': 'parts:\n  - name: a\n    file: p.part.yaml\n',
      'p.part.yaml': 'kind: part\nsize: 4\n',
    })
    await expect(read(asset('assembly', 'a.assembly.yaml'), files)).rejects.toMatchObject({
      file: 'p.part.yaml',
      line: 2,
      message: expect.not.stringContaining('`'),
      detail: expect.stringContaining('size'),
    })
  })
})

describe('skinned characters', () => {
  const file = 'characters/mannequin.assembly.yaml'

  it('plays a clip at the speed and with the events of its binding', async () => {
    const model = await read(asset('assembly', file))
    expect(model.typeLabel).toBe('Skinned character')
    const run = model.clips.find((c) => c.name === 'run')!
    expect(run.length).toBeCloseTo(0.8 / 1.2)
    expect(run.events.map((e) => e.name)).toEqual(['foot_l', 'foot_r'])
    expect(run.events[0].time).toBeCloseTo(0.1 / 1.2)
  })

  it('takes its parts from the joints of the mesh', async () => {
    const model = await read(asset('assembly', file))
    expect(model.partsKind).toBe('joints')
    expect(model.parts).toHaveLength(11)
    expect(model.parts[0]).toMatchObject({ name: 'pelvis', depth: 0, draws: false })
    expect(model.parts[1]).toMatchObject({ name: 'torso', depth: 1 })
    expect(model.parts[2]).toMatchObject({ name: 'head', depth: 2 })
  })
})

describe('voxel models', () => {
  it('takes colours from a palette file, with its own overrides', async () => {
    const files = galleryFiles()
    const model = await read(asset('voxel', 'voxels/hammer.voxel.yaml'), files)
    expect(model.typeLabel).toBe('Voxel model')
    expect(model.cells).toEqual([7, 10, 3])
    expect(model.cellSize).toBe(0.0625)
    expect(model.colours).toHaveLength(4)
    expect(model.colours.map((c) => c.title)).toContain('W · #5c3820 · roughness 0.55')
    expect(model.reload).toContain('voxels/smith.palette.yaml')
  })

  it('cannot be shown without a content path', async () => {
    const model = await read({ ...asset('voxel', 'voxels/anvil.voxel.yaml'), path: undefined })
    expect(model.subject).toBeNull()
    expect(model.why).toBe('No scene can use this file, so it cannot be shown.')
  })
})

describe('meshes', () => {
  const crate = 'meshes/kit/crate.mesh.yaml'

  it('counts without a scene that places it', async () => {
    const model = await read(asset('mesh', crate))
    expect(model.typeLabel).toBe('Mesh')
    expect(model.subject).toEqual({ kind: 'mesh', mesh: { shape: { asset: crate } } })
    expect(model.partsKind).toBe('none')
    expect(model.rows.map((r) => r.label)).toEqual(['Triangles', 'Textures', 'Joints'])
    expect(Number(model.rows[0].value)).toBeGreaterThan(0)
  })

  it('takes the Mesh of the first scene that places it', async () => {
    const file = 'meshes/crystal.mesh.yaml'
    const model = await read(asset('mesh', file), galleryFiles(), {
      placedBy: async () => ['gone.yaml', 'lights.yaml', 'mesh-asset.yaml'],
    })
    expect(model.subject).toMatchObject({
      kind: 'mesh',
      mesh: { shape: { asset: file }, color: [0.45, 0.75, 0.9, 1] },
    })
    expect(model.reload).toEqual([file])
  })

  it('names the textures and follows their pictures', async () => {
    const files = galleryFiles()
    const model = await read(asset('mesh', 'meshes/cutout-flap.mesh.yaml'), files)
    expect(model.rows[1].value).toBe('colour')
    expect(model.reload).toContain('assets/cutout-sheet.png')
  })
})

describe('prefabs', () => {
  const arm = 'prefabs/arm/arm.prefab.yaml'

  it('reads the parts as a tree and its own clips', async () => {
    const model = await read(asset('prefab', arm))
    expect(model.subject).toEqual({ kind: 'prefab', path: arm })
    expect(model.parts.map((p) => [p.name, p.depth])).toEqual([
      ['base', 0],
      ['upper', 1],
      ['lower', 2],
      ['hand', 3],
    ])
    expect(model.clips.map((c) => c.name)).toEqual(['curl', 'reach', 'swing', 'tilt'])
    expect(model.emitters).toEqual([])
  })

  it('follows the meshes of an imported prefab', async () => {
    const model = await read(asset('prefab', 'prefabs/hinge/model.prefab.yaml'))
    expect(model.parts.map((p) => p.name)).toEqual(['base', 'lid', 'latch'])
    expect(model.clips.map((c) => c.name)).toEqual(['open', 'snap'])
    expect(model.reload).toContain('prefabs/hinge/meshes/lid.mesh.yaml')
  })

  it('says to import or sync when a mesh is missing', async () => {
    const lid = 'prefabs/hinge/meshes/lid.mesh.yaml'
    const files = galleryFiles({ [lid]: null })
    await expect(read(asset('prefab', 'prefabs/hinge/model.prefab.yaml'), files)).rejects.toThrow(
      `The file ${lid} is missing. Import or sync the project's models, then open this again.`,
    )
    expect(files.asked).toContain('prefabs/hinge/meshes/latch.mesh.yaml')
  })

  it('follows what the assembly of its first part names', async () => {
    const files = galleryFiles({
      'p.prefab.yaml': `kind: prefab\nentities:\n  - components: {Mesh: {shape: {assembly: ${HUMANOID}}}}\n`,
    })
    const model = await read(asset('prefab', 'p.prefab.yaml'), files)
    expect(model.reload).toContain('voxels/parts/ragdoll-head.part.yaml')
    expect(model.reload).toContain('voxels/anims/humanoid-walk.anim.yaml')
  })

  it('stands still when its parts drive bones', async () => {
    const model = await read(asset('prefab', 'prefabs/mannequin-ragdoll.prefab.yaml'))
    expect(model.clips).toEqual([])
    expect(model.subject).not.toBeNull()
  })

  it('takes the clips of the assembly its first part draws, and lists emitters', async () => {
    const text = [
      'kind: prefab',
      'clips: {spin: clips/spin.anim.yaml}',
      'entities:',
      '  - name: body',
      `    components: {Mesh: {shape: {assembly: ${HUMANOID}}}}`,
      '  - name: smoke',
      '    components: {ParticleEmitter: {}, Parent: {index: 0}}',
      '  - name: sparks',
      '    components: {ParticleEmitter: {}, Parent: {index: 9}}',
    ].join('\n')
    const model = await read(asset('prefab', 'p.prefab.yaml'), galleryFiles({ 'p.prefab.yaml': text }))
    expect(model.clips.map((c) => c.name)).toContain('walk')
    expect(model.emitters).toEqual(['smoke', 'sparks'])
    expect(model.parts.map((p) => [p.name, p.depth, p.draws])).toEqual([
      ['body', 0, true],
      ['smoke', 1, false],
      ['sparks', 0, false],
    ])
  })

  it("cannot be shown from outside the scenes' folder", async () => {
    const model = await read(asset('prefab', arm, `../${arm}`))
    expect(model.subject).toBeNull()
    expect(model.why).toMatch(/outside the folder/)
    expect(model.parts).toHaveLength(4)
  })
})

describe('animations', () => {
  const clip = 'voxels/anims/humanoid-walk.anim.yaml'
  const models = [
    asset('prefab', 'prefabs/arm/arm.prefab.yaml'),
    asset('assembly', HUMANOID),
    asset('assembly', 'voxels/guard.assembly.yaml'),
    asset('assembly', 'characters/mannequin.assembly.yaml'),
    asset('voxel', 'voxels/anvil.voxel.yaml'),
  ]
  const bodies = async (file: string) => findBodies(file, models, galleryFiles())

  it('is shown on the first model that binds it', async () => {
    expect(await bodies(clip)).toEqual(['voxels/guard.assembly.yaml', HUMANOID])
    const files = galleryFiles()
    const model = await read(asset('animation', clip), files, { bodies })
    expect(model.typeLabel).toBe('Animation')
    expect(model.subject).toEqual({
      kind: 'mesh',
      mesh: { shape: { assembly: 'voxels/guard.assembly.yaml' } },
    })
    expect(model.clips.map((c) => c.name)).toEqual(['walk'])
    expect(model.reload).toContain(clip)
  })

  it('is shown on the chosen model', async () => {
    const model = await read(asset('animation', clip), galleryFiles(), { bodies, body: HUMANOID })
    expect(model.subject).toMatchObject({ mesh: { shape: { assembly: HUMANOID } } })
  })

  it('keeps its facts when no model uses it', async () => {
    const model = await read(asset('animation', clip))
    expect(model.subject).toBeNull()
    expect(model.why).toBe(
      'No model in this project uses this animation, so there is nothing to show it on.',
    )
    expect(model.rows).toEqual([
      { label: 'Length', value: '1 s' },
      { label: 'Repeats', value: 'Yes' },
    ])
  })
})
