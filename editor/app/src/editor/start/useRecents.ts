// The recent projects, and what each card learns about its folder.

import { useCallback, useEffect, useRef, useState } from 'react'
import {
  inspectFolder,
  projectPicture,
  recentProjects,
  type FolderReport,
  type RecentList,
} from './host.ts'

/** A folder on a drive that is off can take long to answer, so few are asked at once. */
const AT_ONCE = 4

export interface CardAnswer {
  report?: FolderReport
  picture?: string | null
}

export function useRecents() {
  const [list, setList] = useState<RecentList | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [answers, setAnswers] = useState<Readonly<Record<string, CardAnswer>>>({})
  const [notices, setNotices] = useState<readonly string[]>([])
  const dismissed = useRef(new Set<string>())
  const state = useRef({
    alive: true,
    generation: 0,
    queue: [] as string[],
    asking: new Set<string>(),
  })

  const answer = useCallback((path: string, part: CardAnswer) => {
    if (!state.current.alive) return
    setAnswers((all) => ({ ...all, [path]: { ...all[path], ...part } }))
  }, [])

  const pump = useCallback(() => {
    const now = state.current
    const ask = async (path: string) => {
      try {
        const report = await inspectFolder(path)
        answer(path, { report })
        if (report.kind === 'project' && now.alive) {
          answer(path, { picture: await projectPicture(path) })
        }
      } catch {
        // The card keeps what the list says about it.
      }
    }
    while (now.alive && now.asking.size < AT_ONCE && now.queue.length > 0) {
      const path = now.queue.shift()!
      now.asking.add(path)
      void ask(path).finally(() => {
        now.asking.delete(path)
        pump()
      })
    }
  }, [answer])

  /** Keeps a notice until it is dismissed: the host says some of them only once. */
  const keep = useCallback((notice: string | null) => {
    if (notice === null || dismissed.current.has(notice)) return
    setNotices((all) => (all.includes(notice) ? all : [...all, notice]))
  }, [])

  const dismiss = useCallback((notice: string) => {
    dismissed.current.add(notice)
    setNotices((all) => all.filter((other) => other !== notice))
  }, [])

  /** Takes a list a host call answered with; an older load still on its way is dropped. */
  const accept = useCallback((next: RecentList) => {
    if (!state.current.alive) return
    state.current.generation++
    keep(next.notice)
    setList(next)
    setError(null)
  }, [keep])

  const load = useCallback(async () => {
    const mine = ++state.current.generation
    try {
      const next = await recentProjects()
      if (!state.current.alive) return
      keep(next.notice)
      if (mine !== state.current.generation) return
      setList(next)
      setError(null)
      state.current.queue = next.projects
        .map((project) => project.path)
        .filter((path) => !state.current.asking.has(path))
      pump()
    } catch (reason) {
      if (state.current.alive && mine === state.current.generation) setError(String(reason))
    }
  }, [keep, pump])

  useEffect(() => {
    const now = state.current
    now.alive = true
    void load()
    const onFocus = () => void load()
    window.addEventListener('focus', onFocus)
    return () => {
      now.alive = false
      now.queue = []
      window.removeEventListener('focus', onFocus)
    }
  }, [load])

  return { list, notices, dismiss, error, answers, answer, accept, reload: load }
}
