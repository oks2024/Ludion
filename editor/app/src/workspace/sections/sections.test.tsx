// @vitest-environment jsdom
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { act, useMemo, useReducer } from 'react'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { parseWire } from '../../protocol/wireJson.ts'
import { SchemaForm, type FieldNode } from '../fields/index.ts'
import { createFakeAssets } from '../pickers/fakeAssets.ts'
import { SAMPLE_ASSETS } from '../pickers/sampleFiles.ts'
import { createFakeObjects } from '../pickers/fakeObjects.ts'
import { fakeLayout } from '../pickers/testLayout.ts'
import { find, key, mount, settle } from '../ui/testDom.ts'
import { createFormPickers } from './formPickers.tsx'
import { shapeFor } from './meshShape.ts'
import { createModelOverrides } from './modelOverrides.tsx'
import { createTestPort } from './testPort.ts'

fakeLayout()

const SNAPSHOT = resolve('../../crates/ludion-components/tests/snapshots/component_schemas.json')
const SCHEMAS = parseWire(readFileSync(SNAPSHOT, 'utf8')) as Record<string, unknown>
const assembly = (name: string) => ({ name, kind: 'assembly', file: `${name}.assembly.yaml`, path: `${name}.assembly.yaml` })
const assets = createFakeAssets([...SAMPLE_ASSETS, assembly('old'), assembly('knight')])
let edited = [{ index: 1, generation: 0 }]
const pickers = createFormPickers({ assets, objects: createFakeObjects(), names: () => undefined, self: () => edited })
const overridesFor = createModelOverrides(assets)

let view: ReturnType<typeof mount>
let test: ReturnType<typeof createTestPort>

function Form({ component }: { component: string }) {
  const [, redraw] = useReducer((n: number) => n + 1, 0)
  const port = useMemo(() => {
    const own = test.port
    return {
      ...own,
      commit: (pointer: string, value: unknown) => (own.commit(pointer, value), redraw()),
      commitEach: (pointer: string, next: readonly unknown[]) => (own.commitEach(pointer, next), redraw()),
    }
  }, [])
  const values = test.values()
  return (
    <SchemaForm
      schema={SCHEMAS[component]}
      component={component}
      values={values}
      port={port}
      pickers={pickers}
      overrides={overridesFor(component, values[0])}
    />
  )
}

async function show(component: string, ...values: unknown[]) {
  test = createTestPort(values)
  view = mount(<Form component={component} />)
  await settle()
}

const field = () => find('[aria-label^="Model:"]')
const popup = () => document.querySelector('[data-asset-popup]')
const click = async (element: HTMLElement) => {
  act(() => element.click())
  await settle()
}

beforeEach(() => localStorage.clear())
afterEach(() => view.unmount())

