// What every row of one form shares.

import { createContext, useContext, type ComponentType, type ReactNode } from 'react'
import { ItemContext } from './itemKeys.ts'
import { editEach, send, type Edit, type FieldPort, type Find } from './mixed.ts'
import { join, parts, same } from './pointer.ts'
import type { FormError } from './errors.ts'
import type { FieldNode } from './model.ts'
import type { ValueSource } from './wire.ts'

export interface EntityRef {
  readonly index: number
  readonly generation: number
}

export interface PickerProps<V> {
  readonly node: FieldNode
  readonly label: string
  readonly value: V | null
  readonly mixed: boolean
  readonly onChange: (value: V | null) => void
}

export interface Pickers {
  renderAsset?: (props: PickerProps<string> & { readonly kinds: readonly string[] }) => ReactNode
  renderObject?: (props: PickerProps<EntityRef>) => ReactNode
  /** The names `x-values` stands for; `undefined` leaves a text field. */
  choices?: (source: ValueSource, node: FieldNode) => readonly { value: string; label: string }[] | undefined
}

/** A control of the caller's own in place of one field's. */
export interface OverrideProps {
  readonly node: FieldNode
  readonly preview: (value: unknown) => void
  readonly commit: (value: unknown) => void
}

/** What a write reads when it happens, which may be long after the control was drawn. */
export interface Live {
  readonly schema: unknown
  readonly values: readonly unknown[]
  readonly port: FieldPort
  readonly find: Find
  readonly edited: (pointer: string) => void
  previewing: boolean
}

export interface Form {
  readonly live: { readonly current: Live }
  readonly tickRate?: number
  readonly pickers: Pickers
  readonly overrides: Readonly<Record<string, ComponentType<OverrideProps>>>
}

export const FormContext = createContext<Form | null>(null)
export const ErrorsContext = createContext<ReadonlyMap<string, readonly FormError[]>>(new Map())

export function useForm(): Form {
  return useContext(FormContext)!
}

export interface Writer {
  preview(value: unknown): void
  commit(value: unknown): void
  /** One undo step that changes each object's own value; `undefined` leaves an object alone. */
  commitEach(change: (held: unknown, object: number) => unknown): void
}

/** The writes of one node, or of one axis of a vector. */
export type MakeWriter = (node: FieldNode, axis?: number | null) => Writer

export function useWriters(): MakeWriter {
  const { live } = useForm()
  const items = useContext(ItemContext)
  return (node, axis = null) => {
    // The node's place now: list items may have moved, and what is gone is written nowhere.
    const where = (): string | null => {
      const keys = parts(node.pointer)
      for (const item of items) {
        if (item.index.current === null) return null
        keys[item.position] = String(item.index.current)
      }
      const pointer = keys.reduce(join, '')
      if (!live.current.find(pointer).some((n) => n.kind === node.kind)) return null
      return axis === null ? pointer : join(pointer, axis)
    }
    const stored = axis === null ? node.value : (node.value as unknown[] | undefined)?.[axis]
    const unchanged = (value: unknown) => same(value, stored)
    const cancel = () => {
      if (!live.current.previewing) return
      live.current.previewing = false
      live.current.port.cancel()
    }
    const edit = (change: (held: unknown, object: number) => unknown): Edit | null => {
      const pointer = where()
      return pointer === null ? null : editEach(pointer, change, live.current.values, live.current.find)
    }
    const commitEach = (change: (held: unknown, object: number) => unknown) => {
      const write = edit(change)
      if (write === null) return cancel()
      live.current.previewing = false
      live.current.edited(node.pointer)
      send(live.current.port, 'commit', write)
    }
    return {
      preview(value) {
        // A control that gives up a drag previews the value it started with: that is no edit, and
        // writing it would put the first object's value on all of them.
        if (unchanged(value)) return cancel()
        const write = edit(() => value)
        if (write === null) return
        live.current.previewing = true
        send(live.current.port, 'preview', write)
      },
      commit(value) {
        const mixed = axis === null ? node.mixed : node.kind === 'vector' && node.mixedAxes[axis]
        if (!mixed && unchanged(value)) return cancel()
        commitEach(() => value)
      },
      commitEach,
    }
  }
}

export function useWriter(node: FieldNode): Writer {
  return useWriters()(node)
}
