import { describe, expect, it } from 'vitest'
import { decideCentre, type CentreInput } from './centre.ts'

const input: CentreInput = {
  projectOpen: true,
  connection: 'connected',
  reconnecting: false,
  game: 'listening',
  tab: 'single',
}
const centre = (over: Partial<CentreInput>) => decideCentre({ ...input, ...over })

describe('decideCentre', () => {
  it('shows the start screen without a project', () => {
    expect(centre({ projectOpen: false })).toEqual({ kind: 'start' })
  })

  it('keeps the document while a session exists, also while it reconnects', () => {
    expect(centre({})).toEqual({ kind: 'document' })
    expect(centre({ tab: 'none' })).toEqual({ kind: 'empty' })
    expect(centre({ connection: 'connecting', reconnecting: true })).toEqual({ kind: 'document' })
  })

  it('keeps an asset tab usable without the game', () => {
    expect(centre({ connection: 'idle', game: 'stopped', tab: 'asset' })).toEqual({ kind: 'document' })
  })

  it('says what the build view does not', () => {
    expect(centre({ connection: 'idle', game: 'stopped' })).toEqual({ kind: 'build', line: 'stopped' })
    expect(centre({ connection: 'idle', game: 'listening' })).toEqual({ kind: 'build', line: 'disconnected' })
    expect(centre({ connection: 'error', game: 'stopped' })).toEqual({ kind: 'build', line: 'disconnected' })
    expect(centre({ connection: 'idle', game: 'starting' })).toEqual({ kind: 'build', line: null })
    expect(centre({ connection: 'idle', game: 'failed' })).toEqual({ kind: 'build', line: null })
  })
})
