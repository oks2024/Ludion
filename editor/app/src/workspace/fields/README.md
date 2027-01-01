# SchemaForm

Any JSON Schema and its values, drawn as controls: numbers with units and sliders, vectors, colours,
choices, variants, optionals, lists and maps. Import from `../fields`.

## Use it

<!-- from example.tsx -->
```tsx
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
```

## What it takes

| Prop | Holds |
|---|---|
| `schema`, `values` | the schema, and one value per selected object, the primary one first |
| `port` | `preview`, `commit`, `previewEach`, `commitEach`, `cancel`; one commit is one undo step. The `Each` forms take one value per object, and `undefined` leaves that object alone |
| `component` | the component's name, for its own words; leave out for a document |
| `tickRate` | ticks per second, so that tick counts show as seconds |
| `errors` | `{pointer, message, help}`: shown beside the field until it is edited |
| `pickers` | `renderAsset`, `renderObject`, and `choices(source, node)` for names; without them, text boxes |
| `overrides` | `{[pointer]: Component}`: your own control in one field's place, given `node`, `preview`, `commit` |

## The caller's job

- Give the form a `key` of the objects and the component, and bind its `port` to that target. The
  form holds only half-typed text, which it keeps (commits) when it goes away.
- Cancel an open preview when the form is unmounted.
- Keep `pickers` and `overrides` the same objects between renders, or every row is drawn again.
- Hand back the new `values` after a commit; on a refusal keep the old ones and pass `errors`.
- Mount one `<Toaster />`, which reports a paste that does not fit.

## See it

Run `npx vite --port 14400 --strictPort` in `editor/app` and open `/src/workspace/fields/demo.html`.
