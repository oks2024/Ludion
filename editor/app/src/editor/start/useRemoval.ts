// "Remove from this list" with an Undo: the entry is hidden at once, and the host forgets it only
// when the time is over or the screen closes.

import { useCallback, useEffect, useRef, useState } from 'react'
import { recentProjectForget, type RecentList, type RecentProject } from './host.ts'

export const UNDO_MS = 8000

export function useRemoval(
  onForgotten: (list: RecentList) => void,
  onFailure: (reason: string) => void,
) {
  const [pending, setPending] = useState<readonly RecentProject[]>([])
  const [forgotten, setForgotten] = useState<ReadonlySet<string>>(new Set())
  const timers = useRef(new Map<string, ReturnType<typeof setTimeout>>())

  /** One forget at a time, so that an older list never arrives after a newer one. */
  const sent = useRef(Promise.resolve())

  const drop = useCallback((path: string) => {
    clearTimeout(timers.current.get(path))
    timers.current.delete(path)
    setPending((all) => all.filter((project) => project.path !== path))
  }, [])

  const unhide = useCallback((path: string) => {
    setForgotten((all) => new Set([...all].filter((other) => other !== path)))
  }, [])

  /** Brings an entry back: Undo, or the folder was opened again. */
  const restore = useCallback(
    (path: string) => {
      drop(path)
      unhide(path)
    },
    [drop, unhide],
  )

  const commit = useCallback(
    (path: string) => {
      drop(path)
      setForgotten((all) => new Set(all).add(path))
      sent.current = sent.current.then(() =>
        recentProjectForget(path).then(
          // From here the host's list decides: it may still hold the path.
          (list) => {
            onForgotten(list)
            unhide(path)
          },
          (reason) => {
            restore(path)
            onFailure(String(reason))
          },
        ),
      )
    },
    [drop, unhide, restore, onForgotten, onFailure],
  )

  const remove = useCallback(
    (project: RecentProject) => {
      const { path } = project
      clearTimeout(timers.current.get(path))
      timers.current.set(path, setTimeout(() => commit(path), UNDO_MS))
      setPending((all) => [...all.filter((other) => other.path !== path), project])
    },
    [commit],
  )

  /** Sends every waiting forget now; resolves when all sent ones have answered. */
  const settle = useCallback(() => {
    for (const path of [...timers.current.keys()]) commit(path)
    return sent.current
  }, [commit])

  useEffect(() => {
    const waiting = timers.current
    return () => {
      for (const [path, timer] of waiting) {
        clearTimeout(timer)
        recentProjectForget(path).catch(() => {})
      }
      waiting.clear()
    }
  }, [])

  const hidden = (path: string) =>
    forgotten.has(path) || pending.some((project) => project.path === path)

  return { pending, hidden, remove, restore, settle }
}
