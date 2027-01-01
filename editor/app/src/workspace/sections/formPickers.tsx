// The `pickers` of a `SchemaForm`: files, objects and names of things.

import type { EntityId } from '../../editor/undo'
import type { FieldNode, Pickers, ValueSource } from '../fields/index.ts'
import { AssetPicker } from '../pickers/AssetPicker.tsx'
import { ObjectPicker } from '../pickers/ObjectPicker.tsx'
import type { ObjectSource } from '../pickers/objects.ts'
import type { AssetSource } from '../pickers/source.ts'
import { entityKey } from '../store/selection.ts'

/** The names a field may hold; `undefined` or none leaves its text box. */
export type NameSource = (source: ValueSource, node: FieldNode) => readonly string[] | undefined

export interface FormSources {
  readonly assets: AssetSource
  readonly objects: ObjectSource
  readonly names: NameSource
  /** The objects being edited, for a field that may not point at its own object. */
  readonly self: () => readonly EntityId[]
}

/** `objects` without those being edited: one source per selection, as their lists are kept by it. */
function withoutSelf(objects: ObjectSource, self: FormSources['self']): () => ObjectSource {
  const made = new Map<string, ObjectSource>()
  return () => {
    const edited = new Set(self().map(entityKey))
    const key = [...edited].join()
    let source = made.get(key)
    if (source === undefined) {
      source = {
        list: async (include) => (await objects.list(include)).filter((o) => !edited.has(entityKey(o.id))),
        watch: (listener) => objects.watch(listener),
      }
      made.set(key, source)
    }
    return source
  }
}

/** Keep the result: a new one draws every row again, which is also how new names show. */
export function createFormPickers({ assets, objects, names, self }: FormSources): Pickers {
  const others = withoutSelf(objects, self)
  return {
    renderAsset: ({ node, label, value, mixed, kinds, onChange }) => (
      <AssetPicker
        key={node.pointer}
        source={assets}
        label={label}
        kinds={kinds}
        value={value}
        mixed={mixed}
        mayBeEmpty={'nullable' in node && node.nullable}
        onChange={onChange}
      />
    ),
    renderObject: ({ node, label, value, mixed, onChange }) => (
      <ObjectPicker
        key={node.pointer}
        objects={'allowSelf' in node && !node.allowSelf ? others() : objects}
        label={label}
        value={value}
        mixed={mixed}
        mayBeEmpty={'nullable' in node && node.nullable}
        onChange={onChange}
      />
    ),
    choices: (source, node) => {
      const found = names(source, node)
      if (found === undefined || found.length === 0) return undefined
      const options = found.map((name) => ({ value: name, label: name }))
      // A name nothing declares must still show, or the field reads as not set.
      const held = node.mixed ? undefined : node.value
      return typeof held === 'string' && held !== '' && !found.includes(held)
        ? [...options, { value: held, label: `${held} (not found)` }]
        : options
    },
  }
}
