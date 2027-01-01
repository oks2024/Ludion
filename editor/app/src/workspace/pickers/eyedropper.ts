// "Click an object in the view": who is asking, and what the click on an object does. The view
// (or the object list) calls `offer` while a request is armed.

import { createStore } from 'zustand/vanilla'
import type { EntityId } from '../store/types.ts'

export interface EyedropperRequest {
  readonly owner: string
  /** The asking field's name. */
  readonly label: string
  /** Components an object must have. */
  readonly needs: readonly string[]
  /** Stays armed after a pick. */
  readonly several: boolean
  /** Why the object is not taken, or null when it is. */
  judge(entity: EntityId): Promise<string | null>
  take(entity: EntityId): void
  /** Escape ended the request. */
  cancelled?(): void
}

export interface EyedropperState {
  readonly request: EyedropperRequest | null
  /** Why the last click was not taken. */
  readonly refusal: string | null
  arm(request: EyedropperRequest): void
  /** With an owner, only that owner's request ends. */
  disarm(owner?: string): void
  /** `null` is a click on nothing. */
  offer(entity: EntityId | null): Promise<void>
}

export const eyedropperStore = createStore<EyedropperState>()((set, get) => {
  const onKey = (event: KeyboardEvent) => {
    if (event.key !== 'Escape') return
    event.preventDefault()
    event.stopPropagation()
    const { request } = get()
    get().disarm()
    request?.cancelled?.()
  }
  const listen = (on: boolean) => {
    if (typeof window === 'undefined') return
    if (on) window.addEventListener('keydown', onKey, true)
    else window.removeEventListener('keydown', onKey, true)
  }
  return {
    request: null,
    refusal: null,
    arm: (request) => {
      listen(true)
      set({ request, refusal: null })
    },
    disarm: (owner) => {
      const { request } = get()
      if (!request || (owner !== undefined && request.owner !== owner)) return
      listen(false)
      set({ request: null, refusal: null })
    },
    offer: async (entity) => {
      const { request } = get()
      if (!request) return
      if (!entity) {
        set({ refusal: 'Nothing is there. Click an object, or press Escape to stop.' })
        return
      }
      const refusal = await request
        .judge(entity)
        .catch(() => 'That object could not be read. Click it again.')
      // Answered after the request ended or was replaced: nothing to do.
      if (get().request !== request) return
      if (refusal !== null) {
        set({ refusal })
        return
      }
      request.take(entity)
      if (request.several) set({ refusal: null })
      else get().disarm()
    },
  }
})
