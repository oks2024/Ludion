import { describe, expect, it } from 'vitest'
import { playingText, type PlayingState } from './playingText.ts'
import type { AnimationReading } from './readAnimation.ts'

const walk: AnimationReading = { clip: 'walk', seconds: 0.1, length: 1, loops: true, speed: 1, rate: 1 / 60, layers: [] }
const state = (over: Partial<PlayingState> = {}): PlayingState => ({
  selected: 1,
  animationKnown: true,
  reading: walk,
  clip: 'walk',
  ...over,
})
const reading = (over: Partial<AnimationReading>) => state({ reading: { ...walk, ...over } })

describe('playingText', () => {
  it('says the time and fills the bar', () => {
    expect(playingText(state(), 0.1)).toEqual({ text: '0.10 of 1.0 s', bar: 0.1, more: [] })
    expect(playingText(reading({ frame: 'walk-3' }), 0.1).text).toBe('0.10 of 1.0 s, picture walk-3')
    expect(playingText(reading({ length: 150 }), 65.4).text).toBe('1:05 of 2:30')
  })

  it('says a clip has finished only once the shown time got there', () => {
    const over = reading({ loops: false, seconds: 1 })
    expect(playingText(over, 0.9).text).toBe('0.90 of 1.0 s')
    expect(playingText(over, 1)).toMatchObject({ text: 'Finished, 1.0 s', bar: 1 })
  })

  it('names the clip it changes from and each layer', () => {
    const mixed = reading({
      from: { clip: 'idle', weight: 0.4 },
      layers: [
        { name: 'wave', clip: 'wave', seconds: 0.3, length: 0.8, weight: 0.5 },
        { name: 'lean', clip: 'lean', seconds: 0, length: 1, weight: 1, blend: true },
      ],
    })
    expect(playingText(mixed, 0.1).more).toEqual(['Changing from idle', 'wave 0.30 of 0.8 s, 50%', 'lean, 100%'])
  })

  it('shows a blend of clips without seconds', () => {
    expect(playingText(reading({ blend: true }), 0.25)).toMatchObject({ text: 'walk, mixed', bar: 0.25 })
  })

  it('says why there is no time', () => {
    expect(playingText(state({ reading: null, clip: '' }), 0).text).toBe('No animation chosen.')
    expect(playingText(state({ reading: null }), 0).text).toBe(
      '"walk" does not play. This object has no animation of that name, or its file is missing.',
    )
    expect(playingText(state({ animationKnown: false, reading: null }), 0).text).toBe(
      'This version of the engine cannot show the time.',
    )
    expect(playingText(state({ selected: 2 }), 0)).toEqual({ text: 'Select one object to see its time.', bar: null, more: [] })
  })
})
