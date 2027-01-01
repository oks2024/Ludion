// Play, Stop, Pause, Step and the speed of the game. `PlaySession` owns the way into Play and back;
// this adds a pause that stays in Play, and keeps the engine's speed to what the window shows.

import type { ProtocolClient } from '../../protocol/client'
import type { EditOutcome, PlaySession } from '../../shell/playSession'
import { toDiagnostic, type DiagnosticView } from '../../viewer/diagnostic'
import type { EditorMode } from '../store/types.ts'
import { shownRun, type ShownRun } from './runState.ts'

export interface Shown extends ShownRun {
  /** Whether the chosen speed is the one to name: false in a Play that is not ours. */
  readonly speedApplies: boolean
  readonly held: boolean
  readonly busy: boolean
  readonly stepping: boolean
}

export interface TransportDeps {
  client(): Pick<ProtocolClient, 'call'> | null
  play: Pick<PlaySession, 'play' | 'edit' | 'held' | 'busy'>
  /** Whether the engine runs (`play`) or stands (`edit`). */
  label(): EditorMode
  setLabel(label: EditorMode): void
  /** As `PlayDeps.pressed`: answers about the run state are old. */
  pressed(): void
  /** The chosen speed. */
  speed(): number
  show(shown: Shown): void
  report(problem: DiagnosticView | null): void
}

export interface Transport {
  /** Play and Resume. */
  play(): Promise<void>
  stop(): Promise<EditOutcome>
  pause(): Promise<void>
  step(): Promise<void>
  speedChosen(): void
  /** Paused within Play. */
  paused(): boolean
  /** After every label change, transition and `play.on(...)`. */
  publish(): void
  /** Reconnected to the same session. */
  clientChanged(): void
  /** Teardown, project switch, restart, or a new world without Play. */
  dropped(): void
  /** Before the editor lets go of the engine: waits at most `ms` for normal speed. */
  leave(ms?: number): Promise<void>
}

const SPEED_FAILED = 'The speed of the game could not be changed.'

type Client = Pick<ProtocolClient, 'call'>

