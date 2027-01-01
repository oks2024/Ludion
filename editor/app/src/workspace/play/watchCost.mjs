// What watching a selected object costs the game. Run it alone:
//   LUDION_BIN=<ludion binary> node watchCost.mjs [scene]

import { spawn } from 'node:child_process'
import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const repo = () => fileURLToPath(new URL('../../../../../', import.meta.url))
const gallery = (name) => resolve(repo(), 'examples', 'gallery', name)
const binary = process.env.LUDION_BIN

const TICKS_BLOCK_MS = 4000
const FRAMES_PER_BLOCK = 200
const FAST = 64
const CAP = FAST * 60
const LIMIT_TICKS_PERCENT = 2
const LIMIT_FRAME_MS = 0.2
const CAMERA_NAMES = ['Name', 'Animation', 'Transform', 'Camera', 'RenderView']

/**
 * What the blocks say. `off` and `on` hold the `ticks` per second and the `frame` ms of each block.
 * Blocks of one mode that disagree by more than half a limit, or a watch that seems to speed the
 * game up by more than that, are noise and no result.
 */
export function verdict(off, on, limits) {
  const spread = (values) => (Math.max(...values) - Math.min(...values)) / median(values)
  const noisiest = (key) => Math.max(spread(off[key]), spread(on[key]))
  const ticksOff = median(off.ticks)
  const frameOff = median(off.frame)
  const cost = {
    ticks: ((ticksOff - median(on.ticks)) / ticksOff) * 100,
    frame: median(on.frame) - frameOff,
  }
  const noise = { ticks: noisiest('ticks') * 100, frame: noisiest('frame') * frameOff }
  const quiet = (key, limit) => noise[key] <= limit / 2 && cost[key] >= -limit / 2
  let result = 'NO RESULT'
  if (quiet('ticks', limits.ticksPercent) && quiet('frame', limits.frameMs)) {
    result = cost.ticks <= limits.ticksPercent && cost.frame <= limits.frameMs ? 'PASS' : 'FAIL'
  }
  return { result, cost, noise }
}

const began = performance.now()
const step = (what) => console.error(`${((performance.now() - began) / 1000).toFixed(1)} s  ${what}`)
const sleep = (ms) => new Promise((done) => setTimeout(done, ms))
const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b)
  const half = sorted.length >> 1
  return sorted.length % 2 ? sorted[half] : (sorted[half - 1] + sorted[half]) / 2
}

let server = null

function serve(scene) {
  server = spawn(binary, ['serve', '--scene', scene, '--addr', '127.0.0.1:0'])
  return new Promise((done, fail) => {
    let out = ''
    const read = (chunk) => {
      out += chunk
      const url = /^listening on (ws:\/\/\S+)/m.exec(out)?.[1]
      if (url) done(url)
    }
    server.stdout.on('data', read)
    server.stderr.on('data', read)
    server.on('exit', (code) => fail(new Error(`ludion serve exited with ${code}:\n${out}`)))
  })
}

async function connect(url) {
  const socket = new WebSocket(url)
  const waiting = new Map()
  let next = 1
  await new Promise((done, fail) => {
    socket.onerror = () => fail(new Error(`cannot connect to ${url}`))
    socket.onopen = () => socket.send(JSON.stringify({ protocol_version: 1, client: 'watch-cost', features: [] }))
    socket.onmessage = () => done()
  })
  socket.onmessage = ({ data }) => {
    if (typeof data !== 'string') return
    const message = JSON.parse(data)
    waiting.get(message.id)?.(message)
    waiting.delete(message.id)
  }
  const ask = async (method, params) => {
    const id = next++
    const answer = new Promise((done) => waiting.set(id, done))
    socket.send(JSON.stringify({ v: 1, id, method, ...(params ? { params } : {}) }))
    const message = await answer
    if (message.error) throw new Error(`${method}: ${message.error.code} ${message.error.message}`)
    return message
  }
  return { ask, close: () => socket.close() }
}

/** The requests the editor's feed makes while one object is watched. */
async function watcher(client) {
  const described = await client.ask('engine.describe')
  const every = Object.keys(described.ok.description.components)
  const listed = await client.ask('query.entities', { filter: [], include: every })
  const matches = listed.ok.entities
  const has = (name) => matches.find((match) => name in (match.components ?? {}))
  const subject = has('Animation') ?? has('Mesh') ?? matches[0]
  const camera = matches.find((match) => 'Camera' in match.components && !('RenderView' in match.components))
  const entities = [subject.entity, ...(camera ? [camera.entity] : [])]
  const shown = [...new Set([...Object.keys(subject.components), ...CAMERA_NAMES])]
  let animation = true
  const query = async (include) => {
    const params = { filter: [], include, entities, world: true, ...(animation ? { animation } : {}) }
    try {
      await client.ask('query.entities', params)
    } catch (error) {
      if (!animation || !error.message.includes('unknown field `animation`')) throw error
      animation = false
      await query(include)
    }
  }
  await query(shown)

  let on = false
  let running = null
  const loop = async () => {
    let fullAt = 0
    let boundsAt = 0
    let bounds = null
    while (on) {
      const sent = performance.now()
      const full = sent - fullAt >= 900
      if (full) fullAt = sent
      if (sent - boundsAt >= 2000) {
        boundsAt = sent
        bounds = client.ask('render.bounds', { camera: 'scene' }).catch((error) => {
          console.error(error.message)
          process.exit(2)
        })
      }
      await query(full ? [...new Set([...every, ...shown])] : shown)
      await sleep(Math.max(0, 100 - (performance.now() - sent)))
    }
    await bounds
  }
  return {
    animation: () => animation,
    async set(watch) {
      if (watch === on) return
      on = watch
      if (watch) running = loop()
      else await running
    },
  }
}

