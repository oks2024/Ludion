// "Overlays", at the top right of the scene picture: what the picture shows besides the scene.

import { useEffect, useState } from 'react'
import { useSession } from '../../store/session.ts'
import { Badge, Button, Menu, type MenuEntry } from '../../ui/index.ts'
import { useOverlays } from './overlayStore.ts'
import { chooseOverlay, overlaySync } from './overlaySync.ts'
import {
  available,
  extraCount,
  OVERLAYS,
  partly,
  showsNothing,
  shownChoice,
} from './overlays.ts'
import styles from './OverlaysButton.module.css'

/** Time the game gets to draw a new choice before it is asked what it drew. */
const DRAWN_AFTER_MS = 500

export function OverlaysButton() {
  const connected = useSession((s) => s.connection === 'connected')
  const wanted = useOverlays((s) => s.wanted)
  const pending = useOverlays((s) => s.pending)
  const enabled = useOverlays((s) => s.enabled)
  const known = useOverlays((s) => s.known)
  const drawn = useOverlays((s) => s.drawn)
  const [open, setOpen] = useState(false)
  const shown = open && connected
  const ticks = shownChoice(wanted, pending, enabled, known)

  useEffect(() => {
    if (shown) overlaySync()?.refresh()
  }, [shown])
  useEffect(() => {
    if (!shown) return
    const timer = setTimeout(() => overlaySync()?.refresh(), DRAWN_AFTER_MS)
    return () => clearTimeout(timer)
  }, [shown, wanted])

  const items: MenuEntry[] = [
    { kind: 'heading', label: 'Show in the picture' },
    ...OVERLAYS.map((overlay): MenuEntry => {
      const can = available(overlay, known)
      let hint = overlay.hint
      if (can && partly(overlay, enabled)) hint = 'Partly shown by another program.'
      else if (showsNothing(overlay, ticks, drawn, known)) hint = 'Nothing to show in this scene.'
      return {
        kind: 'item',
        label: overlay.label,
        hint,
        checked: ticks[overlay.id],
        disabledReason: can ? undefined : 'This version of the engine cannot show this.',
        run: () => chooseOverlay(overlay.id, !ticks[overlay.id]),
      }
    }),
  ]
  const extra = extraCount(ticks, known)
  return (
    <Menu
      items={items}
      open={shown}
      onOpenChange={setOpen}
      align="end"
      trigger={
        <Button
          variant="ghost"
          icon="layers"
          className={styles.button}
          aria-label={extra > 0 ? `Overlays, ${extra} switched on` : 'Overlays'}
          disabledReason={connected ? undefined : 'Connect to the game first.'}
        >
          Overlays
          {extra > 0 && <Badge tone="neutral">{extra}</Badge>}
        </Button>
      }
    />
  )
}
