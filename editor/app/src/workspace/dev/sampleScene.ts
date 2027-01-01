// The mockup's courtyard as the engine would answer it: component values in their wire shapes.

import type { EntityId } from '../store/types.ts'

export interface SampleEntity {
  id: EntityId
  components: Record<string, unknown>
}

type Vec = readonly [number, number, number]
type Components = Record<string, unknown>

const transform = (translation: Vec, rotation: Vec = [0, 0, 0], scale: Vec = [1, 1, 1]) => ({
  translation: [...translation],
  rotation: [...rotation],
  scale: [...scale],
})

const channel = (hex: string, at: number): number =>
  Math.round((Number.parseInt(hex.slice(at, at + 2), 16) / 255) * 1000) / 1000
const rgb = (hex: string) => [channel(hex, 1), channel(hex, 3), channel(hex, 5)]

const mesh = (shape: unknown, hex = '#ffffff', roughness = 0.85, emissive = 0) => ({
  shape,
  color: [...rgb(hex), 1],
  roughness,
  metallic: 0,
  emissive,
})

const voxel = (name: string) => mesh({ voxel: `voxels/${name}.voxel.yaml` })

const box = () => ({ shape: { box: { half_extents: [0.5, 0.5, 0.5] } }, body: 'static', sensor: false })
const ball = () => ({ shape: { sphere: { radius: 0.45 } }, body: 'kinematic', sensor: false })

const lamp = (hex: string, intensity: number, range: number) => ({
  color: rgb(hex),
  intensity,
  range,
  cast_shadows: true,
})

const round = (n: number) => Math.round(n * 1000) / 1000
const minus = (a: Vec, b: Vec): Vec => [round(a[0] - b[0]), round(a[1] - b[1]), round(a[2] - b[2])]

function builder() {
  const entities: SampleEntity[] = []
  const add = (name: string, components: Components, parent?: EntityId): EntityId => {
    const id = { index: entities.length, generation: 0 }
    entities.push({
      id,
      components: { Name: name, ...(parent && { Parent: { ...parent } }), ...components },
    })
    return id
  }
  const group = (name: string, parent?: EntityId) => add(name, { Transform: transform([0, 0, 0]) }, parent)
  return { entities, add, group }
}

