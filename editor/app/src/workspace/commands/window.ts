import { connectDialogStore } from '../frame/connectDialog.ts'
import { orderTabs, tabOrderStore } from '../frame/tabOrder.ts'
import type { AppState } from '../store/appState.ts'
import { windowServices } from '../windowServices.ts'
import type { EditorCommand } from './contract.ts'

const projectOpen = (s: AppState): boolean => s.project.projectDir() !== ''

function tabStep(id: string, title: string, by: 1 | -1, shortcut: readonly string[]): EditorCommand {
  return {
    id,
    title,
    group: 'View',
    shortcut,
    when: (s) => s.documents.tabs.length > 1,
    reason: () => 'There is no other tab.',
    run: (s) => {
      const tabs = orderTabs(s.documents.tabs, tabOrderStore.getState().order)
      const at = tabs.findIndex((tab) => tab.id === s.documents.activeId)
      const next = tabs[(at + by + tabs.length) % tabs.length]
      if (next) s.documents.activate(next.id)
    },
  }
}

const openFolder: EditorCommand = {
  id: 'project.open',
  title: 'Open folder...',
  group: 'File',
  icon: 'folder',
  shortcut: 'Mod+O',
  when: () => true,
  run: async () => {
    const dir = await windowServices().pickProjectFolder()
    if (dir !== null) await windowServices().openProject(dir)
  },
}

const allProjects: EditorCommand = {
  id: 'project.all',
  title: 'All projects',
  group: 'File',
  when: projectOpen,
  reason: () => 'All projects are already shown.',
  run: () => windowServices().showStart(),
}

const connect: EditorCommand = {
  id: 'session.connect',
  title: 'Connect to another engine...',
  group: 'Tools',
  when: projectOpen,
  reason: () => 'Open a project first.',
  run: () => connectDialogStore.setState({ open: true }),
}

const disconnect: EditorCommand = {
  id: 'session.disconnect',
  title: 'Disconnect from the game',
  group: 'Tools',
  when: (s) => s.session.connection === 'connected',
  reason: () => 'Not connected to a game.',
  run: () => windowServices().disconnect(),
}

export const WINDOW_COMMANDS: readonly EditorCommand[] = [
  tabStep('tab.next', 'Next tab', 1, ['Ctrl+Tab', 'Ctrl+PageDown']),
  tabStep('tab.previous', 'Previous tab', -1, ['Ctrl+Shift+Tab', 'Ctrl+PageUp']),
  openFolder,
  allProjects,
  connect,
  disconnect,
]
