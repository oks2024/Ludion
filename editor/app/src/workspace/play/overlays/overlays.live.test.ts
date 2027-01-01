// The overlays against a real engine: the categories come and go, the picture shows them, and the
// scene and its count of edits do not move.
//
// The server runs over a temporary copy of three gallery scenes and writes only there.

import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { gateClient } from '../../../editor/editGate.ts'
import {
  copyGallery,
  engineUnavailable,
  serve,
  SLOW_MS,
  suiteFolder,
  testFolder,
} from '../../../editor/liveEngine.ts'
import { ProtocolClient, ProtocolError } from '../../../protocol/client.ts'
import { createOverlayStore } from './overlayStore.ts'
import { createOverlaySync } from './overlaySync.ts'
import type { OverlayId } from './overlays.ts'

const unavailable = await engineUnavailable()
if (unavailable !== null) console.warn(`overlays.live.test.ts skipped: ${unavailable}`)

/**
 * Each scene, an overlay, and whether the plain server draws anything for it. It draws no 2D
 * collision shapes, and what characters see needs a game that runs perception.
 */
const CASES: readonly { scene: string; id: OverlayId; category: string; draws: boolean }[] = [
  { scene: 'colliders.yaml', id: 'colliders', category: 'colliders', draws: false },
  { scene: 'nav.yaml', id: 'colliders', category: 'colliders', draws: true },
  { scene: 'nav.yaml', id: 'navigation', category: 'nav', draws: true },
  { scene: 'perception.yaml', id: 'sight', category: 'perception', draws: false },
]

interface Describe {
  readonly description: { readonly run: { readonly edits: number } }
}

describe.skipIf(unavailable !== null)(
  `overlays against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temp = suiteFolder('ludion-overlays-', (folder) =>
      copyGallery(folder, [...new Set(CASES.map((c) => c.scene))]),
    )

    it.each(CASES)(
      'switches $category on and off in $scene without touching it',
      async ({ scene, id, category, draws }) => {
        const folder = testFolder(temp)
        writeFileSync(join(folder, scene), readFileSync(join(temp, scene)))
        const { url, child } = await serve(join(folder, scene), { paused: true })
        const client = gateClient(new ProtocolClient(), () => 0, () => {})
        const other = new ProtocolClient()
        try {
          await client.connect(url, SLOW_MS)
          await other.connect(url, SLOW_MS)
          await other.call({ method: 'sim.step', params: { ticks: 2 } })
          await other.call({ method: 'render.debug', params: { categories: ['motor'] } })

          const edits = async () =>
            ((await other.call({ method: 'engine.describe' })) as unknown as Describe).description
              .run.edits
          /** The saved file's bytes. */
          const saved = async () => {
            await other.call({ method: 'scene.save', params: { path: scene } })
            return readFileSync(join(folder, scene))
          }
          /** The picture, or null where the engine draws nothing. */
          const picture = async () => {
            try {
              const shot = await other.call({ method: 'render.screenshot', params: {} })
              return JSON.stringify(shot)
            } catch (error) {
              if (!(error instanceof ProtocolError)) throw error
              console.warn(`${scene}: no picture (${error.diagnosticMessage})`)
              return null
            }
          }
          const enabled = async () =>
            (await other.call({ method: 'render.debug', params: {} })) as unknown as {
              enabled: string[]
              drawn: string[]
            }

          const before = await saved()
          const count = await edits()
          const clean = await picture()

          const problems: string[] = []
          const store = createOverlayStore()
          const sync = createOverlaySync({
            client: () => client,
            store,
            report: (problem) => void problems.push(problem.message),
          })
          sync.clientChanged()
          store.getState().setChoice(id, true)
          sync.chosen()
          await sync.idle()
          const on = await enabled()
          expect(on.enabled).toEqual(expect.arrayContaining(['motor', category]))
          expect(on.drawn.includes(category)).toBe(draws)
          const shown = await picture()
          if (clean !== null && shown !== null) {
            if (draws) expect(shown).not.toBe(clean)
            else expect(shown).toBe(clean)
          }

          store.getState().setChoice(id, false)
          sync.chosen()
          await sync.idle()
          expect((await enabled()).enabled).toEqual(['motor'])
          expect(await picture()).toBe(clean)

          store.getState().setChoice(id, true)
          sync.chosen()
          await sync.leave(SLOW_MS)
          expect((await enabled()).enabled).toEqual(['motor'])

          expect(problems).toEqual([])
          expect(await edits()).toBe(count)
          expect(await saved()).toEqual(before)
        } finally {
          client.close()
          other.close()
          child.kill()
        }
      },
      120_000,
    )
  },
)
