import { Tabs as Base } from '@base-ui/react/tabs'
import type { ReactNode } from 'react'
import { cx } from './cx.ts'
import { Icon, type IconName } from './icons.tsx'
import styles from './Tabs.module.css'

export interface TabItem<T extends string> {
  id: T
  label: string
  icon?: IconName
  /** For a count `Badge`. */
  trailing?: ReactNode
}

export interface TabsProps<T extends string> {
  /** Names the tab list for a screen reader. */
  label: string
  /** `segmented` is the boxed pair; `row` is the plain row of tabs. */
  variant?: 'segmented' | 'row'
  tabs: readonly TabItem<T>[]
  value: T
  onChange: (id: T) => void
  className?: string
}

export function Tabs<T extends string>({
  label,
  variant = 'row',
  tabs,
  value,
  onChange,
  className,
}: TabsProps<T>) {
  return (
    <Base.Root value={value} onValueChange={(next) => onChange(next as T)} className={className}>
      <Base.List className={styles[variant]} aria-label={label} activateOnFocus>
        {tabs.map((tab) => (
          <Base.Tab key={tab.id} value={tab.id} className={cx(styles.tab)}>
            {tab.icon && <Icon name={tab.icon} />}
            <span className={styles.label}>{tab.label}</span>
            {tab.trailing}
          </Base.Tab>
        ))}
      </Base.List>
    </Base.Root>
  )
}
