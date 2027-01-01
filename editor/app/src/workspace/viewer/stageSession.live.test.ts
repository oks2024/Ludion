// The stage session against a real engine: what an earlier client left set does not reach a picture.

import { join } from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { copyGallery, engineUnavailable, serve, SLOW_MS, suiteFolder } from '../../editor/liveEngine.ts'
import { ProtocolClient } from '../../protocol/client.ts'
import type { StageStatus } from '../../shell/host.ts'
import { createStageSession, type StageHost } from './stageSession.ts'

const unavailable = await engineUnavailable()
if (unavailable !== null) console.warn(`stageSession.live.test.ts skipped: ${unavailable}`)

describe.skipIf(unavailable !== null)(
  `stage session against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temp = suiteFolder('ludion-stage-', (folder) => copyGallery(folder, ['assembly-ground.yaml', 'voxels']))

    it(
      'attaches to a running stage at normal speed with no debug drawing',
      async () => {
        const scene = join(temp, 'assembly-ground.yaml')
        const { url, child } = await serve(scene, { paused: false })
        const plain = new ProtocolClient()
        const clients: ProtocolClient[] = []
        try {
          await plain.connect(url, SLOW_MS)
          await plain.call({ method: 'sim.pause' })
          await plain.call({ method: 'sim.set_speed', params: { speed: 2 } })
          await plain.call({
            method: 'render.debug',
            params: { categories: ['motor'], view: 'ssr_confidence' },
          })

          const listening: StageStatus = {
            slot: 'model',
            phase: 'listening',
            url,
            scene,
            message: null,
            code: null,
            listener: null,
          }
          const host: StageHost = {
            available: true,
            status: () => Promise.resolve(listening),
            start: () => Promise.resolve(listening),
            restart: () => Promise.resolve(listening),
            stop: () => Promise.resolve(),
            watchStatus: () => Promise.resolve(() => {}),
            addScenes: () => Promise.resolve(),
          }
          const stage = createStageSession({
            slot: 'model',
            host,
            createClient: () => {
              const client = new ProtocolClient()
              clients.push(client)
              return client
            },
          })
          stage.lease(scene)
          const attached = stage.attach(scene)
          await vi.waitFor(() => expect(stage.getState().kind).toBe('live'), { timeout: SLOW_MS })

          const described = await plain.call({ method: 'engine.describe' })
          expect(described).toMatchObject({
            description: { run: { state: 'running', speed: 1 } },
          })
          const debug = await plain.call({ method: 'render.debug', params: {} })
          expect(debug).toMatchObject({ enabled: [] })
          expect((debug as { view?: unknown }).view ?? null).toBeNull()
          attached.detach()
        } finally {
          for (const client of clients) client.close()
          plain.close()
          child.kill()
        }
      },
      120_000,
    )
  },
)
