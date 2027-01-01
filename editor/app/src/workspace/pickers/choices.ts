// The cards of an asset popup.

import { kindLabel, type AssetRef } from '../assets.ts'
import type { IconName } from '../ui/index.ts'
import { fitting, hasWords, searchAssets } from './assetFilter.ts'

/** A choice that is not a file, such as a built-in shape. */
export interface ExtraChoice {
  readonly value: string
  readonly label: string
  readonly icon?: IconName
}

export type Choice =
  | { readonly type: 'none' }
  | { readonly type: 'extra'; readonly extra: ExtraChoice }
  | { readonly type: 'asset'; readonly asset: AssetRef }

export interface ChoiceQuery {
  assets: readonly AssetRef[]
  kinds: readonly string[]
  /** The kind chip in force, or null for all. */
  chip: string | null
  query: string
  recent: readonly string[]
  extras: readonly ExtraChoice[]
  mayBeEmpty: boolean
}

export function choices({ assets, kinds, chip, query, recent, extras, mayBeEmpty }: ChoiceQuery): Choice[] {
  const found = searchAssets(fitting(assets, chip ? [chip] : kinds), query, recent)
  const typed = query.trim()
  return [
    ...(mayBeEmpty && typed === '' ? [{ type: 'none' } as const] : []),
    ...(chip === null ? extras : [])
      .filter((extra) => hasWords(extra.label, typed))
      .map((extra) => ({ type: 'extra', extra }) as const),
    ...found.map((asset) => ({ type: 'asset', asset }) as const),
  ]
}

/** What the field would hold; undefined for a file no scene can name. */
export function choiceValue(choice: Choice): string | null | undefined {
  if (choice.type === 'none') return null
  return choice.type === 'extra' ? choice.extra.value : choice.asset.path
}

export function choiceKey(choice: Choice): string {
  if (choice.type === 'none') return 'none'
  return choice.type === 'extra' ? `extra:${choice.extra.value}` : `asset:${choice.asset.file}`
}

export function choiceName(choice: Choice): string {
  if (choice.type === 'none') return 'None'
  return choice.type === 'extra' ? choice.extra.label : choice.asset.name
}

export function choiceKind(choice: Choice): string {
  return choice.type === 'asset' ? kindLabel(choice.asset.kind) : ''
}
