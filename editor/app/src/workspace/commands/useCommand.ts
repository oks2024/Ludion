// A command as a button or a menu item shows it.

import { useCallback, useRef, useSyncExternalStore } from 'react'
import { getAppState, watchAppState } from '../store/appState.ts'
import { formatShortcut } from '../ui/shortcut.ts'
import { COMMANDS } from './commands.ts'
import { shortcutsOf, type EditorCommand } from './contract.ts'
import { runCommand } from './dispatch.ts'

export interface CommandView {
  readonly title: string
  readonly enabled: boolean
  /** Why it is not enabled. */
  readonly reason?: string
  readonly checked?: boolean
  /** As written for this system. */
  readonly shortcut?: string
  run(): void
}

type Shown = Omit<CommandView, 'run'>

function shownNow(command: EditorCommand): Shown {
  const state = getAppState()
  const enabled = command.when(state)
  const [shortcut] = shortcutsOf(command)
  return {
    title: typeof command.title === 'string' ? command.title : command.title(state),
    enabled,
    reason: enabled ? undefined : command.reason?.(state),
    checked: command.checked?.(state),
    shortcut: shortcut === undefined ? undefined : formatShortcut(shortcut),
  }
}

export function useCommand(id: string, commands: readonly EditorCommand[] = COMMANDS): CommandView {
  const command = commands.find((c) => c.id === id)
  if (command === undefined) throw new Error(`There is no command "${id}".`)
  const held = useRef<Shown | null>(null)
  const snapshot = (): Shown => {
    const next = shownNow(command)
    const last = held.current
    const same =
      last !== null &&
      (Object.keys(next) as (keyof Shown)[]).every((key) => last[key] === next[key])
    if (!same) held.current = next
    return held.current!
  }
  const shown = useSyncExternalStore(watchAppState, snapshot)
  const run = useCallback(() => {
    if (command.when(getAppState())) void runCommand(command)
  }, [command])
  return { ...shown, run }
}
