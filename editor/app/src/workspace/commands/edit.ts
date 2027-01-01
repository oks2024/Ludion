import { services } from '../services.ts'
import type { AppState } from '../store/appState.ts'
import { commandsStore } from '../store/commands.ts'
import { selectInPlay } from '../store/session.ts'
import type { EditorCommand } from './contract.ts'
import { activeTab, sceneInFront } from './target.ts'

/**
 * Undo or redo, of what is in front: a document's own history, in Play too; else the scene's, in
 * Edit only.
 */
function step(
  verb: 'undo' | 'redo',
  shortcut: EditorCommand['shortcut'],
): EditorCommand {
  const name = verb === 'undo' ? 'Undo' : 'Redo'
  const label = (s: AppState): string | null => {
    if (!sceneInFront(s)) return activeTab(s)?.[`${verb}Label`] ?? null
    return s.undo[`${verb}Label`] || null
  }
  return {
    id: `edit.${verb}`,
    title: (s) => {
      const done = label(s)
      return done === null ? name : `${name} ${done}`
    },
    group: 'Edit',
    icon: verb,
    shortcut,
    when: (s) => {
      if (!sceneInFront(s)) return activeTab(s)?.model?.[verb] !== undefined && label(s) !== null
      return s.session.mode === 'edit' && s.undo[verb === 'undo' ? 'canUndo' : 'canRedo']
    },
    reason: (s) => {
      if (!sceneInFront(s)) {
        const here = activeTab(s)?.model?.[verb] === undefined ? ' here' : ''
        return `There is nothing to ${verb}${here}.`
      }
      if (selectInPlay(s.session)) return 'Stop Play first.'
      return s.session.mode === 'edit' ? `There is nothing to ${verb}.` : 'Connect to the game first.'
    },
    run: (s) => (sceneInFront(s) ? services()[verb]() : activeTab(s)?.model?.[verb]?.()),
  }
}

const undo = step('undo', 'Mod+Z')
const redo = step('redo', ['Mod+Y', 'Mod+Shift+Z'])

const clearSelection: EditorCommand = {
  id: 'selection.clear',
  title: 'Deselect all',
  group: 'Edit',
  shortcut: 'Escape',
  when: (s) => sceneInFront(s) && s.selection.ids.length > 0,
  reason: () => 'Nothing is selected.',
  run: (s) => s.selection.clear(),
}

const palette: EditorCommand = {
  id: 'palette.open',
  title: 'Search commands',
  group: 'Tools',
  icon: 'search',
  shortcut: 'Mod+K',
  whileTyping: true,
  when: () => true,
  run: () => commandsStore.getState().setPaletteOpen(true),
}

export const EDIT_COMMANDS: readonly EditorCommand[] = [undo, redo, clearSelection, palette]
