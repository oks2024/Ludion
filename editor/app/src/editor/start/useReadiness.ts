// Whether this computer can build games, asked at the start and on window focus.

import { useEffect, useState } from 'react'
import { buildReadiness, type BuildReadiness } from './host.ts'

/** `null` while unknown, or when the call fails. */
export function useReadiness(): BuildReadiness | null {
  const [readiness, setReadiness] = useState<BuildReadiness | null>(null)
  useEffect(() => {
    let latest = 0
    const ask = () => {
      const mine = ++latest
      const take = (next: BuildReadiness | null) => {
        if (mine === latest) setReadiness(next)
      }
      buildReadiness().then(take, () => take(null))
    }
    ask()
    window.addEventListener('focus', ask)
    return () => {
      latest++
      window.removeEventListener('focus', ask)
    }
  }, [])
  return readiness
}
