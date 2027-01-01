// What a designer reads for the fields of the engine's common components, by
// `Component.field.path`: list, map and optional levels add nothing to a path, and an option is
// `path=value`.

import type { FieldNode, Option } from './model.ts'
import { CAMERA_TEXTS } from './texts.camera.ts'
import { GAMEPLAY_TEXTS } from './texts.gameplay.ts'
import { INTERFACE_TEXTS } from './texts.interface.ts'
import { WORLD_TEXTS } from './texts.world.ts'

/** The help, or a label with it where the derived label will not do. */
export type Text = string | readonly [label: string, help: string]

export const TEXTS: Readonly<Record<string, Text>> = {
  ...WORLD_TEXTS,
  ...CAMERA_TEXTS,
  ...GAMEPLAY_TEXTS,
  ...INTERFACE_TEXTS,
}

/** Paths that hold the same settings as another, which has the words. */
const ALIASES: readonly (readonly [RegExp, string])[] = [
  [/^MeshGrid\.legend\./, 'Mesh.'],
  [/^Collider\.shape(\.parts\.shape)+/, 'Collider.shape'],
  [/^CameraZone\.rig\b/, 'CameraRig.rig'],
  [/^Decal\.(normal|metallic_roughness)_texture\./, 'Decal.base_color_texture.'],
  [/^(UiText|UiShape)\.anchor\b/, 'UiRect.anchor'],
]

export function textFor(path: string): { label?: string; help: string } | null {
  const key = ALIASES.reduce((now, [from, to]) => now.replace(from, to), path)
  const text = Object.hasOwn(TEXTS, key) ? TEXTS[key] : undefined
  if (text === undefined) return null
  return typeof text === 'string' ? { help: text } : { label: text[0], help: text[1] }
}

/** A form with the table's words; what the table does not name keeps the derived ones. */
export function applyTexts(nodes: readonly FieldNode[], component: string): FieldNode[] {
  return nodes.map((node) =>
    worded(node, node.pointer === '' ? component : `${component}.${node.pointer.slice(1)}`),
  )
}

function worded(node: FieldNode, path: string): FieldNode {
  const own = { ...node, ...textFor(path) }
  const below = (child: FieldNode) => worded(child, `${path}.${child.pointer.split('/').pop()}`)
  const options = (list: readonly Option[]) =>
    list.map((option) => ({ ...option, ...textFor(`${path}=${option.value}`) }))
  // A list item, a map value and a switched-on value are at their holder's path.
  const same = (child: FieldNode) => ({ ...worded(child, path), label: child.label, help: child.help })
  switch (own.kind) {
    case 'choice':
      return { ...own, options: options(own.options) }
    case 'variant':
      return { ...own, options: options(own.options), fields: own.fields.map(below) }
    case 'group':
      return { ...own, fields: own.fields.map(below) }
    case 'list':
      return { ...own, items: own.items.map(same) }
    case 'map':
      return { ...own, entries: own.entries.map((e) => ({ ...e, node: same(e.node) })) }
    case 'optional':
      return { ...own, inner: own.inner && same(own.inner) }
    default:
      return own
  }
}
