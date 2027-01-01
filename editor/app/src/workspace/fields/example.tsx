import { useState } from 'react'
import { SchemaForm, withValue } from './index.ts'

const SCHEMA = {
  type: 'object',
  properties: {
    max_speed: { type: 'number', 'x-unit': 'm/s', minimum: 0, default: 4 },
    color: { type: 'array', items: { type: 'number' }, minItems: 3, maxItems: 3, default: [1, 1, 1] },
  },
}

/** A form over a value held here. A real caller sends `commit` to the engine as one undo step. */
export function Example() {
  const [value, setValue] = useState<unknown>({ max_speed: 6 })
  const [preview, setPreview] = useState<unknown>(null)
  return (
    <SchemaForm
      key="guard.Mover"
      schema={SCHEMA}
      values={[preview ?? value]}
      port={{
        preview: (pointer, next) => setPreview(withValue(value, pointer, next)),
        commit: (pointer, next) => {
          setPreview(null)
          setValue(withValue(value, pointer, next))
        },
        // With one object, `values` holds its one value.
        previewEach: (pointer, [next]) => setPreview(withValue(value, pointer, next)),
        commitEach: (pointer, [next]) => {
          setPreview(null)
          setValue(withValue(value, pointer, next))
        },
        cancel: () => setPreview(null),
      }}
    />
  )
}
