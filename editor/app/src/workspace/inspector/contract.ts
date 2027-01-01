// A section of the Inspector. Sections never write to the engine themselves, so that undo and
// editing several objects at once stay in one place.

import type { ComponentType } from 'react'
import type { EntityId } from '../store/types.ts'
import type { IconName } from '../ui/icons.tsx'

export interface InspectorTarget {
  readonly entities: readonly EntityId[]
  readonly primary: EntityId
  /** The component names the section can be about. */
  readonly components: readonly string[]
}

/**
 * `pointer` is a JSON Pointer into the component; `''` is the whole value. A port belongs to one
 * target for good, and the host cancels its open preview when the section unmounts.
 */
export interface EditPort {
  /** Shows a value while it is being dragged. */
  preview(pointer: string, value: unknown): void
  /** One undo step. */
  commit(pointer: string, value: unknown): void
  /**
   * `preview` and `commit` with one value per `target.entities`, in that order; `undefined` leaves
   * that object alone.
   */
  previewEach(pointer: string, values: readonly unknown[]): void
  commitEach(pointer: string, values: readonly unknown[]): void
  /** Takes the preview back: every object shows its own value again. */
  cancel(): void
}

/** The host mounts a section anew for every target (`sectionKey`), so its own state never moves. */
export interface SectionProps {
  readonly target: InspectorTarget
  /** The primary object's value of the section's component. */
  readonly value: unknown
  /** Each object's own value of it, in the order of `target.entities`. */
  readonly values: readonly unknown[]
  /** The pointers whose values differ between the selected objects. */
  readonly mixed: ReadonlySet<string>
  readonly edit: EditPort
}

export interface InspectorSection {
  readonly id: string
  readonly title: string
  readonly icon: IconName
  readonly order: number
  /** null: a section about the whole object. */
  readonly component: string | null
  /** Takes the place of the component's standard form. */
  readonly replaces?: true
  when?(target: InspectorTarget): boolean
  load(): Promise<{ default: ComponentType<SectionProps> }>
}
