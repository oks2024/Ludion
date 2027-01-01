// What the Playing row says.

import type { AnimationReading, ClipLayer } from './readAnimation.ts'

export interface PlayingState {
  readonly selected: number
  readonly animationKnown: boolean
  readonly reading: AnimationReading | null
  /** The clip the `Animation` component names. */
  readonly clip: string
}

export interface PlayingText {
  readonly text: string
  /** 0 to 1, or null for no bar. */
  readonly bar: number | null
  readonly more: readonly string[]
}

const pad = (n: number) => String(n).padStart(2, '0')

function clockText(seconds: number): string {
  const whole = Math.floor(seconds)
  return `${Math.floor(whole / 60)}:${pad(whole % 60)}`
}

const lengthText = (length: number) => length.toFixed(length < 0.1 ? 2 : 1)

const span = (seconds: number, length: number) =>
  length > 60
    ? `${clockText(seconds)} of ${clockText(length)}`
    : `${seconds.toFixed(2)} of ${lengthText(length)} s`

const percent = (weight: number) => `${Math.round(weight * 100)}%`

const layerText = (layer: ClipLayer) =>
  layer.blend
    ? `${layer.name}, ${percent(layer.weight)}`
    : `${layer.name} ${span(layer.seconds, layer.length)}, ${percent(layer.weight)}`

const say = (text: string): PlayingText => ({ text, bar: null, more: [] })

/** `time` is the time on screen, which runs a little behind the reading. */
export function playingText({ selected, animationKnown, reading, clip }: PlayingState, time: number): PlayingText {
  if (selected > 1) return say('Select one object to see its time.')
  if (!animationKnown) return say('This version of the engine cannot show the time.')
  if (reading === null) {
    return say(
      clip === ''
        ? 'No animation chosen.'
        : `"${clip}" does not play. This object has no animation of that name, or its file is missing.`,
    )
  }
  const { length, loops, blend, frame, from, layers } = reading
  const more = [...(from && from.clip !== '' ? [`Changing from ${from.clip}`] : []), ...layers.map(layerText)]
  const ended = !loops && reading.seconds >= length && time >= length
  const bar = length > 0 ? Math.min(1, Math.max(0, time / length)) : 0
  if (blend) return { text: `${reading.clip}, mixed`, bar, more }
  if (ended) {
    const total = length > 60 ? clockText(length) : `${lengthText(length)} s`
    return { text: `Finished, ${total}`, bar: 1, more }
  }
  const picture = frame === undefined ? '' : `, picture ${frame}`
  return { text: `${span(time, length)}${picture}`, bar, more }
}
