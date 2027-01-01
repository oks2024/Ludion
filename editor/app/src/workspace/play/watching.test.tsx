// @vitest-environment jsdom
// The row and the tag over fake readings.

import type { Command } from '@ludion/protocol'
import { act, useEffect, useState } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { buildViewProj } from '../../editor/gizmo/camera.ts'
import { readSceneCamera } from '../../editor/gizmo/scene.ts'
import type { ProtocolClient } from '../../protocol/client.ts'
import { deriveFields } from '../../viewer/inspect-fields.ts'
import { FieldRow } from '../../viewer/Inspector.tsx'
import type { Rect } from '../../viewer/picking.ts'
import { sceneStore } from '../store/scene.ts'
import { selectionStore } from '../store/selection.ts'
import { sessionStore } from '../store/session.ts'
import { find, mount, type as typeInto } from '../ui/testDom.ts'
import { PlayingRow } from './PlayingRow.tsx'
import { selectionFeed } from './selectionFeed.ts'
import { WatchTag } from './WatchTag.tsx'

const guard = { index: 1, generation: 0 }
const camera = { index: 2, generation: 0 }
const eyeAt = (x: number) => ({ Transform: { translation: [x, 0, 10] }, Camera: { projection: { type: 'orthographic', height: 10 } } })

function engine() {
  // `pace` is metres a tick; a camera that follows keeps a fast object in the picture.
  const game = { running: true, frame: 0, seconds: 0, x: 0, speed: 3, pace: 0.16 / 6, follow: false }
  // `cameras` answers the lookup; `gone` takes the camera out of the readings.
  const world = { cameras: 1, gone: false, fails: false, looks: 0, asked: [] as string[] }
  // Set to hold the next bounds back and to say how wide they are.
  const held: { next: boolean; release: (() => void) | null } = { next: false, release: null }
  const eye = () => eyeAt(game.follow ? game.x : 0)
  const client = {
    async callFull(command: Command) {
      const params = (command as unknown as { params: { camera?: string; entities: { index: number }[] } }).params
      if (command.method === 'render.bounds') {
        world.asked.push(params.camera!)
        let half = 0.5
        if (held.next) {
          held.next = false
          half = 4
          await new Promise<void>((done) => (held.release = done))
        }
        // Taken half way to the next reading.
        const ahead = game.running ? 3 : 0
        const x = game.x + ahead * game.pace
        const box = { min: [x - half, -1, -0.5], max: [x + half, 1, 0.5] }
        const body = { kind: 'render_bounds', entities: [{ entity: guard, on_screen: true, world_aabb: box }] }
        return { body, frame: game.frame + ahead, gameFrame: game.frame + ahead }
      }
      if (game.running) {
        game.frame += 6
        game.seconds = (game.seconds + 0.1) % 1
        game.x += 6 * game.pace
      }
      const seen = params.entities.filter((entity) => entity.index !== camera.index || !world.gone)
      const entities = seen.map((entity) =>
        entity.index === camera.index
          ? { entity, components: eye() }
          : {
              entity,
              components: { Name: 'guard', Animation: { clip: 'walk' }, Patrol: { speed: game.speed } },
              world: { translation: [game.x, 0, 0] },
              animation: { clip: 'walk', seconds: game.seconds, length: 1, loops: true, speed: 1, rate: 1 / 60, layers: [] },
            },
      )
      return { body: { kind: 'query_result', entities }, frame: game.frame, gameFrame: game.frame }
    },
    async call() {
      world.looks += 1
      if (world.fails) throw new Error('no')
      const one = { entity: camera, components: eye() }
      return { kind: 'query_result', entities: Array.from({ length: world.cameras }, () => one) }
    },
  } as unknown as ProtocolClient
  return { client, game, world, held }
}

const layout = () => ({ offsetX: 0, offsetY: 0, cssWidth: 800, cssHeight: 400, engineWidth: 800, engineHeight: 400 })
const kit: Parameters<typeof WatchTag>[0]['kit'] = (scene, size) =>
  scene === null ? null : buildViewProj(scene.transform, scene.camera, size)
const target = { entities: [guard], primary: guard, components: ['Animation'] }

const mounted: (() => void)[] = []
const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms))

function show(client: ProtocolClient, boxes: (Rect | null)[] = [], through: 'scene' | 'view' = 'scene') {
  sessionStore.getState().set({ client })
  const view = mount(
    <>
      <PlayingRow target={target} />
      <WatchTag
        client={client}
        kit={kit}
        layout={layout}
        boundsCamera={() => through}
        onBox={(box) => boxes.push(box)}
      />
    </>,
  )
  mounted.push(view.unmount)
  return view
}

const tag = () => document.querySelector<HTMLElement>('[class*="tag"]')
const row = () => find('[role="progressbar"]').previousElementSibling!.textContent

beforeEach(() => {
  vi.useFakeTimers()
  selectionStore.getState().select([guard])
  sessionStore.getState().set({ playHeld: false, playBusy: false })
  sessionStore.getState().setMode('play')
})
afterEach(() => {
  for (const unmount of mounted.splice(0)) unmount()
  selectionStore.getState().clear()
  vi.useRealTimers()
})

