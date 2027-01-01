// Between the three ways to name a file: from the project folder, from the content root, and from
// the file that mentions it.

export interface Roots {
  /** Absolute; '' while unknown. */
  readonly project: string
  /** The folder scenes name files from; absolute, '' while unknown. */
  readonly content: string
}

const DRIVE = /^[A-Za-z]:/

function isRelative(path: string): boolean {
  return path !== '' && !path.startsWith('/') && !path.includes('\\') && !DRIVE.test(path)
}

/** `segments` with `.` and `..` applied to `base`; null when `..` climbs above its start. */
function follow(base: readonly string[], segments: readonly string[]): string[] | null {
  const out = [...base]
  for (const segment of segments) {
    if (segment === '' || segment === '.') continue
    if (segment !== '..') out.push(segment)
    else if (out.pop() === undefined) return null
  }
  return out
}

/** An absolute path as its head (`C:`, `//` or `/`) and its folders. */
function split(root: string): { head: string; folders: string[] } {
  const path = root.replace(/\\/g, '/')
  const head = DRIVE.exec(path)?.[0].toUpperCase() ?? (path.startsWith('//') ? '//' : '/')
  const rest = DRIVE.test(path) ? path.slice(2) : path
  return { head, folders: follow([], rest.split('/')) ?? [] }
}

/** `ref` as written in `file`, from that file's folder. Null when it leaves the project. */
export function besideFile(file: string, ref: string): string | null {
  if (!isRelative(ref)) return null
  const out = follow(file.split('/').slice(0, -1), ref.split('/'))
  return out === null || out.length === 0 ? null : out.join('/')
}

/** `path`, from the content root, as a project file. Null when it leaves the project. */
export function fromContentRoot(path: string, roots: Roots): string | null {
  if (!isRelative(path) || roots.project === '' || roots.content === '') return null
  const project = split(roots.project)
  const content = split(roots.content)
  const target = follow(content.folders, path.split('/'))
  if (target === null || content.head !== project.head) return null
  if (target.length <= project.folders.length) return null
  if (project.folders.some((folder, i) => target[i] !== folder)) return null
  return target.slice(project.folders.length).join('/')
}

/** The project file as a component field names it; may start with `../`. */
export function toContentPath(file: string, roots: Roots): string | null {
  if (!isRelative(file) || roots.project === '' || roots.content === '') return null
  const project = split(roots.project)
  const content = split(roots.content)
  const target = follow(project.folders, file.split('/'))
  if (target === null || content.head !== project.head) return null
  let shared = 0
  while (shared < content.folders.length && content.folders[shared] === target[shared]) shared++
  const up = content.folders.slice(shared).map(() => '..')
  return [...up, ...target.slice(shared)].join('/') || null
}
