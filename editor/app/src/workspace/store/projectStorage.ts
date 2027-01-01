// Where the open project and the recent ones are remembered. Behind one seam, because the recent
// list belongs in a file the host owns.

import { stringifyWire } from '../../protocol/wireJson'
import { PROJECT_DIR_KEY, normalizePath, sameProjectPath } from '../../shell/projectDir'
import { RECENT_PROJECTS_KEY, parseRecents, pushRecent } from '../../shell/recents'
import { readStored, writeStored } from './storage.ts'

export interface RecentProject {
  readonly path: string
  readonly name: string
  readonly opened: number | null
}

export interface ProjectStorage {
  readDir(): string
  writeDir(stored: string): void
  recents(): Promise<readonly RecentProject[]>
  /** Puts `dir` first; resolves to the new list. */
  opened(dir: string): Promise<readonly RecentProject[]>
  forget(path: string): Promise<readonly RecentProject[]>
}

const recent = (path: string): RecentProject => ({
  path,
  name: normalizePath(path).split('/').at(-1) ?? '',
  opened: null,
})

export function localProjectStorage(): ProjectStorage {
  // Held in memory too, so that a storage that refuses loses nothing during the session.
  let paths = parseRecents(readStored(RECENT_PROJECTS_KEY))
  const keep = async (next: string[]) => {
    paths = next
    writeStored(RECENT_PROJECTS_KEY, stringifyWire(paths))
    return paths.map(recent)
  }
  return {
    readDir: () => readStored(PROJECT_DIR_KEY) ?? '',
    writeDir: (stored) => writeStored(PROJECT_DIR_KEY, stored),
    recents: async () => paths.map(recent),
    opened: (dir) => keep(pushRecent(paths, dir)),
    forget: (path) => keep(paths.filter((other) => !sameProjectPath(other, path))),
  }
}
