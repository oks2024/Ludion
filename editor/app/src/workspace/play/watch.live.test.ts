// The shared poll against a real engine that is running the game.

import { join } from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { parseHierarchy } from '../../editor/hierarchy.ts'
import { copyGallery, engineUnavailable, serve, SLOW_MS, suiteFolder, type Served } from '../../editor/liveEngine.ts'
import { ProtocolClient } from '../../protocol/client.ts'
import { selectionStore } from '../store/selection.ts'
import { sessionStore } from '../store/session.ts'
import { createSelectionFeed, type FeedAnswer, type SelectionFeed } from './selectionFeed.ts'

const unavailable = await engineUnavailable()
if (unavailable !== null) console.warn(`watch.live.test.ts skipped: ${unavailable}`)

const pass = (ms: number) => new Promise((done) => setTimeout(done, ms))

describe.skipIf(unavailable !== null)(
  `watching against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temp = suiteFolder('ludion-watch-', (folder) => copyGallery(folder, ['assembly-ground.yaml', 'voxels']))
    let client: ProtocolClient
    const answers: (FeedAnswer & { key: string })[] = []
    let served: Served
    let feed: SelectionFeed
    let stop = () => {}
    let requests = 0

    /** What arrives during the next `ms`. */
    const during = async (ms: number) => {
      const from = answers.length
      const sent = requests
      await pass(ms)
      return { answers: answers.slice(from), requests: requests - sent }
    }

    /** One engine to a test: the helper stops every engine after each. */
    beforeEach(async () => {
      answers.length = 0
      served = await serve(join(temp, 'assembly-ground.yaml'), { paused: false })
      client = new ProtocolClient()
      await client.connect(served.url, SLOW_MS)
      const listed = await client.call({ method: 'query.entities', params: { filter: [], include: ['Name'] } })
      const { entity } = parseHierarchy(listed).find((row) => row.name === 'climber')!
      const callFull = client.callFull.bind(client)
      client.callFull = (command) => {
        requests += 1
        return callFull(command)
      }
      selectionStore.getState().select([entity])
      sessionStore.getState().set({ client, playHeld: false })
      sessionStore.getState().setMode('play')
      feed = createSelectionFeed(client)
      const key = `${entity.index}:${entity.generation}`
      stop = feed.read({
        names: () => ['Name', 'Animation'],
        shown: () => ['Animation'],
        onAnswer: (answer) => answers.push({ ...answer, key }),
      })
      await pass(1000)
    }, 120_000)

    afterEach(() => {
      stop()
      selectionStore.getState().clear()
      client.close()
    })

    it('gives at least seven answers a second while the game runs', async () => {
      const got = await during(1000)
      expect(got.answers.length).toBeGreaterThanOrEqual(7)
      expect(got.answers.at(-1)!.objects.get(got.answers.at(-1)!.key)!.world).toBeDefined()
    })

    it('adds no request for a second reader', async () => {
      let told = 0
      const leave = feed.read({ shown: () => ['Name'], onAnswer: () => (told += 1) })
      const got = await during(1000)
      leave()
      expect(told).toBeGreaterThanOrEqual(7)
      expect(got.requests).toBeLessThanOrEqual(got.answers.length + 1)
    })

    it('slows down while the game stands still', async () => {
      await client.call({ method: 'sim.pause' })
      await pass(800)
      const got = await during(1200)
      await client.call({ method: 'sim.resume' })
      expect(new Set(got.answers.map((a) => a.frame)).size).toBe(1)
      expect(got.requests).toBeLessThanOrEqual(5)
    })

    it('reads a clip that runs, stands on pause and wraps', async (context) => {
      const last = answers.at(-1)!
      context.skip(!last.animationKnown, 'this engine has no `animation` field yet')
      const readings = (list: typeof answers) => list.flatMap((a) => a.objects.get(a.key)?.animation ?? [])
      await pass(500)
      const running = readings((await during(2500)).answers)
      const seconds = running.map((reading) => reading.seconds)
      expect(new Set(seconds).size).toBeGreaterThan(5)
      expect(seconds.some((time, i) => i > 0 && time < seconds[i - 1]!)).toBe(running[0]!.length < 2.5)
      await client.call({ method: 'sim.pause' })
      await pass(500)
      const still = readings((await during(900)).answers)
      await client.call({ method: 'sim.resume' })
      expect(new Set(still.map((reading) => reading.seconds)).size).toBe(1)
    }, 20_000)
  },
)
