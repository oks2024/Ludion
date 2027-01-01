import { services } from '../services.ts'
import type { EditorCommand } from './contract.ts'
import { activeTab, sceneInFront } from './target.ts'

const save: EditorCommand = {
  id: 'file.save',
  title: 'Save',
  group: 'File',
  shortcut: 'Mod+S',
  whileTyping: true,
  when: (s) => {
    const tab = activeTab(s)
    if (tab?.model?.save) return true
    return sceneInFront(s) && s.session.connection === 'connected'
  },
  reason: (s) =>
    sceneInFront(s) ? 'Connect to the game to save the scene.' : 'This view has nothing to save.',
  run: async (s) => {
    const tab = activeTab(s)
    if (tab?.model?.save) await s.documents.save(tab.id)
    else await services().saveScene()
  },
}

const close: EditorCommand = {
  id: 'tab.close',
  title: 'Close tab',
  group: 'File',
  icon: 'close',
  shortcut: 'Mod+W',
  when: (s) => {
    const tab = activeTab(s)
    return tab !== undefined && !tab.kind.single && !tab.closing
  },
  reason: () => 'There is no tab to close.',
  run: async (s) => {
    const tab = activeTab(s)
    if (tab) await s.documents.closeTab(tab.id)
  },
}

export const FILE_COMMANDS: readonly EditorCommand[] = [save, close]
