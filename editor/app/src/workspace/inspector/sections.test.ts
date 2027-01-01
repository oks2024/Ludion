import { describe, expect, it } from 'vitest'
import type { InspectorSection, InspectorTarget } from './contract.ts'
import { sectionKey, sectionsFor } from './sections.ts'

const section = (id: string, order: number, component: string | null, over: Partial<InspectorSection> = {}) => ({
  id,
  title: id,
  icon: 'code' as const,
  order,
  component,
  load: async () => ({ default: () => null }),
  ...over,
})

const target: InspectorTarget = {
  entities: [{ index: 1, generation: 0 }],
  primary: { index: 1, generation: 0 },
  components: ['Transform', 'Mesh', 'Light'],
}

const shown = (sections: InspectorSection[]) =>
  sectionsFor(target, sections).map((e) => (e.kind === 'custom' ? e.section.id : `form ${e.component}`))

describe('sectionsFor', () => {
  it('gives every component its standard form', () => {
    expect(shown([])).toEqual(['form Transform', 'form Mesh', 'form Light'])
  })

  it('orders sections, and lets one replace a form', () => {
    expect(
      shown([
        section('light', 20, 'Light', { replaces: true }),
        section('object', 10, null),
        section('mesh', 30, 'Mesh'),
        section('absent', 1, 'Camera'),
        section('hidden', 2, null, { when: () => false }),
      ]),
    ).toEqual(['object', 'light', 'mesh', 'form Mesh', 'form Transform'])
  })
})

describe('sectionKey', () => {
  it('changes with the objects, their order and the component', () => {
    const [a, b] = [
      { index: 1, generation: 0 },
      { index: 2, generation: 0 },
    ]
    const key = (entities: (typeof a)[], component: string | null) =>
      sectionKey({ ...target, entities }, component)
    const keys = [
      key([a], 'Light'),
      key([b], 'Light'),
      key([a, b], 'Light'),
      key([b, a], 'Light'),
      key([{ ...a, generation: 1 }], 'Light'),
      key([a], 'Mesh'),
      key([a], null),
    ]
    expect(new Set(keys).size).toBe(keys.length)
  })
})
