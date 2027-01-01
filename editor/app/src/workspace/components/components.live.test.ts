// Every component Add offers, added to an object in a real engine with what it needs, and taken
// back again.

import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterAll, afterEach, beforeEach, describe, expect, it } from 'vitest'
import { entityRefIndex } from '../../editor/entityRefs'
import { engineUnavailable, serve, SLOW_MS } from '../../editor/liveEngine'
import { type CallFn, type EntityId, inverseCommand, type UndoEntry } from '../../editor/undo'
import { ProtocolClient } from '../../protocol/client'
import { choicesFor, planAdd } from './actions.ts'
import { copyComponent, copyObjects, planPasteComponent, planPasteObjects } from './clipboard.ts'
import { catalogueOf } from './catalogue.ts'
import { missingFor, PRECONDITIONS } from './needs.ts'
import { isRefusal, type ObjectFacts, type PlanContext, type Planned } from './plan.ts'
import { runPlan } from './runPlan.ts'
import { startValue } from './startValue.ts'

// The codes `NEEDS` and `CONFLICTS` exist to keep away.
const COMPANION_CODES = new Set(
  'L1295 L1296 L1299 L1302 L1307 L1501 L1554 L1617 L1625 L1780 L1791 L1792 L2342'.split(' '),
)

const unavailable = await engineUnavailable()
if (unavailable !== null) console.warn(`components.live.test.ts skipped: ${unavailable}`)

