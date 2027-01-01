import type { EditorCommand } from './contract.ts'
import { EDIT_COMMANDS } from './edit.ts'
import { FILE_COMMANDS } from './file.ts'
import { PLAY_COMMANDS } from './play.ts'
import { VIEW_COMMANDS } from './view.ts'

export const COMMANDS: readonly EditorCommand[] = [
  ...FILE_COMMANDS,
  ...EDIT_COMMANDS,
  ...VIEW_COMMANDS,
  ...PLAY_COMMANDS,
]
