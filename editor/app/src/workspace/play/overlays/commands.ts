// "Show colliders" and the like, for the palette.

import type { EditorCommand } from '../../commands/contract.ts'
import type { AppState } from '../../store/appState.ts'
import { overlayStore } from './overlayStore.ts'
import { chooseOverlay, shownOverlays } from './overlaySync.ts'
import { available, OVERLAYS, type Overlay } from './overlays.ts'

const NAMES: Record<Overlay['id'], string> = {
  icons: 'icons',
  colliders: 'colliders',
  paths: 'paths',
  sight: 'AI sight',
  navigation: 'navigation',
  zones: 'zones',
}

const command = (overlay: Overlay): EditorCommand => {
  const can = (): boolean => available(overlay, overlayStore.getState().known)
  const on = (): boolean => can() && shownOverlays()[overlay.id]
  const connected = (s: AppState): boolean => s.session.connection === 'connected'
  return {
    id: `overlay.${overlay.id}`,
    title: () => `${on() ? 'Hide' : 'Show'} ${NAMES[overlay.id]}`,
    group: 'View',
    icon: 'layers',
    when: (s) => connected(s) && can(),
    reason: (s) =>
      connected(s)
        ? 'This version of the engine cannot show this.'
        : 'Connect to the game first.',
    run: () => chooseOverlay(overlay.id, !on()),
  }
}

export const OVERLAY_COMMANDS: readonly EditorCommand[] = OVERLAYS.map(command)
