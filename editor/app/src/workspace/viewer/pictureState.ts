// What lies over the engine picture: a card that says why there is none and what to do, or nothing.

import type { StageFailure, StageState } from './stageSession.ts'

export interface PictureCard {
  /** `over` dims the last picture; the others stand in its place. */
  tone: 'busy' | 'problem' | 'over'
  text: string
  action: 'retry' | 'addScenes' | null
  detail: string | null
}

/** How long a live engine may send nothing before the picture says so. */
export const NO_FRAME_AFTER_MS = 5000

const FAILURES: Record<StageFailure, Pick<PictureCard, 'text' | 'action'>> = {
  missingScenes: { text: 'This project has no preview stage yet.', action: 'addScenes' },
  stopped: { text: 'The preview stopped.', action: 'retry' },
  busy: {
    text: 'Another editor window is using the preview. Close it and try again.',
    action: 'retry',
  },
  noDesktop: { text: 'The preview needs the desktop editor.', action: null },
  noAnswer: { text: 'The preview is not answering.', action: 'retry' },
  other: { text: 'The preview could not start.', action: 'retry' },
}

const card = (
  tone: PictureCard['tone'],
  text: string,
  action: PictureCard['action'] = null,
  detail: string | null = null,
): PictureCard => ({ tone, text, action, detail })

/** `late`: live for {@link NO_FRAME_AFTER_MS} without a frame. */
export function pictureCard(state: StageState, late: boolean): PictureCard | null {
  switch (state.kind) {
    case 'off':
      return card('problem', FAILURES.stopped.text, 'retry')
    case 'starting':
      return card('busy', 'Preparing the preview. The first time can take a few minutes.')
    case 'connecting':
      return card('busy', 'Connecting to the preview.')
    case 'lost':
      return card('over', 'Connection lost. Trying again...')
    case 'failed': {
      const { text, action } = FAILURES[state.reason]
      return card('problem', text, action, state.detail)
    }
    case 'live':
      return late ? card('busy', 'No picture yet. The preview is still working.') : null
  }
}
