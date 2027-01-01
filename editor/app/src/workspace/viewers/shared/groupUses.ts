// What `asset.uses` answers, as the lines of "Used by".

interface EntityRef {
  readonly index: number
  readonly generation: number
}

/** The result of `asset.uses`. */
export interface UsesResult {
  readonly files: readonly { readonly file: string; readonly pointers: readonly string[] }[]
  readonly entities: readonly {
    readonly entity: EntityRef
    readonly component: string
    readonly pointer: string
  }[]
  readonly complete: boolean
}

interface KnownAsset {
  readonly file: string
  readonly kind: string
  readonly name: string
}

export type UseLine =
  | { readonly kind: 'object'; readonly key: string; readonly label: string; readonly entity: EntityRef }
  | { readonly kind: 'scene' | 'file'; readonly key: string; readonly label: string; readonly file: string }

export interface UseGroups {
  readonly groups: readonly { readonly title: string; readonly lines: readonly UseLine[] }[]
  /** Lines left out. */
  readonly more: number
}

const MAX_LINES = 20

export const entityKey = (entity: EntityRef): string => `${entity.index}:${entity.generation}`

/** `names` is by `entityKey`; `openScene` is relative to the project folder, '' when none is open. */
export function groupUses(
  result: UsesResult,
  names: ReadonlyMap<string, string>,
  openScene: string,
  assets: readonly KnownAsset[],
): UseGroups {
  const byFile = new Map(assets.map((asset) => [asset.file, asset]))
  const objects = new Map<string, UseLine>()
  for (const { entity } of result.entities) {
    const key = entityKey(entity)
    const label = names.get(key) ?? `Object ${entity.index}`
    objects.set(key, { kind: 'object', key, label, entity })
  }
  const scenes: UseLine[] = []
  const others: UseLine[] = []
  for (const { file } of result.files) {
    const asset = byFile.get(file)
    const label = asset?.name ?? file.slice(file.lastIndexOf('/') + 1)
    if (asset?.kind !== 'scene') others.push({ kind: 'file', key: file, label, file })
    else if (file !== openScene || objects.size === 0) {
      scenes.push({ kind: 'scene', key: file, label, file })
    }
  }

  let room = MAX_LINES
  let more = 0
  const groups = [
    { title: 'In this scene', lines: [...objects.values()] },
    { title: 'Scenes', lines: scenes },
    { title: 'Other files', lines: others },
  ].flatMap(({ title, lines }) => {
    const shown = lines.slice(0, room)
    room -= shown.length
    more += lines.length - shown.length
    return shown.length > 0 ? [{ title, lines: shown }] : []
  })
  return { groups, more }
}
