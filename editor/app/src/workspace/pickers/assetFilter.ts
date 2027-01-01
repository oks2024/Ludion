// Which files a picker shows, and in what order.

import { kindLabel, type AssetRef } from '../assets.ts'

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' })

export function fitting(assets: readonly AssetRef[], kinds: readonly string[]): AssetRef[] {
  return assets.filter((asset) => kinds.length === 0 || kinds.includes(asset.kind))
}

export function folderOf(file: string): string {
  return file.slice(0, Math.max(0, file.lastIndexOf('/')))
}

/** The name a file goes by when the list does not have it. */
export function nameOf(path: string): string {
  const base = path.slice(path.lastIndexOf('/') + 1)
  return base.split('.')[0] || base
}

/** True when every word of `query` is somewhere in `text`. */
export function hasWords(text: string, query: string): boolean {
  const low = text.toLowerCase()
  return query
    .toLowerCase()
    .split(/\s+/)
    .every((word) => low.includes(word))
}

/** Those matching the query: names that start with it, then the recently used, then by name. */
export function searchAssets(
  assets: readonly AssetRef[],
  query: string,
  recent: readonly string[] = [],
): AssetRef[] {
  const typed = query.trim().toLowerCase()
  const age = new Map(recent.map((file, index) => [file, index]))
  const starts = (asset: AssetRef) => typed !== '' && asset.name.toLowerCase().startsWith(typed)
  return assets
    .filter((asset) =>
      hasWords(`${asset.name} ${folderOf(asset.file)} ${kindLabel(asset.kind)} ${asset.kind}`, typed),
    )
    .sort(
      (a, b) =>
        Number(starts(b)) - Number(starts(a)) ||
        (age.get(a.file) ?? recent.length) - (age.get(b.file) ?? recent.length) ||
        collator.compare(a.name, b.name) ||
        collator.compare(a.file, b.file),
    )
}

/** "voxel model or mesh", for sentences. */
export function kindsPhrase(kinds: readonly string[]): string {
  const names = kinds.map((kind) => {
    const label = kindLabel(kind)
    return label.startsWith('3D') ? label : label.toLowerCase()
  })
  if (names.length < 2) return names[0] ?? 'file'
  return `${names.slice(0, -1).join(', ')} or ${names.at(-1)}`
}

export const NO_PATH = 'Scenes cannot use this file where it is. Move it into the scenes folder.'

/** Why a field for `kinds` does not take the asset, or null when it does. */
export function refusalFor(asset: AssetRef, kinds: readonly string[]): string | null {
  if (kinds.length > 0 && !kinds.includes(asset.kind)) return `this needs a ${kindsPhrase(kinds)}`
  return asset.path === undefined ? NO_PATH : null
}
