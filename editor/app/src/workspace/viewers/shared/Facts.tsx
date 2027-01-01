// The right column of a viewer: a title, then what is known about the asset.

import type { ReactNode } from 'react'
import { FieldRow } from '../../ui/FieldRow.tsx'
import styles from './Facts.module.css'
import '../../ui/tokens.css'

export function InspectorPane({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className={styles.pane}>
      <h2 className={styles.title}>{title}</h2>
      {children}
    </div>
  )
}

export interface Fact {
  readonly label: string
  readonly value: ReactNode
  readonly description?: string
}

export function Facts({ rows }: { rows: readonly Fact[] }) {
  return (
    <div className={styles.facts}>
      {rows.map(({ label, value, description }) => (
        <FieldRow key={label} label={label} description={description}>
          <span className={styles.value}>{value}</span>
        </FieldRow>
      ))}
    </div>
  )
}
