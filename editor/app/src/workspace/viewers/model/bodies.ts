// Which models can show a clip that is opened by itself.

import { besideFile, type ProjectFiles } from '../shared/projectFiles.ts'
import { readYaml } from '../shared/yaml.ts'
import { clipRef } from './clips.ts'
import { prefabEntities } from './parts.ts'
import { record } from './refs.ts'
import type { AssetRef } from './types.ts'

const BATCH = 60

/** Whether the model `file` shows the clip `clipFile`. Throws when its text does not parse. */
export function bindsClip(file: string, text: string, clipFile: string): boolean {
  const { value } = readYaml(text, file)
  if (value.kind === 'prefab') {
    // A prefab's own clips do not show when its first part is an assembly, or it has bones.
    const entities = prefabEntities(value)
    const root = record(record(entities[0]?.components.Mesh)?.shape)?.assembly
    if (root !== undefined || entities.some((e) => e.components.SkinBone !== undefined)) {
      return false
    }
  }
  return Object.values(record(value.clips) ?? {}).some((entry) => {
    const ref = clipRef(entry)
    return ref !== null && besideFile(file, ref) === clipFile
  })
}

const compare = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0)

/** Nearest folder first (the most leading folders in common), then by name. */
export function orderBodies(clipFile: string, files: readonly string[]): string[] {
  const home = clipFile.split('/').slice(0, -1)
  const shared = (file: string) => {
    const folders = file.split('/').slice(0, -1)
    let n = 0
    while (n < folders.length && folders[n] === home[n]) n++
    return n
  }
  const name = (file: string) => file.slice(file.lastIndexOf('/') + 1)
  return [...files].sort(
    (a, b) => shared(b) - shared(a) || compare(name(a), name(b)) || compare(a, b),
  )
}

/**
 * Assemblies first, then prefabs, each nearest first. Read in batches: the answer is all that bind
 * in the first batch in which one does.
 */
export async function findBodies(
  clipFile: string,
  candidates: readonly AssetRef[],
  files: ProjectFiles,
): Promise<string[]> {
  const ordered = ['assembly', 'prefab'].flatMap((wanted) =>
    orderBodies(
      clipFile,
      candidates.filter(({ kind }) => kind === wanted).map(({ file }) => file),
    ),
  )
  for (let from = 0; from < ordered.length; from += BATCH) {
    const read = ordered.slice(from, from + BATCH)
    const binds = await Promise.all(
      read.map(async (file) => {
        try {
          return bindsClip(file, await files.readText(file), clipFile)
        } catch {
          return false
        }
      }),
    )
    const found = read.filter((_, i) => binds[i])
    if (found.length > 0) return found
  }
  return []
}
