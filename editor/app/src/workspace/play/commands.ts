// Pause, Resume and Step.

import type { EditorCommand } from '../commands/contract.ts'
import type { AppState } from '../store/appState.ts'
import { playing, transport } from './control.ts'
import { playStore, selectPaused } from './playStore.ts'

const paused = (): boolean => selectPaused(playStore.getState())

const when = (s: AppState): boolean => playing(s) && !s.session.playBusy

const reason = (s: AppState): string => {
  if (s.session.connection !== 'connected') return 'Connect to the game first.'
  if (s.session.playBusy) return 'Wait for the game to finish switching.'
  return 'Press Play first.'
}

const pause: EditorCommand = {
  id: 'play.pause',
  title: () => (paused() ? 'Resume' : 'Pause'),
  group: 'Play',
  icon: 'pause',
  when,
  reason,
  run: () => (paused() ? transport().play() : transport().pause()),
}

const step: EditorCommand = {
  id: 'play.step',
  title: 'Step',
  group: 'Play',
  icon: 'step',
  shortcut: '.',
  when,
  reason,
  run: () => transport().step(),
}

export const PLAY_CONTROL_COMMANDS: readonly EditorCommand[] = [pause, step]
