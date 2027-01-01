// Every file a prefab names, and the files those name: the engine needs them to draw it, and an
// edit to one must show.

import type { ProjectFiles } from '../shared/projectFiles.ts'
import { meshHead } from './meshHead.ts'
import { assemblyEntries, prefabEntities } from './parts.ts'
import { readNamed, readNamedYaml, record, refFile, stampNamed } from './refs.ts'

type Follow =
  /** The picture needs it; `walk` also reads it for the files it names. */
  | 'stamp'
  | 'walk'
  /** Followed, but it never blocks the picture. */
  | 'optional'

const SHAPE: Readonly<Record<string, Follow>> = {
  'shape.assembly': 'walk',
  'shape.assembly_part.assembly': 'walk',
  // Only stamped: a prefab can name many large meshes.
  'shape.asset': 'stamp',
  'shape.voxel': 'walk',
}

const prefixed = (prefix: string, fields: Readonly<Record<string, Follow>>) =>
  Object.fromEntries(Object.entries(fields).map(([at, how]) => [`${prefix}${at}`, how]))

const COLLIDER: Readonly<Record<string, Follow>> = {
  'shape.mesh.path': 'stamp',
  'shape.compound.parts.*.shape.mesh.path': 'stamp',
}

/**
 * Component to the fields that name a file. Mirrors the engine's table, the test
 * `asset_path_fields_are_pinned` in `crates/ludion-components/src/lib.rs`.
 */
const FILE_FIELDS: Readonly<Record<string, Readonly<Record<string, Follow>>>> = {
  Sprite: { atlas: 'stamp', texture: 'stamp' },
  Mesh: SHAPE,
  MeshGrid: prefixed('legend.*.', SHAPE),
  Tilemap: { 'legend.*.atlas': 'stamp', 'legend.*.texture': 'stamp' },
  UiRect: { atlas: 'stamp', texture: 'stamp' },
  ParticleEmitter: { texture: 'stamp' },
  PostProcess: { 'lut.path': 'optional' },
  AudioEmitter: { sound: 'optional' },
  PathFollower: { path: 'optional' },
  LaneConstraint: { path: 'optional' },
  PatrolFollower: { route: 'optional' },
  CameraRig: {
    'rig.mode.track.path': 'optional',
    'state.base.mode.track.path': 'optional',
    'state.last_applied.mode.track.path': 'optional',
  },
  CameraZone: { 'rig.mode.track.path': 'optional' },
  PatternPlayer: { pattern: 'optional' },
  Volley: { pattern: 'optional' },
  Terrain: { source: 'stamp' },
  Decal: {
    'base_color_texture.path': 'stamp',
    'metallic_roughness_texture.path': 'stamp',
    'normal_texture.path': 'stamp',
  },
  Collider: COLLIDER,
  MeleeSwing: COLLIDER,
}

/** The strings at `path` below `value`; `*` stands for every key. */
function at(value: unknown, path: readonly string[]): string[] {
  if (path.length === 0) return typeof value === 'string' ? [value] : []
  if (typeof value !== 'object' || value === null) return []
  const [step, ...rest] = path
  const below =
    step === '*' ? Object.values(value) : [(value as Record<string, unknown>)[step]]
  return below.flatMap((item) => at(item, rest))
}

interface Named {
  /** As written. */
  readonly ref: string
  readonly how: Follow | 'prefab'
}

function componentFiles(components: Record<string, unknown>): Named[] {
  return Object.entries(components).flatMap(([component, value]) =>
    Object.entries(FILE_FIELDS[component] ?? {}).flatMap(([path, how]) =>
      at(value, path.split('.')).map((ref) => ({ ref, how })),
    ),
  )
}

const strings = (values: readonly unknown[]) =>
  values.filter((value): value is string => typeof value === 'string')

const needed = (refs: readonly unknown[], how: Follow = 'stamp'): Named[] =>
  strings(refs).map((ref) => ({ ref, how }))

const clipRefs = (clips: unknown) =>
  Object.values(record(clips) ?? {}).map((entry) => record(entry)?.clip ?? entry)

function inPrefab(value: Record<string, unknown>): Named[] {
  const entries = Array.isArray(value.entities) ? value.entities : []
  return [
    ...prefabEntities(value).flatMap(({ components }) => componentFiles(components)),
    ...entries.flatMap((entry) => {
      const { prefab, overrides } = record(entry) ?? {}
      // The overrides of a nested prefab are written beside it, as component values.
      const changed = Object.values(record(overrides) ?? {}).flatMap((part) =>
        componentFiles(record(part) ?? {}),
      )
      return [...(typeof prefab === 'string' ? [{ ref: prefab, how: 'prefab' as const }] : []), ...changed]
    }),
    ...needed(clipRefs(value.clips)),
  ]
}

/** The files a walked document names. */
function inside(value: Record<string, unknown>): Named[] {
  if (value.kind === 'prefab') return inPrefab(value)
  const palette = needed([record(value.palette)?.from])
  if (value.kind !== 'assembly') return palette
  return [
    ...palette,
    ...needed(assemblyEntries(value.parts).map((part) => part.file)),
    ...needed([value.mesh], 'walk'),
    ...needed(clipRefs(value.clips)),
  ]
}

/**
 * Stamps or reads every file below the prefab `file`, each once. Throws for the first one the
 * picture needs that is missing or broken, after all have been asked for.
 */
export async function prefabFiles(
  file: string,
  value: Record<string, unknown>,
  files: ProjectFiles,
): Promise<void> {
  const seen = new Set([file])
  const follow = async (from: string, named: readonly Named[]): Promise<void> => {
    const results = await Promise.allSettled(
      named.map(async ({ ref, how }) => {
        const name = refFile(from, ref)
        if (seen.has(name)) return
        seen.add(name)
        if (how === 'optional') await files.stamp(name).catch(() => {})
        else if (how === 'stamp') await stampNamed(files, name)
        // A mesh is scanned, never parsed whole.
        else if (name.endsWith('.mesh.yaml')) await follow(name, await meshNamed(files, name))
        else await follow(name, inside((await readNamedYaml(files, name)).value))
      }),
    )
    for (const result of results) if (result.status === 'rejected') throw result.reason
  }
  await follow(file, inPrefab(value))
}

async function meshNamed(files: ProjectFiles, name: string): Promise<Named[]> {
  return needed(meshHead(await readNamed(files, name)).textureFiles)
}
