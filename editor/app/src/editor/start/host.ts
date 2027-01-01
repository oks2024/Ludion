// The start screen's host calls (the editor's own recent list and the disk, not engine
// commands), mirroring the Rust side.

import { invoke } from '@tauri-apps/api/core'

export interface RecentProject {
  path: string
  name: string
  /** Milliseconds since 1970; `null` when unknown. */
  opened: number | null
}

export interface RecentList {
  /** Newest first, unknown times last. */
  projects: RecentProject[]
  notice: string | null
}

export interface Found {
  dir: string
  name: string
}

export type FolderReport =
  | { kind: 'project'; dir: string; name: string }
  | { kind: 'broken'; dir: string; details: string }
  | { kind: 'notProject'; dir: string; above: Found | null; inside: Found[]; more: boolean }
  | { kind: 'missing'; dir: string }
  | { kind: 'notFolder'; dir: string }
  | { kind: 'unreadable'; dir: string; details: string }

export interface BuildReadiness {
  rust: boolean
  engineSource: boolean
}

/** What `project_new` rejects with; every other command rejects with plain text. */
export interface StartProblem {
  kind: 'name' | 'exists' | 'place' | 'rust' | 'other'
  title: string
  advice: string
  details: string
}

export interface NewProjectPlace {
  dir: string
  exists: boolean
}

export interface MadeProject {
  dir: string
  warning: string | null
}

export const recentProjects = () => invoke<RecentList>('recent_projects')

export const recentProjectOpened = (dir: string) =>
  invoke<RecentList>('recent_project_opened', { dir })

export const recentProjectForget = (path: string) =>
  invoke<RecentList>('recent_project_forget', { path })

export const recentProjectsTakeOver = (dirs: string[]) =>
  invoke<RecentList>('recent_projects_take_over', { dirs })

export const inspectFolder = (dir: string) => invoke<FolderReport>('inspect_folder', { dir })

export const projectPicture = (dir: string) => invoke<string | null>('project_picture', { dir })

export const keepProjectPicture = (dir: string, dataB64: string) =>
  invoke<void>('keep_project_picture', { dir, dataB64 })

export const buildReadiness = () => invoke<BuildReadiness>('build_readiness')

export const newProjectPlace = () => invoke<NewProjectPlace>('new_project_place')

export const projectNew = (name: string, place: string) =>
  invoke<MadeProject>('project_new', { name, place })