async function open(scene) {
  const url = await serve(scene)
  const control = await connect(url)
  const watch = await watcher(await connect(url))
  return { url, control, watch }
}

const frameNow = async (control) => (await control.ask('sim.resume')).frame

async function ticksPerSecond(control, ms) {
  const from = await frameNow(control)
  const start = performance.now()
  await sleep(ms)
  const to = await frameNow(control)
  return ((to - from) * 1000) / (performance.now() - start)
}

async function atCap(control) {
  await control.ask('sim.set_speed', { speed: FAST })
  return (await ticksPerSecond(control, 2000)) > CAP * 0.97
}

async function main() {
  let scene = process.argv[2] ? resolve(process.argv[2]) : gallery('crowd-animation.yaml')
  let game = await open(scene)
  if (await atCap(game.control)) {
    console.log(`${scene} runs at the ${CAP} ticks/s cap, which hides any cost: using physics-stress.yaml`)
    server.removeAllListeners('exit')
    server.kill()
    scene = gallery('physics-stress.yaml')
    game = await open(scene)
    if (await atCap(game.control)) {
      console.log(`no result: ${scene} runs at the cap too`)
      return 2
    }
  }
  const { url, control, watch } = game

  const ticks = { off: [], on: [] }
  for (const mode of ['off', 'on', 'on', 'off', 'off', 'on', 'on', 'off']) {
    step(`ticks, watch ${mode}`)
    await watch.set(mode === 'on')
    ticks[mode].push(await ticksPerSecond(control, TICKS_BLOCK_MS))
  }

  await control.ask('sim.set_speed', { speed: 1 })
  await control.ask('stream.subscribe', { channel: 'frames' })
  const capture = await connect(url)
  await sleep(500)
  const frame = { off: [], on: [] }
  for (const mode of ['off', 'on', 'on', 'off']) {
    step(`frames, watch ${mode}`)
    await watch.set(mode === 'on')
    const { report } = (await capture.ask('profile.capture', { frames: FRAMES_PER_BLOCK })).ok
    // The tick, and what drawing the streamed picture adds to it on the same thread.
    const spans = report.sim.sequential.reduce((sum, span) => sum + span.median_ms, 0)
    frame[mode].push(report.sim.frame_total_median_ms + spans)
  }
  await watch.set(false)

  const off = { ticks: ticks.off, frame: frame.off }
  const on = { ticks: ticks.on, frame: frame.on }
  const limits = { ticksPercent: LIMIT_TICKS_PERCENT, frameMs: LIMIT_FRAME_MS }
  const { result, cost, noise } = verdict(off, on, limits)

  console.log(`scene: ${scene}`)
  console.log(`animation in the answers: ${watch.animation() ? 'yes' : 'no (this engine has no such field)'}`)
  console.table({
    'ticks per second at 64x': {
      off: median(off.ticks).toFixed(0),
      on: median(on.ticks).toFixed(0),
      cost: `${cost.ticks.toFixed(2)} %`,
      limit: `${LIMIT_TICKS_PERCENT} %`,
      noise: `${noise.ticks.toFixed(2)} %`,
    },
    'median frame, ms, at 1x': {
      off: median(off.frame).toFixed(3),
      on: median(on.frame).toFixed(3),
      cost: `${cost.frame.toFixed(3)} ms`,
      limit: `${LIMIT_FRAME_MS} ms`,
      noise: `${noise.frame.toFixed(3)} ms`,
    },
  })

  console.log(result === 'NO RESULT' ? 'no result, run it alone' : result)
  return { PASS: 0, FAIL: 1, 'NO RESULT': 2 }[result]
}

async function run() {
  if (!binary) throw new Error('set LUDION_BIN to the ludion program')
  // Every way out goes through here, so no engine of this script outlives it.
  process.on('exit', () => server?.kill())
  for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) process.on(signal, () => process.exit(2))
  const hardStop = setTimeout(() => {
    console.error('no result: still running after 90 s')
    process.exit(2)
  }, 90_000)
  let code = 2
  try {
    code = await main()
  } catch (error) {
    console.error(error.message)
  }
  clearTimeout(hardStop)
  process.exit(code)
}

// A test imports the verdict without starting an engine.
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await run()
