import { Collapsible } from '@base-ui/react/collapsible'
import type { ReactNode } from 'react'
import { Icon, type IconName } from './icons.tsx'
import styles from './Section.module.css'

export interface SectionProps {
  title: string
  icon?: IconName
  /** Sits at the end of the header, shown on hover or keyboard focus. */
  menu?: ReactNode
  open?: boolean
  defaultOpen?: boolean
  onOpenChange?: (open: boolean) => void
  children: ReactNode
}

export function Section({
  title,
  icon,
  menu,
  open,
  defaultOpen = true,
  onOpenChange,
  children,
}: SectionProps) {
  return (
    <Collapsible.Root
      className={styles.section}
      open={open}
      defaultOpen={defaultOpen}
      onOpenChange={onOpenChange}
    >
      <div className={styles.head}>
        <Collapsible.Trigger className={styles.trigger}>
          <span className={styles.twist}>
            <Icon name="chevron-right" size={12} />
          </span>
          {icon && <Icon name={icon} />}
          <span className={styles.title}>{title}</span>
        </Collapsible.Trigger>
        {menu && <div className={styles.menu}>{menu}</div>}
      </div>
      <Collapsible.Panel className={styles.body}>{children}</Collapsible.Panel>
    </Collapsible.Root>
  )
}