describe('watching an object', () => {
  it('shows the time and the tag, which follow the object', async () => {
    const boxes: (Rect | null)[] = []
    show(engine().client, boxes)
    await pass(1500)
    expect(row()).toMatch(/^0\.\d\d of 1\.0 s$/)
    expect(find('[role="progressbar"]').getAttribute('aria-label')).toBe('Time through walk')
    expect(tag()!.style.visibility).toBe('visible')
    expect(tag()!.textContent).toBe('guardwalk, 1.6 m/s')
    expect(tag()!.dataset.glide).toBe('on')
    const before = tag()!.style.transform
    await pass(300)
    expect(tag()!.style.transform).not.toBe(before)
    expect(boxes.at(-1)).not.toBeNull()
  })

  it('keeps the box on a fast object', async () => {
    const { client, game } = engine()
    game.pace = 0.5
    game.follow = true
    const boxes: (Rect | null)[] = []
    show(client, boxes)
    await pass(1500)
    const box = boxes.at(-1)!
    // The object is in the middle of the camera's picture.
    expect(box.x + box.w / 2).toBeCloseTo(400)
    expect(boxes.filter((b) => b !== null).every((b) => Math.abs(b.x + b.w / 2 - 400) < 1)).toBe(true)
  })

  it('still shows both when paused within Play, with no frame loop', async () => {
    const { client, game } = engine()
    show(client)
    await pass(1000)
    game.running = false
    act(() => {
      sessionStore.getState().set({ playHeld: true })
      sessionStore.getState().setMode('edit')
    })
    await pass(1000)
    const frames = vi.spyOn(window, 'requestAnimationFrame')
    const at = row()
    await pass(1000)
    expect(frames).not.toHaveBeenCalled()
    expect(row()).toBe(at)
    expect(at).toBe(`${game.seconds.toFixed(2)} of 1.0 s`)
    expect(tag()!.style.visibility).toBe('visible')
    frames.mockRestore()
  })

  it('keeps the row while editing, and takes the tag and its box away', async () => {
    const boxes: (Rect | null)[] = []
    show(engine().client, boxes)
    await pass(1000)
    act(() => sessionStore.getState().setMode('edit'))
    await pass(100)
    expect(tag()).toBeNull()
    expect(row()).toMatch(/of 1\.0 s$/)
    expect(boxes.at(-1)).toBeNull()
  })

  it('drops a camera that left and looks again every two seconds', async () => {
    const { client, game, world } = engine()
    // Ten seconds of walking would take the guard out of a camera that stands.
    game.follow = true
    show(client)
    await pass(1500)
    world.gone = true
    world.cameras = 0
    await pass(500)
    expect(tag()!.style.visibility).toBe('hidden')
    const looks = world.looks
    await pass(6000)
    expect(world.looks - looks).toBeGreaterThanOrEqual(2)
    expect(world.looks - looks).toBeLessThanOrEqual(3)
    world.gone = false
    world.cameras = 1
    await pass(2500)
    expect(tag()!.style.visibility).toBe('visible')
  })

  it.each([
    ['no camera', { cameras: 0 }],
    ['two cameras', { cameras: 2 }],
    ['a failed lookup', { fails: true }],
  ])('shows no tag with %s, until there is one again', async (_, broken) => {
    const { client, world } = engine()
    Object.assign(world, broken)
    // A kit that needs no scene camera, as for the editor's own view.
    const fixed = readSceneCamera({ kind: 'query_result', entities: [{ entity: camera, components: eyeAt(0) }] })
    const eyeless: typeof kit = (_, size) => kit(fixed, size)
    sessionStore.getState().set({ client })
    mounted.push(mount(<WatchTag client={client} kit={eyeless} layout={layout} boundsCamera={() => 'view'} />).unmount)
    await pass(1500)
    expect(tag()!.style.visibility).toBe('hidden')
    Object.assign(world, { cameras: 1, fails: false })
    await pass(2500)
    expect(tag()!.style.visibility).toBe('visible')
  })

  it('asks for the bounds through the camera on screen', async () => {
    const { client, world } = engine()
    show(client, [], 'view')
    await pass(500)
    expect(new Set(world.asked)).toEqual(new Set(['view']))
  })

  it('drops bounds asked before the world was replaced', async () => {
    const { client, held } = engine()
    held.next = true
    const boxes: (Rect | null)[] = []
    show(client, boxes)
    await pass(500)
    act(() => sceneStore.getState().set({ epoch: sceneStore.getState().epoch + 1 }))
    held.release!()
    await pass(1500)
    const widths = boxes.flatMap((box) => (box === null ? [] : [box.w]))
    expect(widths.length).toBeGreaterThan(0)
    // The held bounds are eight metres wide, 320 px of this picture.
    expect(Math.max(...widths)).toBeLessThan(100)
  })

  it('keeps a value being typed through twenty readings', async () => {
    const { client, game } = engine()
    let readings = 0
    function Speed() {
      const [speed, setSpeed] = useState(0)
      useEffect(
        () =>
          selectionFeed(client).read({
            shown: () => ['Patrol'],
            onAnswer(answer) {
              readings += 1
              setSpeed((answer.objects.get('1:0')!.components.Patrol as { speed: number }).speed)
            },
          }),
        [],
      )
      const [field] = deriveFields({ type: 'object', properties: { speed: { type: 'number' } } }, { speed })
      return <FieldRow field={field!} current={speed} commit={() => {}} />
    }
    const view = mount(<Speed />)
    mounted.push(view.unmount)
    await pass(400)
    const input = find<HTMLInputElement>('input')
    expect(input.value).toBe('3')
    typeInto(input, '7.5')
    readings = 0
    for (let i = 0; i < 25; i++) {
      game.speed = 3 + i
      await pass(100)
    }
    expect(readings).toBeGreaterThanOrEqual(20)
    expect(input.value).toBe('7.5')
  })
})
