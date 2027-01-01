import { NumberField } from './NumberField.tsx'
import styles from './VectorField.module.css'

const AXES = ['x', 'y', 'z'] as const

export interface VectorFieldProps {
  label: string
  value: readonly number[]
  onPreview?: (value: number[]) => void
  onCommit: (value: number[]) => void
  step?: number
  unit?: string
  min?: number
  max?: number
  disabledReason?: string
}

/** One box per component of a two or three part value; each edit carries the whole vector. */
export function VectorField({ label, value, onPreview, onCommit, ...rest }: VectorFieldProps) {
  const replaced = (index: number, next: number) => value.map((v, i) => (i === index ? next : v))
  return (
    <div className={styles.vector} role="group" aria-label={label}>
      {value.slice(0, AXES.length).map((component, i) => (
        <NumberField
          {...rest}
          key={AXES[i]}
          axis={AXES[i]}
          label={`${label} ${AXES[i].toUpperCase()}`}
          value={component}
          onPreview={onPreview && ((next) => onPreview(replaced(i, next)))}
          onCommit={(next) => onCommit(replaced(i, next))}
        />
      ))}
    </div>
  )
}