describe.skipIf(unavailable !== null)('components against a live engine', () => {
  const temp = mkdtempSync(join(tmpdir(), 'ludion-components-'))
  let client = new ProtocolClient()
  const call: CallFn = (cmd) => client.call(cmd)
  let schemas: Record<string, unknown> = {}
  let stop = () => {}

  // `liveEngine` stops its servers after each test, so each test has its own.
  beforeEach(async () => {
    client = new ProtocolClient()
    writeFileSync(join(temp, 's.yaml'), 'format: 1\nphysics:\n  space: free\nentities: []\n')
    const { url, child } = await serve(join(temp, 's.yaml'), { paused: true })
    stop = () => void child.kill()
    await client.connect(url, SLOW_MS)
    const body = (await call({ method: 'engine.describe' })) as unknown as {
      description: { components: Record<string, unknown> }
    }
    schemas = body.description.components
  }, SLOW_MS)
  afterEach(() => {
    client.close()
    stop()
  })
  afterAll(() => rmSync(temp, { recursive: true, force: true, maxRetries: 5 }), SLOW_MS)

  const facts = async (): Promise<ObjectFacts[]> => {
    const body = (await call({
      method: 'query.entities',
      params: { filter: [], include: Object.keys(schemas) },
    })) as unknown as { entities: { entity: EntityId; components: Record<string, unknown> }[] }
    return body.entities.map((e) => ({ ...e, name: (e.components.Name as string) ?? null }))
  }
  const spawn = async (components: Record<string, unknown>): Promise<EntityId> => {
    const body = await call({ method: 'entity.spawn', params: { components } })
    return (body as unknown as { entity: EntityId }).entity
  }
  const context = async (): Promise<PlanContext> => ({
    objects: await facts(),
    scene: { id: 's.yaml', load: '1', physics: true, generatedFrom: null, base: null, plane: null },
    schemas,
    refs: entityRefIndex({ components: schemas }),
  })

  /** An object with `component` and all it needs, as Add component would leave it. */
  const holding = (component: string): Record<string, unknown> =>
    Object.fromEntries(
      [...missingFor(component, []), component].map((name) => [
        name,
        name === 'Collider' ? { shape: { sphere: { radius: 1 } }, body: 'kinematic' } : startValue(name).value,
      ]),
    )

  /** What the scene checker still says is missing beside a component, or `null`. */
  async function missingCompanions(): Promise<string | null> {
    await call({ method: 'scene.save', params: { path: 'added.yaml', force: true } })
    const body = (await call({ method: 'scene.check', params: { path: 'added.yaml' } })) as unknown as {
      diagnostics?: { code: string }[]
    }
    const found = (body.diagnostics ?? []).map((d) => d.code).filter((code) => COMPANION_CODES.has(code))
    return found.length === 0 ? null : found.join(', ')
  }

  /** Adds `component` to a fresh object, and returns what went wrong or `null`. */
  async function addAndUndo(component: string): Promise<string | null> {
    // What `UiValueStep` steps.
    const other = await spawn(component === 'UiValueStep' ? holding('UiValue') : { Transform: {} })
    const second = await spawn({ Transform: {} })
    const made = [other, second]
    const own: Record<string, unknown> = component === 'Transform' ? { Name: 'bare' } : { Transform: {} }
    const condition = PRECONDITIONS.get(component)
    if (condition !== undefined && condition.on !== 'self') {
      const parent = await spawn(holding(condition.any[0]!))
      made.unshift(parent)
      if (condition.on === 'parent') own.Parent = parent
      else own.UiGroup = { group: parent }
    } else if (condition !== undefined) {
      const holder = condition.any[0]!
      own[holder] = holder === 'Joint' ? { a: other, b: second, kind: { hinge: {} } } : {}
    }
    const target = await spawn(own)
    made.unshift(target)
    const choices = Object.fromEntries(
      choicesFor(component).map((c) => [
        c.pointer,
        c.kind === 'object' ? (c.pointer === '/a' ? target : other) : c.kind === 'number' ? 0.5 : 'thing',
      ]),
    )
    const before = (await facts()).find((o) => o.entity.index === target.index)!.components
    const recorded: UndoEntry[] = []
    let problem: string | null = null
    const planned = planAdd(await context(), component, [target], { choices })
    if (isRefusal(planned)) problem = planned.refused
    else {
      const result = await runPlan(planned, { call, record: (entries) => recorded.push(...entries) })
      if (!result.ok) problem = result.message
      else problem = await missingCompanions()
      for (const entry of [...recorded].reverse()) await call(inverseCommand(entry))
      const after = (await facts()).find((o) => o.entity.index === target.index)!.components
      // The engine writes state of its own beside some components.
      const left = Object.keys(after).filter((k) => !(k in before))
      if (problem === null && left.length > 0) problem = `undo left ${left.join(', ')}`
    }
    for (const entity of made) await call({ method: 'entity.destroy', params: { entity } })
    return problem
  }

  it('adds and undoes every offered component', async () => {
    const offered = catalogueOf(schemas).filter((row) => !row.hidden)
    const refused: string[] = []
    for (const row of offered) {
      const problem = await addAndUndo(row.name)
      if (problem !== null) refused.push(`${row.name}: ${problem}`)
    }
    expect(offered.length).toBeGreaterThan(90)
    expect(refused).toEqual([])
  }, 120_000)

  it('gives a scaled cube a collider of the size that is drawn', async () => {
    const target = await spawn({ Transform: { translation: [3, 1, 0], scale: [2, 1, 4] }, Mesh: {} })
    await spawn({ Transform: { translation: [0, 0, 20] }, Camera: {} })
    const planned = planAdd(await context(), 'Collider', [target])
    if (isRefusal(planned)) throw new Error(planned.refused)
    expect(await runPlan(planned, { call, record: () => {} })).toMatchObject({ ok: true })
    const added = (await facts()).find((o) => o.entity.index === target.index)!.components.Collider as {
      shape: { box: { half_extents: number[] } }
    }
    const bounds = (await call({ method: 'render.bounds', params: {} })) as unknown as {
      entities: { entity: EntityId; world_aabb: { min: number[]; max: number[] } }[]
    }
    const seen = bounds.entities.find((e) => e.entity.index === target.index)!.world_aabb
    expect(added.shape.box.half_extents.map((h) => h * 2)).toEqual(seen.max.map((m, i) => m - seen.min[i]!))
  }, SLOW_MS)

  const check = async (): Promise<string[]> => {
    await call({ method: 'scene.save', params: { path: 'added.yaml', force: true } })
    const body = (await call({ method: 'scene.check', params: { path: 'added.yaml' } })) as unknown as {
      diagnostics?: { code: string }[]
    }
    return (body.diagnostics ?? []).map((d) => d.code)
  }
  const run = async (planned: Planned) => {
    if (isRefusal(planned)) throw new Error(planned.refused)
    const result = await runPlan(planned, { call, record: () => {} })
    if (!result.ok) throw new Error(result.detail)
    return result.spawned
  }

  it('adds a collider to a child, and copies and pastes it', async () => {
    const parent = await spawn({ Name: 'cart', Transform: {} })
    const child = await spawn({ Name: 'wheel', Transform: {}, Parent: parent, Mesh: {} })
    await run(planAdd(await context(), 'Collider', [child]))
    const ctx = await context()
    await run(planPasteObjects(ctx, copyObjects(ctx, [parent])!))
    expect(await check()).not.toContain('L1222')
  }, SLOW_MS)

  it('pastes with the checks of Add, and drops only what a lost object spoils', async () => {
    const other = await spawn({ Name: 'post', Transform: {} })
    const box = await spawn({
      Name: 'box',
      Transform: {},
      Mesh: {},
      Collider: { shape: { box: { half_extents: [1, 1, 1] } }, body: 'static' },
      ParticleEmitter: { clock: { playhead: other } },
      UiWorldAnchor: { target: other },
    })
    const motor = await spawn({ Transform: {}, CharacterMotor: {} })
    const ctx = await context()
    const clip = copyComponent(ctx, box, 'Collider')!
    expect(planPasteComponent(ctx, clip, [motor])).toHaveProperty('refused')

    const objects = copyObjects(ctx, [box])!
    const away = planPasteObjects({ ...ctx, scene: { ...ctx.scene, load: '2' } }, objects)
    const [copy] = await run(away)
    const components = (await facts()).find((o) => o.entity.index === copy!.index)!.components
    expect(Object.keys(components)).toEqual(expect.arrayContaining(['Collider', 'ParticleEmitter']))
    expect(components.UiWorldAnchor).toBeUndefined()
    expect((components.ParticleEmitter as { clock?: unknown }).clock ?? null).toBeNull()
    expect(await check()).not.toContain('L1295')
  }, SLOW_MS)
})
