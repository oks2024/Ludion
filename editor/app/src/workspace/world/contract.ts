// A section of the World tab: one component that belongs to the scene as a whole. Its props follow
// the Inspector's rule: mounted anew for every target (`sectionKey`), with an `edit` of that target.

import type { ComponentType } from 'react'
import type { SectionProps } from '../inspector/contract.ts'
import type { IconName } from '../ui/icons.tsx'

export interface WorldSection {
  readonly id: string
  readonly title: string
  readonly icon: IconName
  readonly component: string
  load(): Promise<{ default: ComponentType<SectionProps> }>
  /** Hold-to-compare: the fields that switch the effect off, never a removal of the component. */
  readonly compare?: { neutral(value: unknown): Record<string, unknown> }
}
