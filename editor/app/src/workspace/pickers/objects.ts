// The open scene's objects as the object picker reads them.

import { entityKey } from '../store/selection.ts'
import type { EntityId } from '../store/types.ts'
import type { IconName } from '../ui/index.ts'
import { hasWords } from './assetFilter.ts'

export interface ObjectInfo {
  readonly id: EntityId
  readonly name: string | null
  /** Those of the asked components the object has. */
  readonly components: readonly string[]
}

export interface ObjectSource {
  /** Every object; `include` is the `include` of `query.entities`. */
  list(include: readonly string[]): Promise<readonly ObjectInfo[]>
  /** Called when objects were added, removed or renamed; returns the undo. */
  watch(listener: () => void): () => void
}

const ICONS: readonly (readonly [string, IconName])[] = [
  ['Camera', 'camera'],
  ['DirectionalLight', 'sun'],
  ['PointLight', 'bulb'],
  ['SpotLight', 'bulb'],
  ['ParticleEmitter', 'spark'],
  ['AudioEmitter', 'sound'],
  ['Sprite', 'image'],
  ['PrefabInstance', 'prefab'],
]

export function objectInclude(needs: readonly string[]): string[] {
  return [...new Set(['Name', ...needs, ...ICONS.map(([component]) => component)])]
}

/** Reads the `entities` of a `query.entities` reply; anything malformed is skipped. */
export function objectsFrom(body: unknown): ObjectInfo[] {
  const { entities } = (body ?? {}) as { entities?: unknown }
  if (!Array.isArray(entities)) return []
  return entities.flatMap((match: { entity?: EntityId; components?: Record<string, unknown> }) => {
    if (typeof match?.entity?.index !== 'number') return []
    const components = match.components ?? {}
    const name = typeof components.Name === 'string' ? components.Name : null
    return [{ id: match.entity, name, components: Object.keys(components) }]
  })
}

export function objectName(object: Pick<ObjectInfo, 'id' | 'name'>): string {
  return object.name ?? `Object ${object.id.index}`
}

export function objectIcon(components: readonly string[]): IconName {
  return ICONS.find(([component]) => components.includes(component))?.[1] ?? 'cube'
}

export function findObject(objects: readonly ObjectInfo[], id: EntityId): ObjectInfo | undefined {
  const key = entityKey(id)
  return objects.find((object) => entityKey(object.id) === key)
}

/** `AudioEmitter` reads "audio emitter". */
function plain(component: string): string {
  return component.replace(/([a-z0-9])([A-Z])/g, '$1 $2').toLowerCase()
}

export function needsPhrase(needs: readonly string[]): string {
  return needs.map((component) => `a ${plain(component)}`).join(' and ')
}

/** Why the object cannot be picked, or null when it can. */
export function refusalOf(object: ObjectInfo | undefined, needs: readonly string[]): string | null {
  if (!object) return 'That object is gone. Click another one.'
  const lacks = needs.filter((component) => !object.components.includes(component))
  if (lacks.length === 0) return null
  return `“${objectName(object)}” does not have ${needsPhrase(lacks)}. Click an object that does, or press Escape to stop.`
}

/** Those whose name has every word, by name. */
export function searchObjects(objects: readonly ObjectInfo[], query: string): ObjectInfo[] {
  const collator = new Intl.Collator(undefined, { numeric: true })
  return objects
    .filter((object) => hasWords(objectName(object), query.trim()))
    .sort((a, b) => collator.compare(objectName(a), objectName(b)))
}
