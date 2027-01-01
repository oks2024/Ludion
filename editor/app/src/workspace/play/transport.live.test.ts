// Pause, Step and speed against a real engine, over a real `PlaySession`.
//
// Each test starts its own paused server (`editor/liveEngine.ts`) over a temporary folder and writes
// only there.

import { writeFileSync } from 'node:fs'
import { join } from 'node:path'
import type { SceneChangedData } from '@ludion/protocol'
import { describe, expect, it } from 'vitest'
import { gateClient } from '../../editor/editGate'
import { engineUnavailable, serve, SLOW_MS, suiteFolder, testFolder } from '../../editor/liveEngine'
import { ProtocolClient } from '../../protocol/client'
import { openSubscription } from '../../protocol/subscription'
import { createPlaySession } from '../../shell/playSession'
import { FRESH_WATCH, parseRun, pressedWatch, runLabel, watchPoll } from '../../shell/runLabel'
import { sceneChangeOutcome } from '../../shell/sceneChange'
import { INITIAL_SESSION, reduceSession, type SessionEvent } from '../../shell/session'
import type { EditorMode } from '../store/types.ts'
import { createTransport, type Shown } from './transport.ts'

const unavailable = await engineUnavailable()
if (unavailable !== null) console.warn(`transport.live.test.ts skipped: ${unavailable}`)

const POLL_MS = 100

const LEVEL = `format: 1
seed: 7
physics:
  space: free
entities:
  - name: eye
    components:
      Transform:
        translation:
          - 0
          - 2
          - 12
      Camera: {}
  - name: ball
    components:
      Transform:
        translation:
          - 0
          - 50
          - 0
      Collider:
        shape:
          sphere:
            radius: 0.5
        body:
          rigid:
            mass: 1.0
      Velocity: {}
`

type Row = { components: { Name: string; Transform: { translation: number[] } } }

const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms))

/** The editor over a served scene, wired as the window wires it, and a second client. */
async function editorOn(temp: string) {
  const { url, child } = await serve(join(temp, 'level.yaml'), { paused: true })
  let epoch = 0
  const client = gateClient(new ProtocolClient(), () => epoch, () => {})
  const agent = new ProtocolClient()
  const close = () => {
    client.close()
    agent.close()
    child.kill()
  }
  await client.connect(url, SLOW_MS)
  await agent.connect(url, SLOW_MS)

  let state = INITIAL_SESSION
  let label: EditorMode = 'edit'
  let watch = FRESH_WATCH
  let speed = 1
  let shown: Shown = {
    mode: 'edit',
    paused: false,
    held: false,
    busy: false,
    stepping: false,
    speedApplies: true,
  }
  const answers: string[] = []
  const problems: string[] = []
  const dispatch = (event: SessionEvent): void => void (state = reduceSession(state, event))
  const pressed = (): void => {
    watch = pressedWatch(watch)
    transport.publish()
  }
  const setLabel = (next: EditorMode): void => {
    label = next
    transport.publish()
  }
  const play = createPlaySession({
    client: () => client,
    root: () => temp,
    label: () => label,
    setLabel,
    pressed,
    settleCompare: async () => {},
    clearCompare: () => {},
    scene: () => epoch,
    raiseScene: () => void (epoch += 1),
    live: () => ({
      dirty: false,
      savePath: state.savePath,
      generator: { kind: 'none' },
      startFrame: null,
      selection: null,
      history: { undo: [], redo: [], cut: false },
    }),
    putBack: () => {},
    restoreSent: (id) => dispatch({ type: 'restoreSent', id }),
    rejected: (id) => dispatch({ type: 'rejected', id }),
    markUnsaved: () => {},
    forgetPath: () => {},
    lost: () => {},
    withdraw: () => {},
    choose: async () => answers.shift() ?? 'cancel',
    report: (problem) => void (problem !== null && problems.push(problem.message)),
    load: async () => {},
    paused: () => transport.paused(),
  })
  const transport = createTransport({
    client: () => client,
    play,
    label: () => label,
    setLabel,
    pressed,
    speed: () => speed,
    show: (next) => void (shown = next),
    report: (problem) => void (problem !== null && problems.push(problem.message)),
  })

  client.onEvent((event) => {
    if (event.event !== 'scene.changed') return
    const data: SceneChangedData = event.data
    const outcome = sceneChangeOutcome(data, new Map(), state.savePath, state.loads, state.restores)
    const held = play.on({ type: 'changed', data, outcome })
    if (outcome.resetEditState) epoch += 1
    dispatch({ type: 'changed', outcome, held })
    transport.publish()
  })
  openSubscription(client, 'scene.changed')
  dispatch({ type: 'attached', url })

  const frame = async (): Promise<number> =>
    (await agent.callFull({ method: 'query.entities', params: { filter: [], include: [] } })).frame!
  const height = async (): Promise<number> => {
    const reply = (await agent.call({
      method: 'query.entities',
      params: { filter: ['Name'], include: ['Name', 'Transform'] },
    })) as unknown as { entities: Row[] }
    return reply.entities.find((row) => row.components.Name === 'ball')!.components.Transform
      .translation[1]!
  }
  const engineSpeed = async (): Promise<number> => {
    const reply = (await agent.call({ method: 'engine.describe' })) as unknown as {
      description: { run: { speed: number } }
    }
    return reply.description.run.speed
  }
  /** One round of the label watch. */
  const poll = async (): Promise<void> => {
    const { frame } = await client.callFull({
      method: 'query.entities',
      params: { filter: [], include: [] },
    })
    const step = watchPoll(watch, label, frame)
    watch = step.watch
    if (step.ask) {
      const run = parseRun(await client.call({ method: 'engine.describe' }))
      if (run !== null) setLabel(runLabel(run))
    }
    await wait(POLL_MS)
  }

  return {
    transport,
    agent,
    answers,
    problems,
    close,
    frame,
    height,
    engineSpeed,
    poll,
    shown: () => shown,
    choose: (next: number) => {
      speed = next
      transport.speedChosen()
    },
  }
}

