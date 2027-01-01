// Reading the open project. The webview has no file access of its own, so the host does it.

import { join } from '../../../editor/voxel/stage.ts'
import { readEditorImage } from '../../../shell/genHost.ts'
import { listEditorDir } from '../../../shell/host.ts'
import { readEditorFile, statEditorFile } from '../../../terminal/pty.ts'
import * as paths from './paths.ts'

export { besideFile } from './paths.ts'

export interface ProjectFiles {
  readText(file: string): Promise<string>
  /** A `data:` url, for an `<img>` or for its bytes. png, jpg, webp; at most 16 MB. */
  readPicture(file: string): Promise<string>
  /** Changes when the file does. Rejects when there is no such file; `isMissing(error)` tells that from a refusal. */
  stamp(file: string): Promise<number>
  /** The files below `folder` whose name ends in `ending` ('.atlas.yaml'). Never call it on a whole project: it does not skip `target/`. */
  list(folder: string, ending: string): Promise<readonly string[]>
}

/** Whether a rejection says that there is no such file, in the host's words or Node's. */
export function isMissing(error: unknown): boolean {
  const text = error instanceof Error ? error.message : String(error)
  return /\bos error [23]\b|ENOENT/.test(text)
}

/** The host's files below `root()`, an absolute path; '' while no project is open. */
export function hostFiles(root: () => string): ProjectFiles {
  const absolute = (file: string) => {
    const project = root()
    if (project === '') throw new Error('Open a project first.')
    return join(project, file)
  }
  return {
    readText: async (file) => readEditorFile(absolute(file)),
    readPicture: async (file) => readEditorImage(absolute(file)),
    stamp: async (file) => (await statEditorFile(absolute(file))).mtimeMs,
    list: async (folder, ending) => {
      const entries = await listEditorDir(absolute(folder), ending)
      return entries.filter((entry) => !entry.isDir).map((entry) => join(folder, entry.relPath))
    },
  }
}

const roots = (): paths.Roots => ({ project: '', content: '' })

const host = hostFiles(() => roots().project)
let installed: ProjectFiles | null = null

export function projectFiles(): ProjectFiles {
  return installed ?? host
}

/** For tests and the dev page; returns the undo. */
export function installProjectFiles(next: ProjectFiles): () => void {
  const before = installed
  installed = next
  return () => {
    installed = before
  }
}

/** `ref` as a component field or an assembly holds it, from the content root. Null when it leaves the project or the root is unknown. */
export function fromContentRoot(path: string): string | null {
  return paths.fromContentRoot(path, roots())
}

/** What a component field takes for `file`; may start with `../`. Null when the content root is unknown. */
export function toContentPath(file: string): string | null {
  return paths.toContentPath(file, roots())
}