export function courtyard(): SampleEntity[] {
  const { entities, add, group } = builder()

  const characters = group('Characters')
  const character = (name: string, at: Vec, yaw: number, extra: Components) =>
    add(
      name,
      {
        Transform: transform(at, [0, yaw, 0], [0.085, 0.085, 0.085]),
        Mesh: voxel('guard'),
        Collider: ball(),
        ...extra,
      },
      characters,
    )
  character('guard', [3.1, 0.05, 0.9], 0, {
    PatrolFollower: { route: 'paths/yard-loop.path.yaml', start: 0, paused: false },
  })
  character('smith', [-1.9, 0.05, -1.6], 200, {})

  const forge = group('Forge')
  const block = (name: string, at: Vec, scale: Vec, hex: string, roughness: number, glow = 0) =>
    add(name, { Transform: transform(at, [0, 0, 0], scale), Mesh: mesh('cube', hex, roughness, glow) }, forge)
  const base = block('forge-base', [-3.6, 0.55, -4.4], [2.4, 1.1, 1.3], '#4d3833', 0.95)
  entities[base.index]!.components.Collider = box()
  block('forge-hood', [-3.6, 2.5, -4.7], [1, 1, 1], '#423330', 0.95)
  block('forge-coals', [-3.6, 1.12, -4.35], [1, 1, 1], '#ff5914', 0.8, 3)
  add('forge-light', { Transform: transform([-3.6, 1.9, -3.5]), PointLight: lamp('#ff8033', 3.4, 8) }, forge)
  add(
    'forge-sparks',
    {
      Transform: transform([-3.6, 1.25, -4.3]),
      ParticleEmitter: {
        shape: 'disc',
        extent: [0.5, 0, 0.5],
        rate: 42,
        life: [0.6, 1.3],
        speed: [0.4, 1.2],
        gravity: -0.4,
        start_size: 0.05,
        end_size: 0.01,
      },
    },
    forge,
  )

  const props = group('Props')
  add('anvil', { Transform: transform([-1.5, 0, -2.6], [0, 25, 0]), Mesh: voxel('anvil') }, props)
  add('hammer', { Transform: transform([-0.55, 0, -2.35], [0, 70, 0]), Mesh: voxel('hammer') }, props)
  const crates: Vec[] = [[1.3, 0.45, -4.9], [2.3, 0.4, -5], [1.7, 1.2, -4.95]]
  crates.forEach((at, i) =>
    add(`crate-${i + 1}`, { Transform: transform(at), Mesh: mesh('cube', '#754d2b'), Collider: box() }, props),
  )
  const lanterns: [Vec, Vec][] = [
    [[3.2, 0, -2.6], [3.2, 1.35, -2.5]],
    [[-4.6, 0, 4], [-4.6, 1.35, 4.1]],
  ]
  lanterns.forEach(([at, light], i) => {
    const lantern = add(`lantern-${i + 1}`, { Transform: transform(at), Mesh: voxel('lantern') }, props)
    add(
      `lantern-light-${i + 1}`,
      { Transform: transform(minus(light, at)), PointLight: lamp('#ffbd6b', 1.5, 5) },
      lantern,
    )
  })
  const trees: Vec[] = [[-4.9, 0, 1.6], [4, 0, -4.4], [-5.3, 0, -3]]
  trees.forEach((at, i) =>
    add(`tree-${i + 1}`, { Transform: transform(at), Mesh: voxel('tree') }, props),
  )

  const walls = group('Walls')
  const wallAt: [string, Vec][] = [
    ['wall-north', [-1.2, 1.2, -6]],
    ['wall-west', [-6.4, 1.2, -1]],
    ['tower', [-6.4, 2.2, -6]],
    ['gate-post', [5, 1.6, -6]],
  ]
  for (const [name, at] of wallAt) {
    add(name, { Transform: transform(at), Mesh: mesh('cube', '#6b5e54', 0.92), Collider: box() }, walls)
  }

  const paving = group('Paving')
  for (let i = 0; i < 37; i++) {
    const at: Vec = [round(-4.5 + Math.floor(i / 6) * 1.5), 0.02, round(-4.5 + (i % 6) * 1.5)]
    add(`paving-${i + 1}`, { Transform: transform(at), Mesh: mesh('cube', '#6e6a61') }, paving)
  }

  add('ground', {
    Transform: transform([0, -0.5, 0], [0, 0, 0], [26, 1, 26]),
    Mesh: mesh('cube', '#4d4a45', 0.95),
    Collider: box(),
  })
  add('sun', {
    Transform: transform([6, 9, 5]),
    DirectionalLight: { direction: [-0.55, -0.62, -0.45], color: rgb('#ffa86b'), intensity: 0.95 },
    Environment: { sky_zenith: rgb('#1c2842'), sky_horizon: rgb('#63493f'), sky_ground: rgb('#2a2a30') },
    PostProcess: { exposure: 1, fog_density: 0.015 },
  })
  add('camera', {
    Transform: transform([6.082, 7.51, 9.334], [-31, 28.2, 15.8]),
    Camera: { projection: { type: 'perspective', fov_y_deg: 34 }, near: 0.1, far: 200 },
  })
  return entities
}

/** `count` objects in blocks of rows of cubes, three levels deep. */
export function largeScene(count: number): SampleEntity[] {
  const { entities, add, group } = builder()
  let block = group('Block 1')
  let row: EntityId | null = null
  for (let cube = 0; entities.length < count; cube++) {
    if (cube > 0 && cube % 240 === 0) {
      block = group(`Block ${cube / 240 + 1}`)
      continue
    }
    if (cube % 24 === 0 || row === null) {
      row = group(`Row ${Math.floor(cube / 24) + 1}`, block)
      continue
    }
    const at: Vec = [(cube % 24) * 1.5, 0.02, Math.floor(cube / 24) * 1.5]
    add(`cube-${cube}`, { Transform: transform(at), Mesh: mesh('cube', '#6e6a61') }, row)
  }
  return entities
}
