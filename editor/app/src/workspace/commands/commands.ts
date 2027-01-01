import type { EditorCommand } from './contract.ts'
import { CREATE_COMMANDS } from './create.ts'
import { EDIT_COMMANDS } from './edit.ts'
import { FILE_COMMANDS } from './file.ts'
import { HELP_COMMANDS } from './help.ts'
import { OBJECT_COMMANDS } from './object.ts'
import { PLAY_COMMANDS } from './play.ts'
import { VIEW_COMMANDS } from './view.ts'
import { WINDOW_COMMANDS } from './window.ts'

export const COMMANDS: readonly EditorCommand[] = [
  ...FILE_COMMANDS,
  ...EDIT_COMMANDS,
  ...VIEW_COMMANDS,
  ...PLAY_COMMANDS,
  ...WINDOW_COMMANDS,
  ...OBJECT_COMMANDS,
  ...CREATE_COMMANDS,
  ...HELP_COMMANDS,
]
