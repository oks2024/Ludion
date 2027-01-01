import type { ComponentPropsWithRef } from 'react'
import { cx } from './cx.ts'
import styles from './Pill.module.css'

/** The floating group of controls over the picture. */
export function Pill({ className, ...rest }: ComponentPropsWithRef<'div'>) {
  return <div {...rest} className={cx(styles.pill, className)} />
}
