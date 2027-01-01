// Play or Stop, Pause or Resume, Step and the speed of the game, in the top bar.

import { useState } from 'react'
import { COMMANDS } from '../commands/commands.ts'
import { useCommand } from '../commands/useCommand.ts'
import { useSession } from '../store/session.ts'
import { Button, Icon, Menu, Tooltip, type MenuEntry } from '../ui/index.ts'
import { PLAY_CONTROL_COMMANDS } from './commands.ts'
import { selectCanStop, selectInPlay, transport } from './control.ts'
import {
  playStore,
  selectHeld,
  selectPaused,
  selectSpeed,
  selectSpeedApplies,
  speedLabel,
  SPEEDS,
  usePlay,
} from './playStore.ts'
import styles from './Transport.module.css'

const LIST = [...COMMANDS, ...PLAY_CONTROL_COMMANDS]

const NO_WAY_BACK = 'End Play. There is no earlier scene to go back to.'

export function Transport() {
  const toggle = useCommand('play.toggle', LIST)
  // Also what makes the titles below follow the pause.
  const paused = usePlay(selectPaused)
  const held = usePlay(selectHeld)
  const pause = useCommand('play.pause', LIST)
  const step = useCommand('play.step', LIST)
  const playing = useSession(selectInPlay)
  const stops = useSession(selectCanStop)
  const stopTip = held ? 'Go back to the scene as it was' : NO_WAY_BACK
  const tip = stops ? stopTip : 'Run the game. Stop brings the scene back as it is now.'
  return (
    <div className={styles.transport}>
      {/* One element for Play and Stop, so that the focus stays on it. */}
      <Tooltip text={toggle.enabled ? tip : undefined}>
        <Button
          variant={stops ? 'ghost' : 'primary'}
          icon={stops ? 'stop' : 'play'}
          className={styles.button}
          disabledReason={toggle.reason}
          aria-keyshortcuts={toggle.shortcut}
          onClick={toggle.run}
        >
          {toggle.title}
        </Button>
      </Tooltip>
      {playing && (
        <Button
          variant={paused ? 'primary' : 'ghost'}
          icon={paused ? 'play' : 'pause'}
          className={styles.button}
          disabledReason={pause.reason}
          onClick={pause.run}
        >
          {pause.title}
        </Button>
      )}
      <Tooltip text={step.enabled ? 'Advance one frame (.)' : undefined}>
        <Button
          variant="ghost"
          icon="step"
          disabledReason={step.reason}
          aria-keyshortcuts={step.shortcut}
          onClick={step.run}
        >
          {step.title}
        </Button>
      </Tooltip>
      <SpeedMenu enabled={playing} />
    </div>
  )
}

function SpeedMenu({ enabled }: { enabled: boolean }) {
  const speed = usePlay(selectSpeed)
  const applies = usePlay(selectSpeedApplies)
  const [open, setOpen] = useState(false)
  const items: MenuEntry[] = SPEEDS.map((value) => ({
    kind: 'item',
    label: speedLabel(value),
    checked: applies && value === speed,
    run: () => {
      playStore.getState().set({ speed: value })
      transport().speedChosen()
      setOpen(false)
    },
  }))
  return (
    <Menu
      items={items}
      open={open && enabled}
      onOpenChange={(next) => setOpen(next && enabled)}
      align="end"
      trigger={
        <Button
          variant="ghost"
          aria-label="Speed of the game"
          disabledReason={enabled ? undefined : 'Press Play first.'}
        >
          {applies ? speedLabel(speed) : 'Speed'}
          <Icon name="chevron-down" size={12} />
        </Button>
      }
    />
  )
}
