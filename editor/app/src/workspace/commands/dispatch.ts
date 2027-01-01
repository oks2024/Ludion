// From a key press to a command.

import { toDiagnostic } from '../../viewer/diagnostic'
import { services } from '../services.ts'
import { getAppState, type AppState } from '../store/appState.ts'
import { commandsStore } from '../store/commands.ts'
import {
  currentPlatform,
  formatShortcut,
  isTyping,
  matchShortcut,
  type Platform,
  type ShortcutEvent,
} from '../ui/shortcut.ts'
import { isPopupOpen } from '../ui/openPopup.ts'
import { COMMANDS } from './commands.ts'
import { shortcutsOf, type EditorCommand } from './contract.ts'

export interface KeyPress extends ShortcutEvent {
  readonly defaultPrevented: boolean
  readonly repeat: boolean
  /** The press belongs to a text field. */
  readonly typing: boolean
  /** A dialog, menu or list popup is open, which takes the keys. */
  readonly inModal: boolean
  /** The focus is in a part that is neither the object list nor the picture. */
  readonly elsewhere?: boolean
}

export type Resolution =
  | { readonly kind: 'run'; readonly command: EditorCommand }
  | { readonly kind: 'unavailable'; readonly reason: string }
  /** One of ours with Mod that runs nothing: the browser must not act on it either. */
  | { readonly kind: 'held' }
  | { readonly kind: 'none' }

const NONE: Resolution = { kind: 'none' }

const HAS_MODIFIER = /(^|\+)(Mod|Ctrl|Alt)\+/
const HAS_MOD = /(^|\+)Mod\+/

/** A text field's own: without them typing loses undo and the clipboard. */
const FIELD_OWN = ['A', 'C', 'V', 'X', 'Y', 'Z', 'Shift+Z'].map((key) => `Mod+${key}`)

/** Marks the parts where the keys of `where: 'objects'` act. */
export const OBJECT_KEYS_ATTRIBUTE = 'data-object-keys'

/** Text selected in another part stays the browser's to copy and paste. */
const CLIPBOARD_KEYS = ['Mod+C', 'Mod+V']

export function resolveKey(
  event: KeyPress,
  state: AppState,
  commands: readonly EditorCommand[],
  platform: Platform,
): Resolution {
  // A prevented press was handled already: `F`, `G` and `Home` by the view camera's own listener.
  if (event.defaultPrevented) return NONE
  const away = (command: EditorCommand) => event.elsewhere && command.where === 'objects'
  const found = commands.map((command) => ({
    command,
    hits: shortcutsOf(command).flatMap((shortcut) => {
      if (away(command) && CLIPBOARD_KEYS.includes(shortcut)) return []
      const match = matchShortcut(event, shortcut, platform)
      return match === null ? [] : [{ shortcut, exact: match === 'exact' }]
    }),
  }))
  // A key that types one command's character is not also another's by its position.
  const typed = found.some(({ hits }) => hits.some((hit) => hit.exact))
  const ours = found.some(({ hits }) =>
    hits.some((hit) => HAS_MOD.test(hit.shortcut) && (hit.exact || !typed)),
  )
  const fieldOwn =
    event.typing && FIELD_OWN.some((own) => matchShortcut(event, own, platform) !== null)
  const held: Resolution = ours && !fieldOwn ? { kind: 'held' } : NONE
  if (event.repeat || event.inModal) return held

  const matches = found.flatMap(({ command, hits }) => {
    if ((event.typing && !command.whileTyping) || away(command)) return []
    // Without a modifier, a key the picture holds belongs to the game or the camera.
    const open = hits.filter(
      (hit) => !state.session.pictureHasKeys || HAS_MODIFIER.test(hit.shortcut),
    )
    return open.length === 0 ? [] : [{ command, exact: open.some((hit) => hit.exact) }]
  })
  const anyExact = matches.some((match) => match.exact)
  let unavailable: Resolution | null = null
  for (const { command, exact } of matches) {
    if (anyExact && !exact) continue
    if (command.when(state)) return { kind: 'run', command }
    unavailable ??= { kind: 'unavailable', reason: command.reason?.(state) ?? '' }
  }
  return unavailable ?? held
}

/** Runs the command and reports what it throws. */
export async function runCommand(command: EditorCommand): Promise<void> {
  commandsStore.getState().ran(command.id)
  try {
    await command.run(getAppState())
  } catch (error) {
    services().report(toDiagnostic(error))
  }
}

export function installShortcuts(
  target: Window,
  commands: readonly EditorCommand[] = COMMANDS,
): () => void {
  // Looked up before anybody acts on the press: Escape has closed its popup by the time it arrives.
  let popupOpen = false
  const onKeyDownFirst = (): void => {
    popupOpen = isPopupOpen(target.document)
  }
  const onKeyDown = (event: KeyboardEvent): void => {
    const typing = isTyping(event.target)
    const focused = target.document.activeElement
    const elsewhere =
      focused !== null &&
      focused !== target.document.body &&
      focused.closest(`[${OBJECT_KEYS_ATTRIBUTE}]`) === null
    const resolution = resolveKey(
      {
        key: event.key,
        code: event.code,
        ctrlKey: event.ctrlKey,
        metaKey: event.metaKey,
        shiftKey: event.shiftKey,
        altKey: event.altKey,
        defaultPrevented: event.defaultPrevented,
        repeat: event.repeat,
        typing,
        inModal: popupOpen,
        elsewhere,
      },
      getAppState(),
      commands,
      currentPlatform(),
    )
    if (resolution.kind === 'none') return
    event.preventDefault()
    if (resolution.kind !== 'run') return
    // A field commits its draft when it loses the focus, so that the save includes it.
    if (typing) (target.document.activeElement as HTMLElement | null)?.blur()
    void runCommand(resolution.command)
  }
  target.addEventListener('keydown', onKeyDownFirst, true)
  target.addEventListener('keydown', onKeyDown)
  return () => {
    target.removeEventListener('keydown', onKeyDownFirst, true)
    target.removeEventListener('keydown', onKeyDown)
  }
}

export interface Clash {
  readonly a: string
  readonly b: string
  readonly shortcut: string
}

/** The pairs of commands that share a shortcut and can both be available at once. */
export function clashes(
  commands: readonly EditorCommand[],
  states: readonly AppState[],
  platform: Platform,
): Clash[] {
  const keysOf = (c: EditorCommand) => shortcutsOf(c).map((s) => formatShortcut(s, platform))
  return commands.flatMap((a, at) =>
    commands.slice(at + 1).flatMap((b) => {
      const shortcut = keysOf(a).find((key) => keysOf(b).includes(key))
      if (shortcut === undefined) return []
      const both = states.some((state) => a.when(state) && b.when(state))
      return both ? [{ a: a.id, b: b.id, shortcut }] : []
    }),
  )
}
