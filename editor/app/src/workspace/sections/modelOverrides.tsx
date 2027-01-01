// The `overrides` of a `SchemaForm` that put a `ModelField` on every shape of a mesh.

import type { ComponentType } from 'react'
import type { OverrideProps } from '../fields/index.ts'
import { join } from '../fields/pointer.ts'
import type { AssetSource } from '../pickers/source.ts'
import { ModelField } from './ModelField.tsx'

type Overrides = Readonly<Record<string, ComponentType<OverrideProps>>>

const NONE: Overrides = {}

function shapesOf(component: string, value: unknown): string[] {
  if (component === 'Mesh') return ['/shape']
  if (component !== 'MeshGrid') return []
  const legend = (value as { legend?: object } | null | undefined)?.legend ?? {}
  return Object.keys(legend).map((key) => join(join('/legend', key), 'shape'))
}

/**
 * `(component, value)` gives the form's `overrides`, the same object for as long as the component
 * has the same shapes, as the form requires.
 */
export function createModelOverrides(assets: AssetSource): (component: string, value: unknown) => Overrides {
  const Field = (props: OverrideProps) => <ModelField {...props} assets={assets} />
  const made = new Map<string, Overrides>()
  return (component, value) => {
    const pointers = shapesOf(component, value)
    if (pointers.length === 0) return NONE
    const key = pointers.join('\n')
    let overrides = made.get(key)
    if (overrides === undefined) {
      overrides = Object.fromEntries(pointers.map((pointer) => [pointer, Field]))
      made.set(key, overrides)
    }
    return overrides
  }
}
