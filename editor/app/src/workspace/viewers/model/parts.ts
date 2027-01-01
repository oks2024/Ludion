// The part tree of an assembly, a prefab or a skeleton, as one flat list in tree order.

import { partTree, type AssemblyPart, type PartNode } from '../../../editor/voxel/assembly.ts'
import type { ProjectFiles } from '../shared/projectFiles.ts'
import { FileError } from '../shared/watchedFile.ts'
import { readNamedYaml, record, refFile, vec3 } from './refs.ts'
import type { ModelPart } from './types.ts'

const flatten = (nodes: readonly PartNode[]): PartNode[] =>
  nodes.flatMap((node) => [node, ...flatten(node.children)])

export function partLabel(name: string): string {
  const words = name.split(/[-_]/)
  const side = words.length > 1 ? { l: 'left', r: 'right' }[words.at(-1) as 'l' | 'r'] : undefined
  return side === undefined ? words.join(' ') : `${words.slice(0, -1).join(' ')}, ${side}`
}

/** One item of a tree whose parents are positions in the same list. */
export interface IndexedPart {
  readonly name: string
  readonly parent: number | null
  readonly draws: boolean
}

/** A parent that is missing or in a loop makes a root. */
export function indexedParts(items: readonly IndexedPart[]): ModelPart[] {
  // The assembly's tree builder, with positions standing in for names.
  const tree = partTree(
    items.map(({ parent }, index) => ({
      name: String(index),
      file: '',
      parent: parent === null ? null : String(parent),
      place: [0, 0, 0],
      pivot: [0, 0, 0],
      mirrorX: false,
    })),
  )
  return flatten(tree).map(({ index, depth }) => {
    const { name, draws } = items[index]
    return { name, label: partLabel(name), depth, draws }
  })
}

async function partSize(files: ProjectFiles, name: string) {
  const yaml = await readNamedYaml(files, name)
  const size = vec3(yaml.value.size)
  if (size === null) {
    throw new FileError(
      'This part does not say how big it is. Give it its three lengths in cells, then save.',
      { file: name, line: yaml.lineOf(['size']), detail: '`size` must be three numbers' },
    )
  }
  return size
}

/** The `parts:` of an assembly, as `partTree` takes them. */
export function assemblyEntries(value: unknown): AssemblyPart[] {
  return (Array.isArray(value) ? value : []).map((entry) => {
    const part = record(entry) ?? {}
    return {
      name: String(part.name ?? ''),
      file: typeof part.file === 'string' ? part.file : '',
      parent: typeof part.parent === 'string' ? part.parent : null,
      place: vec3(part.place) ?? [0, 0, 0],
      pivot: vec3(part.pivot) ?? [0, 0, 0],
      mirrorX: part.mirror === 'x',
    }
  })
}

/** `value` is the `parts:` of the assembly `file`. */
export async function assemblyParts(
  file: string,
  value: unknown,
  files: ProjectFiles,
): Promise<ModelPart[]> {
  const entries = assemblyEntries(value)
  const partFiles = entries.map((part) => refFile(file, part.file))
  const sizes = new Map(
    await Promise.all(
      [...new Set(partFiles)].map(async (name) => [name, await partSize(files, name)] as const),
    ),
  )
  return flatten(partTree(entries)).map(({ part, index, depth }) => {
    const [sx, , sz] = sizes.get(partFiles[index])!
    const [px, py, pz] = part.pivot
    return {
      name: part.name,
      label: partLabel(part.name),
      depth,
      draws: true,
      // `0 - py`, so that no pivot gives 0 and not -0.
      offset: [sx / 2 - (part.mirrorX ? sx - px : px), 0 - py, sz / 2 - pz],
    }
  })
}

/** The entities of a prefab document. */
export function prefabEntities(value: Record<string, unknown>) {
  const entities = Array.isArray(value.entities) ? value.entities : []
  return entities.map((entry, index) => {
    const entity = record(entry) ?? {}
    return {
      name: typeof entity.name === 'string' ? entity.name : `part ${index + 1}`,
      components: record(entity.components) ?? {},
      nested: typeof entity.prefab === 'string',
    }
  })
}

export function prefabParts(value: Record<string, unknown>): ModelPart[] {
  return indexedParts(
    prefabEntities(value).map(({ name, components, nested }) => {
      const parent = record(components.Parent)?.index
      return {
        name,
        parent: typeof parent === 'number' ? parent : null,
        draws: nested || components.Mesh !== undefined,
      }
    }),
  )
}
