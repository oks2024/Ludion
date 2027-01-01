import { describe, expect, it } from 'vitest'
import type { ProtocolClient } from '../../protocol/client.ts'
import { pictureCard } from './pictureState.ts'
import type { StageState } from './stageSession.ts'

const client = {} as ProtocolClient
const failed = (reason: Extract<StageState, { kind: 'failed' }>['reason']): StageState => ({
  kind: 'failed',
  reason,
  detail: 'why',
})

describe('picture card', () => {
  it.each<[StageState, string, string | null]>([
    [{ kind: 'off' }, 'The preview stopped.', 'retry'],
    [
      { kind: 'starting' },
      'Preparing the preview. The first time can take a few minutes.',
      null,
    ],
    [{ kind: 'connecting' }, 'Connecting to the preview.', null],
    [{ kind: 'lost' }, 'Connection lost. Trying again...', null],
    [failed('missingScenes'), 'This project has no preview stage yet.', 'addScenes'],
    [failed('stopped'), 'The preview stopped.', 'retry'],
    [
      failed('busy'),
      'Another editor window is using the preview. Close it and try again.',
      'retry',
    ],
    [failed('noDesktop'), 'The preview needs the desktop editor.', null],
    [failed('other'), 'The preview could not start.', 'retry'],
    [failed('noAnswer'), 'The preview is not answering.', 'retry'],
  ])('%j', (state, text, action) => {
    expect(pictureCard(state, false)).toMatchObject({ text, action })
  })

  it('keeps the detail of a failure', () => {
    expect(pictureCard(failed('other'), false)?.detail).toBe('why')
  })

  it('says nothing over a live picture until it is late', () => {
    expect(pictureCard({ kind: 'live', client }, false)).toBeNull()
    expect(pictureCard({ kind: 'live', client }, true)?.text).toBe(
      'No picture yet. The preview is still working.',
    )
  })
})