describe('the model of a mesh', () => {
  it('is picked in two clicks, writing the right variant once and keeping the rest', async () => {
    await show('Mesh', { color: [1, 0, 0, 1] })
    await click(field())
    await click(find('[data-choice="anvil"]'))
    expect(test.writes).toEqual([['/shape', { voxel: 'voxels/anvil.voxel.yaml' }]])
    expect(test.values()[0]).toMatchObject({ color: [1, 0, 0, 1] })
    expect(field().textContent).toContain('anvil')
    await click(field())
    await click(find('[data-choice="Sphere"]'))
    expect(test.writes.at(-1)).toEqual(['/shape', 'sphere'])
  })

  it('says when the objects differ, and gives them all the chosen one', async () => {
    await show('Mesh', { shape: 'cube' }, { shape: 'sphere' })
    expect(field().textContent).toContain('Several values')
    await click(field())
    await click(find('[data-choice="Cube"]'))
    expect(test.writes).toHaveLength(1)
    expect(test.values()).toEqual([{ shape: 'cube' }, { shape: 'cube' }])
  })

  it('writes nothing on Escape', async () => {
    await show('Mesh', {})
    await click(field())
    key(find('[data-asset-popup] input'), 'Escape')
    await settle()
    expect(popup()).toBeNull()
    expect(test.writes).toEqual([])
  })

  const arm = { shape: { assembly_part: { assembly: 'old.assembly.yaml', part: 'arm' } } }
  const leg = { shape: { assembly_part: { assembly: 'old.assembly.yaml', part: 'leg' } } }

  it('shows the part, and never carries it to another model', async () => {
    await show('Mesh', arm)
    expect(find<HTMLInputElement>('input[aria-label="Part"]').value).toBe('arm')
    await click(field())
    await click(find('[data-choice="knight"]'))
    expect(test.writes).toEqual([['/shape', { assembly: 'knight.assembly.yaml' }]])
  })

  it('goes from one part to the whole model', async () => {
    await show('Mesh', arm)
    const whole = [...document.querySelectorAll('button')].find((b) => b.textContent === 'Whole model')!
    await click(whole)
    expect(test.writes).toEqual([['/shape', { assembly: 'old.assembly.yaml' }]])
  })

  it('keeps the Part box for different parts of one model', async () => {
    await show('Mesh', arm, leg)
    expect(field().textContent).toContain('old')
    expect(document.querySelector('input[aria-label="Part"]')).not.toBeNull()
  })

  it('gives objects that differ the whole model, not one part of it', async () => {
    await show('Mesh', arm, { shape: 'cube' })
    await click(field())
    await click(find('[data-choice="old"]'))
    expect(test.values()).toEqual([{ shape: { assembly: 'old.assembly.yaml' } }, { shape: { assembly: 'old.assembly.yaml' } }])
  })

  it('has the same control on every entry of a grid', async () => {
    await show('MeshGrid', { legend: { a: { shape: 'cube' } } })
    const folds = [...document.querySelectorAll<HTMLElement>('button[aria-expanded="false"]')]
    for (const fold of folds) await click(fold)
    expect(field().textContent).toContain('Cube')
  })
})

describe('the other pickers', () => {
  it('picks a sound for an audio emitter', async () => {
    await show('AudioEmitter', {})
    await click(find('[aria-label^="Sound:"]'))
    await click(find('[data-choice="footstep"]'))
    expect(test.writes).toEqual([['/sound', 'sounds/footstep.wav']])
  })

  it('picks the object of a joint, never the object itself', async () => {
    edited = [{ index: 1, generation: 0 }]
    await show('Joint', { a: { index: 3, generation: 0 }, b: { index: 2, generation: 0 }, kind: { fixed: {} } })
    await click(find('[aria-label^="Second body:"]'))
    const rows = () => [...document.querySelectorAll<HTMLElement>('[data-object-popup] [role="option"]')]
    // `Joint.a` and `b` may name their own object.
    expect(rows().map((r) => r.textContent).join()).toContain('guard')
    await click(rows().find((r) => r.textContent?.includes('anvil'))!)
    expect(test.writes).toEqual([['/b', { index: 7, generation: 0 }]])
  })

  it('leaves the object itself out where the field forbids it', async () => {
    edited = [{ index: 1, generation: 0 }]
    await show('CameraRig', {})
    await click(find('[aria-label^="Target:"]'))
    const names = [...document.querySelectorAll('[data-object-popup] [role="option"]')].map((r) => r.textContent)
    expect(names.join()).toContain('smith')
    expect(names.join()).not.toContain('guard')
  })
})

describe('names', () => {
  const choicesFor = (found: readonly string[] | undefined, node: object) =>
    createFormPickers({ assets, objects: createFakeObjects(), names: () => found, self: () => [] }).choices!(
      'clips',
      node as FieldNode,
    )

  it('offers the names, and keeps one nothing declares', () => {
    expect(choicesFor(['walk'], { value: 'walk', mixed: false })).toEqual([{ value: 'walk', label: 'walk' }])
    expect(choicesFor(['walk'], { value: 'jog', mixed: false })?.at(-1)).toEqual({ value: 'jog', label: 'jog (not found)' })
    expect(choicesFor(['walk'], { value: 'jog', mixed: true })).toHaveLength(1)
    expect(choicesFor([], { value: '', mixed: false })).toBeUndefined()
    expect(choicesFor(undefined, { value: '', mixed: false })).toBeUndefined()
  })
})

describe('a file the list does not have yet', () => {
  it('is not guessed to be a mesh', () => {
    expect(shapeFor('knight.assembly.yaml', [])).toBeUndefined()
  })
})
