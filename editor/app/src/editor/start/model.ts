// What the start screen says and how it reads typed text. No React, no host calls.

import type { BuildReadiness, FolderReport, Found } from './host.ts'

/** The folder a project name makes: '' when nothing usable is left. */
export function folderName(text: string): string {
  const slug = text
    .normalize('NFKD')
    .replace(/\p{M}/gu, '')
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, '-')
    .replace(/^[-_]+|[-_]+$/g, '')
  return /^\d/.test(slug) ? `game-${slug}` : slug
}

const SETTINGS_FILE = /[\\/]ludion\.toml$/i

/** The folder a pasted text names, `null` when it names none. */
export function pastedFolder(text: string): string | null {
  let path = text.trim()
  if (/[\r\n]/.test(path)) return null
  path = path.replace(/^(["'])(.*)\1$/, '$2').trim()
  if (/^file:\/\/\//i.test(path)) {
    path = path.slice('file://'.length).replace(/^\/([a-z]:)/i, '$1')
    try {
      path = decodeURIComponent(path)
    } catch {
      return null
    }
  }
  if (SETTINGS_FILE.test(path)) {
    path = path.replace(SETTINGS_FILE, '')
    if (path === '') path = '/'
    else if (/^[a-z]:$/i.test(path)) path += '\\'
  }
  return /^([a-z]:[\\/]|\\\\|\/)/i.test(path) ? path : null
}

const MONTHS = [
  'January',
  'February',
  'March',
  'April',
  'May',
  'June',
  'July',
  'August',
  'September',
  'October',
  'November',
  'December',
]

/** The number of the local calendar day. */
function day(date: Date): number {
  return Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / 86_400_000
}

export function openedText(opened: number | null, now: number): string {
  if (opened === null) return ''
  const age = now - opened
  if (age < 0) return 'Opened today'
  if (age < 60_000) return 'Opened just now'
  const minutes = Math.floor(age / 60_000)
  if (minutes < 60) return `Opened ${minutes} ${minutes === 1 ? 'minute' : 'minutes'} ago`
  const date = new Date(opened)
  const days = day(new Date(now)) - day(date)
  if (days === 0) return 'Opened today'
  if (days === 1) return 'Opened yesterday'
  if (days <= 6) return `Opened ${days} days ago`
  return `Opened ${date.getDate()} ${MONTHS[date.getMonth()]} ${date.getFullYear()}`
}

/** The folder that holds `path`, cut in the middle when longer than `max`. */
export function placeText(path: string, max = 36): string {
  const trimmed = path.replace(/[\\/]+$/, '')
  const cut = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  let parent = cut < 0 ? '' : trimmed.slice(0, cut)
  if (cut === 0) parent = '/'
  else if (/^[a-z]:$/i.test(parent)) parent += '\\'
  if (parent.length <= max) return parent
  const head = Math.floor((max - 1) * 0.4)
  return `${parent.slice(0, head)}…${parent.slice(parent.length - (max - 1 - head))}`
}

/** `name` inside `place`, with the separator `place` uses. */
export function joinPath(place: string, name: string): string {
  const separator = place.includes('\\') ? '\\' : '/'
  return `${place.replace(/[\\/]+$/, '')}${separator}${name}`
}

export type FolderAction = 'openAbove' | 'makeHere' | 'checkAgain' | 'choose'

export interface FolderScreen {
  title: string
  text: string
  details: string | null
  /** Projects found inside the folder, each with its own Open. */
  found: Found[]
  /** Said when the search stopped before the end. */
  more: string | null
  /** The first one is the main offer. */
  actions: { action: FolderAction; label: string }[]
}

const CHOOSE = { action: 'choose', label: 'Choose another folder' } as const
const CHECK = { action: 'checkAgain', label: 'Check again' } as const

export function folderScreen(report: Exclude<FolderReport, { kind: 'project' }>): FolderScreen {
  const screen: FolderScreen = {
    title: '',
    text: '',
    details: null,
    found: [],
    more: null,
    actions: [],
  }
  switch (report.kind) {
    case 'notProject': {
      const { above, inside } = report
      screen.found = inside
      screen.more = report.more ? 'There are more. Only the first ones are listed.' : null
      screen.actions = above
        ? [{ action: 'openAbove', label: `Open ${above.name}` }, CHOOSE]
        : [{ action: 'makeHere', label: 'Make a new project here' }, CHOOSE]
      if (inside.length > 0) {
        screen.title = 'This folder is not a project, but it holds some'
        screen.text = 'Open one of the projects found in it.'
      } else if (above) {
        screen.title = `This folder is part of the project ${above.name}`
        screen.text = 'Open the project to work with what is in this folder.'
      } else {
        screen.title = 'There is no project in this folder'
        screen.text = 'A project is a folder that holds a settings file (ludion.toml).'
      }
      return screen
    }
    case 'broken':
      return {
        ...screen,
        title: 'The settings file of this project has a mistake',
        text:
          'Correct ludion.toml in this folder, or ask whoever writes the game’s code, then check again.',
        details: report.details,
        actions: [CHECK, CHOOSE],
      }
    case 'missing':
      return {
        ...screen,
        title: 'This folder was not found',
        text: 'It was moved, deleted, or its drive is not connected.',
        actions: [CHECK, CHOOSE],
      }
    case 'notFolder':
      return {
        ...screen,
        title: 'This is a file, not a folder',
        text: 'Choose the folder that holds the project.',
        actions: [CHOOSE],
      }
    case 'unreadable':
      return {
        ...screen,
        title: 'This folder cannot be read',
        text: 'Your account may not be allowed to read it. Change the folder’s permissions, then check again.',
        details: report.details,
        actions: [CHECK],
      }
  }
}

export interface BuildNoteText {
  sentence: string
  details: string[]
}

const RUST_SENTENCE = 'This computer can view and edit projects, but cannot build games yet.'
const RUST_DETAILS =
  'Building a game needs Rust. Install it from rustup.rs, then come back here: this note goes away by itself.'
const SOURCE_SENTENCE =
  'New projects made on this computer can be viewed and edited, but not built yet.'
const SOURCE_DETAILS =
  'Building a new project needs the engine’s source code, and this editor came without it. Ask whoever gave you the editor for it. Projects that have their own engine folder still build.'

export function buildNote(readiness: BuildReadiness | null): BuildNoteText | null {
  if (!readiness || (readiness.rust && readiness.engineSource)) return null
  const details = []
  if (!readiness.rust) details.push(RUST_DETAILS)
  if (!readiness.engineSource) details.push(SOURCE_DETAILS)
  return { sentence: readiness.rust ? SOURCE_SENTENCE : RUST_SENTENCE, details }
}
