import type { ReactNode } from 'react'
import { cx } from './cx.ts'
import styles from './Badge.module.css'

export function Badge({
  tone = 'warn',
  children,
}: {
  tone?: 'warn' | 'danger' | 'neutral'
  children: ReactNode
}) {
  return <span className={cx(styles.badge, styles[tone])}>{children}</span>
}
