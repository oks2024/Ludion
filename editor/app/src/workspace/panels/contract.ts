// A panel of the bottom dock. It takes no props: it reads the stores.

import type { ComponentType } from 'react'
import type { IconName } from '../ui/icons.tsx'

export interface PanelDef {
  readonly id: string
  readonly title: string
  readonly icon: IconName
  load(): Promise<{ default: ComponentType }>
  /** A hook: the number on the panel's tab, or null for none. */
  useBadge?(): number | null
}
