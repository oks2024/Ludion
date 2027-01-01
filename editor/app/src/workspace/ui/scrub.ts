import { createContext, type PointerEvent } from 'react'

export type ScrubStart = (event: PointerEvent) => void

/** Lets a number field be dragged by the label of the row it sits in. */
export const FieldScrub = createContext<((start: ScrubStart) => () => void) | null>(null)
