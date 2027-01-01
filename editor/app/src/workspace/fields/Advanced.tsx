import { useState } from 'react'
import { Button } from '../ui'
import { parseWire, stringifyWire } from '../../protocol/wireJson.ts'
import { check } from './check.ts'
import { same } from './pointer.ts'
import { useForm } from './context.ts'
import { Fold } from './Fold.tsx'
import styles from './form.module.css'

/** The whole value as text, for what the controls cannot do. */
export function Advanced({ value: held, several }: { value: unknown; several: boolean }) {
  const { live } = useForm()
  const [draft, setDraft] = useState<string | null>(null)
  const [wrong, setWrong] = useState<string | null>(null)
  const text = () => draft ?? stringifyWire(held, 2)
  const apply = () => {
    if (draft === null) return
    let value: unknown
    try {
      value = parseWire(draft)
    } catch {
      return setWrong('That is not readable. Check the commas, quotes and brackets, or press Escape.')
    }
    const { schema, values, port, edited } = live.current
    const problem = check(schema, value, schema, '', values[0])
    setWrong(problem)
    if (problem !== null) return
    setDraft(null)
    if (values.every((v) => same(v, value))) return
    edited('')
    port.commit('', value)
  }
  return (
    <Fold title="Advanced" holds={[]} defaultOpen={false}>
      <textarea
        className={styles.text}
        aria-label="Value as text"
        aria-invalid={wrong !== null || undefined}
        aria-description={wrong ?? undefined}
        data-commits-on-blur
        data-field=""
        spellCheck={false}
        rows={8}
        value={text()}
        onChange={(event) => {
          setDraft(event.target.value)
          setWrong(null)
        }}
        onBlur={apply}
        onKeyDown={(event) => {
          if (event.key !== 'Escape' || draft === null) return
          event.preventDefault()
          event.stopPropagation()
          setDraft(null)
          setWrong(null)
        }}
      />
      {several && <p className={styles.note}>Applying gives every selected object this whole value.</p>}
      {wrong !== null && (
        <p className={styles.error} role="alert">
          {wrong}
        </p>
      )}
      <Button onClick={apply}>
        Apply
      </Button>
    </Fold>
  )
}
