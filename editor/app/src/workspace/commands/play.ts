import { toDiagnostic } from '../../viewer/diagnostic'
import { services } from '../services.ts'
import type { AppState } from '../store/appState.ts'
import { selectStops } from '../store/session.ts'
import type { EditorCommand } from './contract.ts'

const stops = (s: AppState): boolean => selectStops(s.session)

const toggle: EditorCommand = {
  id: 'play.toggle',
  title: (s) => (stops(s) ? 'Stop' : 'Play'),
  group: 'Play',
  icon: 'play',
  shortcut: 'Mod+P',
  when: (s) => s.session.connection === 'connected' && !s.session.playBusy,
  reason: (s) =>
    s.session.playBusy ? 'Wait for the game to finish switching.' : 'Connect to the game first.',
  run: async (s) => {
    try {
      if (!stops(s)) {
        await services().play()
      } else if ((await services().stop()) === 'failed') {
        services().report({
          code: null,
          message: 'Stop did not work. Try again, or restart the game.',
          help: null,
        })
      }
    } catch (error) {
      services().report(toDiagnostic(error))
    }
  },
}

export const PLAY_COMMANDS: readonly EditorCommand[] = [toggle]
