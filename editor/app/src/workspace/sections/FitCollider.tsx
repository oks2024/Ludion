// "Fit to object": sizes the selected objects' colliders to what is seen.

import { useEffect, useRef, useState } from 'react'
import type { PlanContext } from '../components/plan.ts'
import type { SectionProps } from '../inspector/contract.ts'
import { Button } from '../ui/index.ts'
import { sameCollider } from './colliderShapes.ts'
import { fitShapes } from './fitShapes.ts'
import styles from './FitCollider.module.css'

/** What the section reads the objects and their sizes from; `null` when that failed. */
export type FitContext = () => Promise<PlanContext | null>

const UNREADABLE = 'The scene could not be read. Press Fit again.'

/** The last fit's sentences, and the colliders they are true of. */
interface Said {
  readonly text: string
  readonly before: readonly unknown[]
  readonly after: readonly unknown[]
  /** The values written have come back from the host. */
  readonly landed: boolean
}

const matches = (a: readonly unknown[], b: readonly unknown[]) =>
  a.length === b.length && a.every((value, i) => sameCollider(value, b[i]))

export function FitCollider({ target, values, edit, context }: SectionProps & { readonly context: FitContext }) {
  const [said, setSaid] = useState<Said | null>(null)
  const latest = useRef(values)
  latest.current = values
  const [busy, setBusy] = useState(false)
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => void (mounted.current = false)
  }, [])
  // A sentence about values that are gone (an undo, a refusal, another edit) is not shown.
  let shown = ''
  if (said !== null) {
    if (matches(values, said.after)) {
      shown = said.text
      if (!said.landed) setSaid({ ...said, landed: true })
    } else if (said.landed || !matches(values, said.before)) setSaid(null)
  }
  const fit = async () => {
    setBusy(true)
    setSaid(null)
    const ctx = await context().catch(() => null)
    // The selection moved on: this port's objects are no longer the ones asked about.
    if (!mounted.current) return
    setBusy(false)
    const before = latest.current
    if (ctx === null) return setSaid({ text: UNREADABLE, before, after: before, landed: false })
    const found = fitShapes(ctx, target.entities)
    const after = before.map((value, i) => found.colliders[i] ?? value)
    setSaid({ text: found.notes.join(' '), before, after, landed: false })
    if (found.values.some((value) => value !== undefined)) {
      if (target.entities.length > 1) edit.commitEach(found.pointer, found.values)
      else edit.commit(found.pointer, found.values[0])
    }
  }
  return (
    <div className={styles.fit}>
      <Button
        icon="cube"
        size="small"
        disabledReason={busy ? 'Measuring the object…' : undefined}
        onClick={() => void fit()}
      >
        Fit to object
      </Button>
      <p className={styles.note} role="status">
        {shown}
      </p>
    </div>
  )
}
