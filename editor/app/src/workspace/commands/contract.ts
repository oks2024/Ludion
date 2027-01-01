// One thing the editor does: the menus, the buttons, the palette and the keyboard all use these.

import type { AppState } from '../store/appState.ts'
import type { IconName } from '../ui/icons.tsx'

export interface EditorCommand {
  readonly id: string
  readonly title: string | ((s: AppState) => string)
  readonly group: 'File' | 'Edit' | 'Create' | 'View' | 'Play' | 'Tools' | 'Help'
  readonly icon?: IconName
  /** As in `ui/shortcut.ts`; the first one is shown. */
  readonly shortcut?: string | readonly string[]
  /** Also fires from a text field: only `file.save` and `palette.open`. */
  readonly whileTyping?: true
  /** Its keys act only while the focus is in the object list, in the picture or nowhere. */
  readonly where?: 'objects'
  when(s: AppState): boolean
  /** One plain sentence, for when `when` is false. */
  reason?(s: AppState): string
  checked?(s: AppState): boolean
  run(s: AppState): void | Promise<void>
}

export function shortcutsOf(command: EditorCommand): readonly string[] {
  const { shortcut } = command
  if (shortcut === undefined) return []
  return typeof shortcut === 'string' ? [shortcut] : shortcut
}
