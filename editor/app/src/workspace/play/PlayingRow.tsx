// The Animation card's first row: where the clip is, with a moving bar.

import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { ProtocolClient } from '../../protocol/client'
import type { InspectorTarget } from '../inspector/contract.ts'
import { entityKey, useSelection } from '../store/selection.ts'
import { useSession } from '../store/session.ts'
import type { EntityId } from '../store/types.ts'
import { FieldRow } from '../ui/FieldRow.tsx'
import { createProgress } from './clipProgress.ts'
import styles from './PlayingRow.module.css'
import { playingText, type PlayingState } from './playingText.ts'
import { selectionFeed, type FeedAnswer } from './selectionFeed.ts'

const names = () => ['Animation']

export function PlayingRow({ target }: { target: InspectorTarget }) {
  const client = useSession((s) => s.client)
  const selected = useSelection((s) => s.ids.length)
  if (client === null) return null
  return <Row key={entityKey(target.primary)} client={client} id={target.primary} selected={selected} />
}

function Row({ client, id, selected }: { client: ProtocolClient; id: EntityId; selected: number }) {
  const [progress] = useState(() => createProgress())
  const [state, setState] = useState<PlayingState | null>(null)
  const text = useRef<HTMLSpanElement>(null)
  const track = useRef<HTMLSpanElement>(null)
  const fill = useRef<HTMLSpanElement>(null)
  const several = selected > 1
  const shown: PlayingState | null = several
    ? { selected, animationKnown: true, reading: null, clip: '' }
    : state
  const latest = useRef(shown)
  latest.current = shown

  const paint = useRef(() => {
    const now = latest.current
    if (now === null || !text.current || !track.current || !fill.current) return
    const said = playingText(now, progress.time())
    text.current.textContent = said.text
    track.current.hidden = said.bar === null
    const percent = (said.bar ?? 0) * 100
    fill.current.style.width = `${percent}%`
    track.current.setAttribute('aria-valuenow', String(Math.round(percent)))
    track.current.setAttribute('aria-label', `Time through ${now.reading?.clip ?? 'the animation'}`)
  }).current

  useEffect(() => progress.watch(paint), [progress, paint])
  useLayoutEffect(paint)

  useEffect(() => {
    if (several) return
    const key = entityKey(id)
    let last: { frame: number; game: number; seconds: number } | null = null
    return selectionFeed(client).read({
      names,
      shown: names,
      onAnswer(answer: FeedAnswer) {
        const object = answer.objects.get(key)
        if (object === undefined) return
        const reading = object.animation ?? null
        const clip = (object.components.Animation as { clip?: string } | undefined)?.clip ?? ''
        const now = {
          frame: answer.frame ?? 0,
          game: answer.gameFrame ?? answer.frame ?? 0,
          seconds: reading?.seconds ?? 0,
        }
        let ticks = last === null ? 0 : now.game - last.game
        // An object on the real clock moves on while the game's own time is held.
        if (ticks === 0 && last !== null && now.seconds !== last.seconds) ticks = now.frame - last.frame
        last = now
        progress.reading(reading, ticks, answer.at)
        setState({ selected: 1, animationKnown: answer.animationKnown, reading, clip })
      },
    })
  }, [client, id, several, progress])

  if (shown === null) return null
  const { more } = playingText(shown, progress.time())
  return (
    <>
      <FieldRow label="Playing">
        <span ref={text} className={styles.text} />
        <span ref={track} className={styles.track} role="progressbar" aria-valuemin={0} aria-valuemax={100}>
          <span ref={fill} className={styles.fill} />
        </span>
      </FieldRow>
      {more.map((line) => (
        <div key={line} className={styles.more}>
          {line}
        </div>
      ))}
    </>
  )
}
