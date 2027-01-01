// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { PlanContext } from '../components/plan.ts'
import { find, mount, settle } from '../ui/testDom.ts'
import { FitCollider, type FitContext } from './FitCollider.tsx'

const id = { index: 0, generation: 0 }
const other = { index: 1, generation: 0 }
const bare = { index: 2, generation: 0 }
const held = { shape: { box: { half_extents: [0.5, 0.5, 0.5] } } }
const ctx: PlanContext = {
  objects: [
    { entity: id, name: 'crate', components: { Transform: { scale: [2, 3, 4] }, Mesh: {}, Collider: held } },
    { entity: other, name: 'post', components: { Transform: { scale: [1, 4, 1] }, Mesh: {}, Collider: held } },
    { entity: bare, name: 'marker', components: { Collider: held } },
  ],
  scene: { id: 's', load: '1', physics: true, generatedFrom: null, base: null, plane: null },
  schemas: {},
  refs: {} as PlanContext['refs'],
}
const fitted = { shape: { box: { half_extents: [1, 1.5, 2] } } }

let view: ReturnType<typeof mount>
let shown = true
afterEach(() => {
  if (shown) view.unmount()
})

const edit = () => ({
  preview: vi.fn(),
  commit: vi.fn(),
  previewEach: vi.fn(),
  commitEach: vi.fn(),
  cancel: vi.fn(),
})

const form = (port: ReturnType<typeof edit>, entities: typeof id[], values: unknown[], context: FitContext) => (
  <FitCollider
    target={{ entities, primary: entities[0]!, components: ['Collider'] }}
    value={values[0]}
    values={values}
    mixed={new Set()}
    edit={port}
    context={context}
  />
)

function show(port: ReturnType<typeof edit>, entities = [id], context: FitContext = async () => ctx) {
  shown = true
  view = mount(form(port, entities, entities.map(() => held), context))
}

const press = async () => {
  act(() => find('button').click())
  await settle()
}
const said = () => find('[role="status"]').textContent

describe('Fit to object', () => {
  it('writes the size of the object once, and says it while it holds', async () => {
    const port = edit()
    const context = async () => ctx
    show(port, [id], context)
    await press()
    expect(port.commit.mock.calls).toEqual([['/shape', fitted.shape]])
    // Not yet back from the host, which may refuse it.
    expect(said()).toBe('')
    view.render(form(port, [id], [fitted], context))
    expect(said()).toContain('Sized to 2 x 3 x 4 m.')
    view.render(form(port, [id], [held], context))
    expect(said()).toBe('')
    view.render(form(port, [id], [fitted], context))
    expect(said()).toBe('')
  })

  it('gives several objects their own sizes, leaving one without a size alone', async () => {
    const port = edit()
    const entities = [id, bare, other]
    show(port, entities)
    await press()
    expect(port.commit).not.toHaveBeenCalled()
    const post = { shape: { box: { half_extents: [0.5, 2, 0.5] } } }
    expect(port.commitEach.mock.calls).toEqual([['/shape', [fitted.shape, undefined, post.shape]]])
    view.render(form(port, entities, [fitted, held, post], async () => ctx))
    expect(said()).toContain('Sized 2 of 3 objects.')
    expect(said()).toContain('marker has no known size')
  })

  it('writes nothing once it is gone', async () => {
    const port = edit()
    let answer: (ctx: PlanContext) => void = () => {}
    show(port, [id], () => new Promise((done) => (answer = done)))
    await press()
    view.unmount()
    shown = false
    await act(async () => answer(ctx))
    expect(port.commit).not.toHaveBeenCalled()
  })

  it('says so when the scene cannot be read', async () => {
    const port = edit()
    show(port, [id], async () => null)
    await press()
    expect(said()).toContain('could not be read')
    expect(port.commit).not.toHaveBeenCalled()
  })
})