describe.skipIf(unavailable !== null)(
  `pause, step and speed against a live engine${unavailable === null ? '' : ` (skipped: ${unavailable})`}`,
  () => {
    const temps = suiteFolder('ludion-transport-')

    const over = (body: (editor: Awaited<ReturnType<typeof editorOn>>) => Promise<void>) => async () => {
      const temp = testFolder(temps)
      writeFileSync(join(temp, 'level.yaml'), LEVEL)
      const editor = await editorOn(temp)
      try {
        await body(editor)
        expect(editor.problems).toEqual([])
      } finally {
        editor.close()
      }
    }

    const slowed = async (editor: Awaited<ReturnType<typeof editorOn>>, speed: number) =>
      expect.poll(editor.engineSpeed, { timeout: SLOW_MS }).toBe(speed)

    it(
      'plays at the chosen speed and leaves the engine at 1 after Stop',
      over(async (editor) => {
        editor.choose(0.25)
        await editor.transport.play()
        await slowed(editor, 0.25)
        await expect.poll(editor.height, { timeout: SLOW_MS }).toBeLessThan(49)
        expect(await editor.transport.stop()).toBe('back')
        await slowed(editor, 1)
        expect(await editor.height()).toBe(50)
      }),
      120_000,
    )

    it(
      'pauses within Play, steps one frame at a time and sees an agent resume',
      over(async (editor) => {
        await editor.transport.play()
        await editor.transport.pause()
        const paused = await editor.frame()
        for (let i = 0; i < 10; i += 1) await editor.poll()
        expect(editor.shown()).toMatchObject({ mode: 'play', paused: true })
        expect(await editor.frame()).toBe(paused)
        for (let i = 0; i < 3; i += 1) await editor.transport.step()
        expect(await editor.frame()).toBe(paused + 3)
        expect(editor.shown()).toMatchObject({ mode: 'play', paused: true })

        await editor.agent.call({ method: 'sim.resume' })
        for (let i = 0; i < 10 && editor.shown().paused; i += 1) await editor.poll()
        expect(editor.shown()).toMatchObject({ mode: 'play', paused: false })
        expect(await editor.transport.stop()).toBe('back')
      }),
      120_000,
    )

    it(
      'does not move the restored scene with a step pressed just before Stop',
      over(async (editor) => {
        const before = await editor.frame()
        // From a running game, and from a paused one, where the step is sent ahead of Stop.
        for (const pauseFirst of [false, true]) {
          await editor.transport.play()
          await expect.poll(editor.height, { timeout: SLOW_MS }).toBeLessThan(49)
          if (pauseFirst) await editor.transport.pause()
          const stepping = editor.transport.step()
          void editor.transport.step()
          expect(await editor.transport.stop()).toBe('back')
          await stepping
          expect(await editor.height()).toBe(50)
          expect(await editor.frame()).toBe(before)
          expect(editor.shown()).toMatchObject({ mode: 'edit', paused: false })
        }
      }),
      120_000,
    )

    it(
      'keeps the speed when the question after an agent’s edit is cancelled',
      over(async (editor) => {
        editor.choose(0.1)
        await editor.transport.play()
        await slowed(editor, 0.1)
        await editor.agent.call({
          method: 'entity.spawn',
          params: { components: { Name: 'agent', Transform: {} } },
        })
        editor.answers.push('cancel')
        expect(await editor.transport.stop()).toBe('cancelled')
        expect(editor.shown()).toMatchObject({ mode: 'play', paused: false })
        expect(await editor.engineSpeed()).toBe(0.1)

        // From a pause, Cancel leaves it paused.
        await editor.transport.pause()
        const paused = await editor.frame()
        editor.answers.push('cancel')
        expect(await editor.transport.stop()).toBe('cancelled')
        expect(editor.shown()).toMatchObject({ mode: 'play', paused: true })
        expect(await editor.frame()).toBe(paused)

        editor.answers.push('back')
        expect(await editor.transport.stop()).toBe('back')
        await slowed(editor, 1)
      }),
      120_000,
    )

    it(
      'plays at 1 over a speed another client set, and is at 1 after Stop',
      over(async (editor) => {
        await editor.agent.call({ method: 'sim.set_speed', params: { speed: 0.1 } })
        await editor.transport.play()
        await slowed(editor, 1)
        expect(await editor.transport.stop()).toBe('back')
        await slowed(editor, 1)
      }),
      120_000,
    )
  },
)
