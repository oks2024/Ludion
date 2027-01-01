import { useCommand } from '../commands/useCommand.ts'
import type { PanelSide } from '../store/panels.ts'
import { IconButton } from '../ui/index.ts'

/** In the order the panels stand: left, bottom, right. */
const SIDES: readonly PanelSide[] = ['left', 'bottom', 'right']

function PanelButton({ side }: { side: PanelSide }) {
  const command = useCommand(`view.${side}`)
  return (
    <IconButton
      icon={`panel-${side}`}
      label={command.title}
      shortcut={command.shortcut}
      pressed={command.checked}
      disabledReason={command.reason}
      onClick={command.run}
    />
  )
}

export function PanelButtons() {
  return SIDES.map((side) => <PanelButton key={side} side={side} />)
}
