// The open project and the recent ones. Takes over from App.tsx: `repoRoot storedProjectDir recents
// project`.

import { useStore } from 'zustand'
import { createStore } from 'zustand/vanilla'
import { join } from '../../editor/voxel/stage'
import { resolveProjectDir, toStoredProjectDir } from '../../shell/projectDir'
import type { ProjectInfo } from '../../terminal/pty'
import { patched } from './patch.ts'
import { localProjectStorage, type ProjectStorage, type RecentProject } from './projectStorage.ts'

export interface ProjectStore {
  readonly repoRoot: string | null
  readonly storedDir: string
  readonly recents: readonly RecentProject[]
  readonly info: ProjectInfo | { readonly error: string } | null
  /** The absolute project folder, or `''`. */
  projectDir(): string
  /** The folder the booted scene resolves paths against, or `''` until the project answered. */
  sceneRoot(): string
  setRepoRoot(repoRoot: string | null): void
  setInfo(info: ProjectStore['info']): void
  /** Makes `dir` the project, now and at the next start; resolves once the recent list has it. */
  commit(dir: string): Promise<void>
  forgetRecent(path: string): Promise<void>
}

function parentOf(path: string): string {
  const normalized = path.replace(/\\/g, '/')
  return normalized.slice(0, Math.max(0, normalized.lastIndexOf('/')))
}

export function createProjectStore(storage: ProjectStorage = localProjectStorage()) {
  return createStore<ProjectStore>()((set, get) => {
    let asked = 0
    let shown = 0
    /** No answer replaces that of a later call; a failed call keeps the list on hand. */
    const list = async (call: () => Promise<readonly RecentProject[]>): Promise<void> => {
      const run = ++asked
      try {
        const recents = await call()
        if (run > shown) {
          shown = run
          set({ recents })
        }
      } catch (error) {
        console.warn(`recent projects: ${String(error)}`)
      }
    }
    void list(() => storage.recents())
    return {
      repoRoot: null,
      storedDir: storage.readDir(),
      recents: [],
      info: null,
      projectDir: () => resolveProjectDir(get().storedDir, get().repoRoot ?? ''),
      sceneRoot: () => {
        const { info } = get()
        // An answer about the project just left must not make a root under the new one.
        if (info === null || 'error' in info || info.dir !== get().projectDir()) return ''
        return join(info.dir, parentOf(info.defaultScene))
      },
      setRepoRoot: (repoRoot) => set((state) => patched<ProjectStore>(state, { repoRoot })),
      setInfo: (info) => set((state) => patched<ProjectStore>(state, { info })),
      commit: (dir) => {
        const stored = toStoredProjectDir(dir, get().repoRoot ?? '')
        storage.writeDir(stored)
        set({ storedDir: stored })
        // The stored folder is relative inside the engine's repo, so that a moved checkout still
        // opens it; the recent list takes absolute folders only.
        const absolute = get().projectDir()
        return absolute === '' ? Promise.resolve() : list(() => storage.opened(absolute))
      },
      forgetRecent: (path) => list(() => storage.forget(path)),
    }
  })
}

export const projectStore = createProjectStore()

export function useProject<T>(selector: (state: ProjectStore) => T): T {
  return useStore(projectStore, selector)
}
