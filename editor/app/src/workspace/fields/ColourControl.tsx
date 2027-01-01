import { useRef } from 'react'
import { ColorField, NumberField, Slider } from '../ui'
import { Box } from './Box.tsx'
import { joinColour, splitColour, type Colour } from './colour.ts'
import { useWriter } from './context.ts'
import type { FieldNode } from './model.ts'
import { same } from './pointer.ts'
import { recentColours, rememberColour } from './recent.ts'
import { useSteady } from './steady.ts'
import styles from './form.module.css'

export function ColourControl({ node }: { node: FieldNode & { kind: 'colour' } }) {
  const write = useWriter(node)
  const steady = useSteady(node.mixed)
  const value = (node.value ?? (node.alpha ? [1, 1, 1, 1] : [1, 1, 1])) as number[]
  // The values this control wrote, each with its brightness.
  const wrote = useRef<{ value: number[]; intensity: number }[]>([])
  const held = wrote.current.find((w) => same(w.value, value))?.intensity
  const colour = splitColour(value, held)
  const join = (change: Partial<Colour>) => {
    const next = joinColour({ ...colour, ...change }, value, held)
    if (next !== null) {
      wrote.current = [{ value: next, intensity: change.intensity ?? colour.intensity }, ...wrote.current].slice(0, 16)
    }
    return next
  }
  const preview = (change: Partial<Colour>) => {
    const next = join(change)
    if (next !== null) write.preview(next)
  }
  const commit = (change: Partial<Colour>) => {
    const next = join(change)
    if (next === null) return
    rememberColour(splitColour(next).hex)
    write.commit(next)
  }
  if (steady.mixed) {
    return (
      <span {...steady.focus} style={{ display: 'contents' }}>
      <Box
        onDraft={steady.onDraft}
        label={node.label}
        field={node.pointer}
        value=""
        placeholder="Several values"
        onCommit={(hex) => {
          if (joinColour({ ...splitColour([0, 0, 0]), hex }) === null) {
            return 'Write a colour such as #754d2b, or press Escape.'
          }
          // Each object keeps its own opacity and brightness.
          write.commitEach((own) => {
            const held = (own ?? value) as number[]
            return joinColour({ ...splitColour(held), hex }, held) ?? undefined
          })
        }}
      />
      </span>
    )
  }
  return (
    <div className={styles.colour} {...steady.focus}>
      <ColorField label={node.label} value={colour.hex} onPreview={(hex) => preview({ hex })} onCommit={(hex) => commit({ hex })} />
      <div className={styles.recent} role="group" aria-label={`Recent colours for ${node.label}`}>
        {recentColours().map((hex) => (
          <button key={hex} type="button" className={styles.swatch} style={{ background: hex }} aria-label={`Use ${hex}`} onClick={() => commit({ hex })} />
        ))}
      </div>
      {colour.intensity > 1 && (
        <span className={styles.part}>
          <span>Brightness</span>
          <NumberField
            label={`${node.label} brightness`}
            value={colour.intensity}
            min={1}
            onPreview={(intensity) => preview({ intensity })}
            onCommit={(intensity) => commit({ intensity })}
          />
        </span>
      )}
      {colour.alpha !== null && (
        <span className={styles.part}>
          <span>Opacity</span>
          <Slider
            label={`${node.label} opacity`}
            value={colour.alpha}
            min={0}
            max={1}
            step={0.01}
            onPreview={(alpha) => preview({ alpha })}
            onCommit={(alpha) => commit({ alpha })}
          />
        </span>
      )}
    </div>
  )
}
