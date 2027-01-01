import { NumberField, parseNumber, Slider } from '../ui'
import { niceStep } from '../../viewer/slider.ts'
import { parseNumberDraft } from '../../viewer/inspect-fields.ts'
import { Box } from './Box.tsx'
import { useForm, useWriter } from './context.ts'
import { limit } from './limit.ts'
import type { FieldNode } from './model.ts'
import { same } from './pointer.ts'
import { useSteady } from './steady.ts'
import { displayFor, toWrite } from './units.ts'

const F32_MAX = 3.4028234e38

export function NumberControl({ node }: { node: FieldNode & { kind: 'number' } }) {
  const form = useForm()
  const write = useWriter(node)
  const steady = useSteady(node.mixed)
  const display = displayFor(node.unit, form.tickRate)
  const engine = typeof node.value === 'number' ? node.value : undefined
  // Seconds shown for ticks have fractions.
  const whole = node.integer && display.toShown(1) === 1
  const back = (shown: number): number => {
    const next = engine === undefined ? display.toEngine(shown) : toWrite(shown, engine, display)
    return node.integer ? Math.round(next) : next
  }
  // The largest f32, either sign, stands for "no limit": a number nobody reads or drags to.
  const unlimited = engine !== undefined && Math.abs(engine) >= F32_MAX
  if (steady.mixed || engine === undefined || node.wide || unlimited) {
    return (
      <span {...steady.focus} style={{ display: 'contents' }}>
      <Box
        onDraft={steady.onDraft}
        label={node.label}
        field={node.pointer}
        value={node.mixed || node.value === undefined || unlimited ? '' : String(node.value)}
        placeholder={node.mixed ? 'Several values' : unlimited ? 'No limit' : 'Not set'}
        onCommit={(text) => {
          if (node.wide) {
            const wide = parseNumberDraft(text, true, true)
            if (wide === null) return 'Type a whole number, or press Escape.'
            return write.commit(wide)
          }
          const shown = parseNumber(text, display.suffix)
          if (shown === null) return 'Type a number such as 1.5, or press Escape.'
          write.commit(limit(node, back(shown)))
        }}
      />
      </span>
    )
  }
  const shared = {
    label: node.label,
    value: display.toShown(engine),
    unit: display.suffix || undefined,
    // A stored value outside the limits, previewed again, is no edit: it must not be pulled in.
    onPreview: (shown: number) => write.preview(same(back(shown), engine) ? engine : limit(node, back(shown))),
    onCommit: (shown: number) => write.commit(limit(node, back(shown))),
  }
  const hard = (n: number | null) => (n === null ? undefined : display.toShown(n))
  if (node.range !== null) {
    const min = display.toShown(node.range.min)
    const max = display.toShown(node.range.max)
    return (
      <div {...steady.focus} style={{ display: 'contents' }}>
      <Slider
        {...shared}
        min={min}
        max={max}
        hardMin={node.exclusiveMin ? undefined : hard(node.hardMin)}
        hardMax={hard(node.hardMax)}
        step={niceStep(min, max, whole)}
      />
      </div>
    )
  }
  return (
    <span {...steady.focus} style={{ display: 'contents' }}>
      <NumberField
        {...shared}
        min={node.exclusiveMin ? undefined : hard(node.hardMin)}
        max={hard(node.hardMax)}
        step={whole ? 1 : 0.1}
      />
    </span>
  )
}