export function createTransport(deps: TransportDeps): Transport {
  /** The game ran before the editor attached and was paused here: no scene to go back to. */
  let pausedHere = false
  let stepping = false
  let queued = false
  /** Our resume is not answered yet. */
  let resuming = false
  /** We started this Play: the snapshot may hold an older slow speed, which Stop brings back. */
  let ownPlay = false
  /** The speed set on this connection; NaN when not known. Untouched, it is never set to 1: that
   *  would undo what another client chose. */
  let known = 1
  /** Whether the chosen speed applies while the window is in Play. */
  let active = false
  let sending = false
  let reported = false
  /** The client the speed was last sent on, and the one that was dropped. */
  let link: Client | null = null
  let stale: Client | null = null
  /** Moves when what is under way must not be counted any more. */
  let speedTurn = 0
  let stepTurn = 0

  const shown = (): ShownRun => shownRun(deps.label(), deps.play.held() || pausedHere)

  const reconcile = (): void => {
    const client = deps.client()
    if (client === null || sending || deps.play.busy()) return
    if (stale !== null && client !== stale) {
      known = 1
      stale = null
    }
    const wanted = shown().mode === 'play' && active ? deps.speed() : 1
    if (wanted === known) return
    sending = true
    link = client
    const turn = speedTurn
    const answered = (): boolean => {
      if (turn !== speedTurn) return false
      sending = false
      return deps.client() === client
    }
    client.call({ method: 'sim.set_speed', params: { speed: wanted } }).then(
      () => {
        if (!answered()) return
        known = wanted
        reported = false
        reconcile()
      },
      (error: unknown) => {
        if (!answered() || reported) return
        reported = true
        const problem = toDiagnostic(error)
        deps.report({ ...problem, message: `${SPEED_FAILED} ${problem.message}` })
      },
    )
  }

  const publish = (): void => {
    const label = deps.label()
    if (label === 'play') pausedHere = false
    const held = deps.play.held()
    const busy = deps.play.busy()
    const run = shownRun(label, held || pausedHere)
    if (run.mode === 'edit' && !busy) {
      // Edit ends our say over the speed, or the next Play of another client would get ours.
      active = false
      if (ownPlay) {
        ownPlay = false
        known = Number.NaN
      }
    }
    const speedApplies = run.mode === 'edit' || active || busy
    deps.show({ ...run, held, busy, stepping, speedApplies })
    reconcile()
  }

  /** True once the engine stands and the window still shows Play. */
  const pause = async (): Promise<boolean> => {
    const client = deps.client()
    const now = shown()
    if (client === null || now.mode !== 'play' || now.paused || deps.play.busy()) return false
    deps.pressed()
    try {
      await client.call({ method: 'sim.pause' })
    } catch (error) {
      if (deps.client() === client) deps.report(toDiagnostic(error))
      return false
    }
    if (deps.client() !== client) return false
    // Ahead of the label, or the window would show Edit for a moment.
    pausedHere = !deps.play.held()
    deps.setLabel('edit')
    deps.pressed()
    publish()
    return true
  }

  const stepOnce = async (client: Client): Promise<boolean> => {
    if (deps.label() === 'play' && !(await pause())) return false
    // Checked right before the send: a step behind our restore would move the scene that came back.
    if (deps.client() !== client || shown().mode !== 'play' || deps.play.busy() || resuming) {
      return false
    }
    try {
      await client.call({ method: 'sim.step', params: { ticks: 1 } })
    } catch (error) {
      if (deps.client() === client) deps.report(toDiagnostic(error))
      return false
    }
    if (deps.client() !== client) return false
    // A resume may have been answered since the send: the step still leaves the game paused.
    pausedHere = !deps.play.held()
    deps.setLabel('edit')
    deps.pressed()
    publish()
    return true
  }

  const forget = (): void => {
    speedTurn += 1
    stepTurn += 1
    sending = false
    stepping = false
    queued = false
    resuming = false
    reported = false
  }

  return {
    play: async () => {
      const client = deps.client()
      if (client === null || deps.play.busy()) return
      queued = false
      resuming = true
      try {
        if (pausedHere) {
          // Not `play.play()`: it would take the played world for the one from before Play.
          deps.pressed()
          try {
            await client.call({ method: 'sim.resume' })
          } catch (error) {
            if (deps.client() === client) deps.report(toDiagnostic(error))
            return
          }
          if (deps.client() !== client) return
          deps.setLabel('play')
          deps.pressed()
        } else {
          await deps.play.play()
          if (deps.client() !== client) return
          if (deps.label() === 'play') {
            // Our Play sends the choice whatever it is: another client may have slowed the game.
            ownPlay = true
            known = Number.NaN
            stale = null
          }
        }
      } finally {
        resuming = false
      }
      if (deps.label() === 'play') active = true
      publish()
    },

    stop: async () => {
      const client = deps.client()
      queued = false
      const outcome = await deps.play.edit()
      if (deps.client() !== client) return outcome
      if (outcome !== 'busy' && outcome !== 'cancelled' && outcome !== 'failed') pausedHere = false
      publish()
      return outcome
    },

    pause: async () => {
      await pause()
    },

    step: async () => {
      if (resuming) return
      if (stepping) {
        queued = true
        return
      }
      const client = deps.client()
      if (client === null || shown().mode !== 'play' || deps.play.busy()) return
      stepping = true
      const turn = stepTurn
      publish()
      try {
        do {
          queued = false
          if (!(await stepOnce(client))) break
        } while (queued && turn === stepTurn)
      } finally {
        if (turn === stepTurn) {
          stepping = false
          queued = false
          publish()
        }
      }
    },

    speedChosen: () => {
      if (shown().mode === 'play') {
        active = true
        known = Number.NaN
      }
      reported = false
      publish()
    },

    paused: () => shown().paused,

    publish,

    clientChanged: () => {
      if (known !== 1 || sending) known = Number.NaN
      forget()
      stale = null
      publish()
    },

    dropped: () => {
      if (sending) known = Number.NaN
      forget()
      active = false
      ownPlay = false
      pausedHere = false
      stale = link
      publish()
    },

    leave: async (ms = 500) => {
      const client = deps.client()
      active = false
      ownPlay = false
      if (client === null || (known === 1 && !sending)) return
      speedTurn += 1
      sending = false
      let timer: ReturnType<typeof setTimeout> | undefined
      const slow = new Promise<void>((done) => (timer = setTimeout(done, ms)))
      const normal = (async () => {
        try {
          await client.call({ method: 'sim.set_speed', params: { speed: 1 } })
          known = 1
        } catch {
          // Leaving goes on: the next Play and Stop sets the speed right.
        }
      })()
      await Promise.race([normal, slow])
      clearTimeout(timer)
    },
  }
}
