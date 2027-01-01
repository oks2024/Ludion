/* eslint-disable react/only-export-components -- a page, not a module */
// Every component as a form, for the dev server only. The hash picks what to show:
// #c=<component>&w=<width>&v=<variant option>&two&bad

import { useState, useSyncExternalStore } from 'react'
import { flushSync } from 'react-dom'
import { createRoot } from 'react-dom/client'
import { parseWire } from '../../protocol/wireJson.ts'
import { Toaster } from '../ui'
import raw from '../../../../../crates/ludion-components/tests/snapshots/component_schemas.json?raw'
import { fresh } from './fresh.ts'
import { deriveForm } from './model.ts'
import { withValue } from './pointer.ts'
import { isRecord, resolve } from './schema.ts'
import { SchemaForm } from './SchemaForm.tsx'

const SCHEMAS = parseWire(raw) as Record<string, unknown>

/** A second object: every number one more, every switch the other way. */
function other(value: unknown): unknown {
  if (typeof value === 'number') return value + 1
  if (typeof value === 'boolean') return !value
  if (Array.isArray(value)) return value.map((v, i) => (i === 0 ? other(v) : v))
  if (!isRecord(value)) return value
  return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, k === 'type' ? v : other(v)]))
}

function start(name: string, variant: string | null): unknown {
  const schema = SCHEMAS[name]
  let value = fresh(resolve(schema, schema), schema)
  for (const node of deriveForm(schema, [value], name)) {
    // One entry, so that a list and a map show their rows.
    if (node.kind === 'list' && node.items.length === 0 && node.newItem !== undefined) value = withValue(value, node.pointer, [node.newItem])
    if (node.kind === 'map' && node.entries.length === 0) value = withValue(value, node.pointer, { first: node.newEntry })
    if (node.kind === 'variant') {
      const option = node.options.find((o) => o.value === variant)
      if (option) value = withValue(value, node.pointer, option.write)
    }
  }
  return value
}

function Shown({ name, query }: { name: string; query: URLSearchParams }) {
  const schema = SCHEMAS[name]
  const [values, setValues] = useState(() => {
    const first = start(name, query.get('v'))
    return query.has('two') ? [first, other(first)] : [first]
  })
  const [preview, setPreview] = useState<unknown[] | null>(null)
  const first = deriveForm(schema, values, name)[0]
  const each = (pointer: string, next: readonly unknown[]) =>
    values.map((v, i) => (next[i] === undefined ? v : withValue(v, pointer, next[i])))
  const all = (value: unknown) => values.map(() => value)
  const save = (next: unknown[]) => {
    setPreview(null)
    setValues(next)
  }
  return (
    <SchemaForm
      schema={schema}
      component={name}
      values={preview ?? values}
      tickRate={60}
      errors={query.has('bad') ? [{ pointer: first.pointer, message: 'That value was refused.', help: 'Type a smaller one.' }] : undefined}
      port={{
        preview: (pointer, value) => setPreview(each(pointer, all(value))),
        commit: (pointer, value) => save(each(pointer, all(value))),
        previewEach: (pointer, next) => setPreview(each(pointer, next)),
        commitEach: (pointer, next) => save(each(pointer, next)),
        cancel: () => setPreview(null),
      }}
    />
  )
}

const subscribe = (tell: () => void) => {
  window.addEventListener('hashchange', tell)
  return () => window.removeEventListener('hashchange', tell)
}

function Demo() {
  const hash = useSyncExternalStore(subscribe, () => location.hash.slice(1))
  const query = new URLSearchParams(hash)
  const name = query.get('c') ?? 'Transform'
  return (
    <div className="ws" style={{ display: 'flex', gap: 16, height: '100vh', background: 'var(--panel)' }}>
      <div style={{ overflow: 'auto', width: 180, padding: 8 }}>
        {Object.keys(SCHEMAS).map((each) => (
          <a key={each} href={`#c=${each}&w=${query.get('w') ?? 300}`} style={{ display: 'block', color: 'var(--text-2)' }}>
            {each}
          </a>
        ))}
      </div>
      <div style={{ overflow: 'auto', width: Number(query.get('w') ?? 300), padding: 8, flex: 'none' }}>
        <h3 style={{ color: 'var(--text)' }}>{name}</h3>
        <Shown key={hash} name={name} query={query} />
      </div>
      <Toaster />
    </div>
  )
}

const root = createRoot(document.getElementById('root')!)
root.render(<Demo />)

// The longest of the forms to mount, in milliseconds: run from the console or a script.
Object.assign(window, {
  /** Milliseconds to draw a change of one field, the middle of twenty. */
  timeChange: () =>
    ([['PostProcess', '/exposure'], ['ParticleEmitter', '/rate']] as const).map(([name, pointer]) => {
      const host = document.body.appendChild(document.createElement('div'))
      const root = createRoot(host)
      const schema = SCHEMAS[name]
      let value = start(name, null)
      const idle = () => {}
      const port = { preview: idle, commit: idle, previewEach: idle, commitEach: idle, cancel: idle }
      const draw = () => {
        flushSync(() => root.render(<SchemaForm schema={schema} component={name} values={[value]} port={port} tickRate={60} />))
        void host.offsetHeight
      }
      draw()
      const times = Array.from({ length: 20 }, (_, i) => {
        value = withValue(value, pointer, 1 + i / 10)
        const from = performance.now()
        draw()
        return performance.now() - from
      }).sort((a, b) => a - b)
      flushSync(() => root.unmount())
      host.remove()
      return [name, Math.round(times[10] * 10) / 10]
    }),
  timeMounts: () => {
    const host = document.body.appendChild(document.createElement('div'))
    const times = Object.keys(SCHEMAS).map((name) => {
      const mounted = createRoot(host)
      const from = performance.now()
      flushSync(() => mounted.render(<Shown name={name} query={new URLSearchParams()} />))
      void host.offsetHeight
      const ms = Math.round(performance.now() - from)
      flushSync(() => mounted.unmount())
      return [ms, name] as const
    })
    host.remove()
    return times.sort((a, b) => b[0] - a[0]).slice(0, 4)
  },
})
