import { useRef } from 'react'
import { NumberField, parseNumber, Switch } from '../ui'
import { Box } from './Box.tsx'
import { useForm, useWriters } from './context.ts'
import { limit } from './limit.ts'
import type { FieldNode } from './model.ts'
import { same } from './pointer.ts'
import { useSteady } from './steady.ts'
import { displayFor, toWrite } from './units.ts'
import styles from './form.module.css'

/** The axes the kit colours. */
const TAGS: Record<string, 'x' | 'y' | 'z'> = { X: 'x', Y: 'y', Z: 'z' }

export function VectorControl({ node }: { node: FieldNode & { kind: 'vector' } }) {
  const form = useForm()
  const writers = useWriters()
  const steady = useSteady(node.mixed)
  const mixedAxes = useRef(node.mixedAxes)
  if (!steady.mixed || node.mixed) mixedAxes.current = node.mixedAxes
  const display = displayFor(node.unit, form.tickRate)
  const values = (node.value ?? node.axes.map(() => (node.element === 'switch' ? false : 0))) as unknown[]
  const shown = { ...node, value: values }
  return (
    <div className={styles.vector} role="group" aria-label={node.label} {...steady.focus}>
      {node.axes.map((axis, i) => {
        const write = writers(shown, i)
        const label = `${node.label} ${axis}`
        const mixed = steady.mixed && mixedAxes.current[i]
        if (node.element === 'switch') {
          return (
            <span key={axis} className={styles.flag}>
              {axis}
              <Switch label={mixed ? `${label}, several values` : label} checked={!mixed && values[i] === true} onChange={write.commit} />
            </span>
          )
        }
        const engine = values[i] as number
        const back = (n: number) => {
          const next = toWrite(n, engine, display)
          return node.integer ? Math.round(next) : next
        }
        const kept = (n: number) => limit(node, back(n))
        if (mixed) {
          return (
            <Box
              key={axis}
              label={label}
              field={`${node.pointer}/${i}`}
              value=""
              onDraft={steady.onDraft}
              placeholder="Several values"
              onCommit={(text) => {
                const n = parseNumber(text, display.suffix)
                if (n === null) return 'Type a number such as 1.5, or press Escape.'
                write.commit(kept(n))
              }}
            />
          )
        }
        return (
          <NumberField
            key={axis}
            label={label}
            axis={TAGS[axis]}
            prefix={TAGS[axis] ? undefined : axis}
            unit={i === node.size - 1 ? display.suffix || undefined : undefined}
            value={display.toShown(engine)}
            step={node.integer ? 1 : 0.1}
            onPreview={(n) => write.preview(same(back(n), engine) ? engine : kept(n))}
            onCommit={(n) => write.commit(kept(n))}
          />
        )
      })}
    </div>
  )
}
