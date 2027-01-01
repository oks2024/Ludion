import { useState } from 'react'
import { Icon, Menu, type MenuEntry } from '../ui'
import styles from './form.module.css'

export interface RowMenuProps {
  label: string
  /** Built when the menu is first asked for. */
  items: () => MenuEntry[]
}

/** A form has dozens of rows and a menu is costly to mount, so each is mounted on first use. */
export function RowMenu({ label, items }: RowMenuProps) {
  const [open, setOpen] = useState<boolean | null>(null)
  const button = (
    <button
      type="button"
      className={styles.options}
      aria-label={`Options for ${label}`}
      aria-haspopup="menu"
      onClick={open === null ? () => setOpen(true) : undefined}
    >
      <Icon name="dots" size={14} />
    </button>
  )
  return open === null ? button : <Menu items={items()} open={open} onOpenChange={setOpen} align="end" trigger={button} />
}
