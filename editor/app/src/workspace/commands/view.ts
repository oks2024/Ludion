import type { PanelSide } from '../store/panels.ts'
import type { IconName } from '../ui/icons.tsx'
import type { EditorCommand } from './contract.ts'

function panel(side: PanelSide, title: string, icon: IconName, shortcut: string): EditorCommand {
  return {
    id: `view.${side}`,
    title,
    group: 'View',
    icon,
    shortcut,
    when: () => true,
    checked: (s) => !s.panels[`${side}Hidden`],
    run: (s) => s.panels.toggle(side),
  }
}

export const VIEW_COMMANDS: readonly EditorCommand[] = [
  panel('left', 'Left panel', 'panel-left', '['),
  panel('right', 'Right panel', 'panel-right', ']'),
  panel('bottom', 'Bottom panel', 'panel-bottom', '`'),
]
