// The playhead clock against a real engine: a paused stage takes the writes and its time stands.

import { cpSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterAll, describe, expect, it } from 'vitest'
import { engineUnavailable, repo, serve, SLOW_MS } from '../../editor/liveEngine.ts'
import { parseHierarchy } from '../../editor/hierarchy.ts'
import { ProtocolClient } from '../../protocol/client.ts'
import { createPlayheadClock } from './playheadClock.ts'

const unavailable = await engineUnavailable()
if (unavailable !== null) console.warn(`playheadClock.live.test.ts skipped: ${unavailable}`)

describe.skipIf(unavailable !== null)(
  `playhead clock against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temp = mkdtempSync(join(tmpdir(), 'ludion-playhead-'))
    cpSync(join(repo, 'examples', 'gallery'), temp, { recursive: true })
    afterAll(() => rmSync(temp, { recursive: true, force: true, maxRetries: 5 }), SLOW_MS)

    it(
      'moves an animated object forward and back without moving the sim',
      async () => {
        const { url, child } = await serve(join(temp, 'assembly-ground.yaml'), { paused: true })
        const client = new ProtocolClient()
        try {
          await client.connect(url, SLOW_MS)
          const listed = await client.call({
            method: 'query.entities',
            params: { filter: [], include: ['Name'] },
          })
          const { entity } = parseHierarchy(listed).find((row) => row.name === 'climber')!
          const read = (component: string) =>
            client.callFull({ method: 'component.get', params: { entity, component } })

          let sent: Promise<unknown> = Promise.resolve()
          const errors: unknown[] = []
          const clock = createPlayheadClock({
            call: (command) => (sent = client.call(command)),
            entity,
            clip: 'idle',
            length: 1,
            step: 1 / 30,
            loops: true,
            onError: (error) => errors.push(error),
          })
          await clock.start()
          await sent
          const before = await read('Animation')
          expect(before.body).toMatchObject({
            value: { clip: 'idle', clock: { playhead: { index: entity.index } } },
          })

          for (const time of [0.5, 0.25]) {
            clock.seek(time)
            await sent
            const playhead = await read('Playhead')
            expect(playhead.body).toMatchObject({ value: { at: time * 60 } })
            expect(playhead.frame).toBe(before.frame)
          }
          expect(errors).toEqual([])
          clock.dispose()
        } finally {
          client.close()
          child.kill()
        }
      },
      120_000,
    )
  },
)
