// A command: a menu entry, a palette entry and a shortcut at once.

import type { EditorCommand } from '../commands/contract.ts'
import { services } from '../services.ts'

export const noteCommand: EditorCommand = {
  id: 'note.count',
  title: 'Count selected objects',
  group: 'Tools',
  shortcut: 'Mod+Shift+K',
  when: (s) => s.selection.ids.length > 0,
  reason: () => 'Select an object first.',
  run: (s) => {
    services().report({ code: null, message: `${s.selection.ids.length} selected`, help: null })
  },
}
