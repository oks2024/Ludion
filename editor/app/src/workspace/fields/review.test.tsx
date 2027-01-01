// @vitest-environment jsdom
// The form over values that change under it, several objects, and what a refusal does.

import { act, useState } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { find, key, mount, settle, type } from '../ui/testDom.ts'
import { at, withValue } from './pointer.ts'
import { SchemaForm, type SchemaFormProps } from './SchemaForm.tsx'

let mounted: ReturnType<typeof mount> | undefined
afterEach(() => {
  mounted?.unmount()
  mounted = undefined
})

/** A form over values held like a caller holds them, which a poll can replace. */
function show(schema: unknown, start: readonly unknown[], props: Partial<SchemaFormProps> = {}) {
  const held = { values: start, writes: vi.fn(), cancel: vi.fn(), poll: (_: readonly unknown[]) => {} }
  function Caller() {
    const [values, setValues] = useState(start)
    held.values = values
    held.poll = (next) => act(() => setValues(next))
    const save = (pointer: string, next: readonly unknown[]) => {
      held.writes(pointer, next)
      setValues((before) => before.map((v, i) => (next[i] === undefined ? v : withValue(v, pointer, next[i]))))
    }
    const all = (value: unknown) => values.map(() => value)
    return (
      <SchemaForm
        schema={schema}
        values={values}
        port={{
          preview: () => {},
          commit: (pointer, value) => save(pointer, all(value)),
          previewEach: () => {},
          commitEach: save,
          cancel: held.cancel,
        }}
        {...props}
      />
    )
  }
  mounted = mount(<Caller />)
  return held
}

const box = (label: string) => find<HTMLInputElement>(`input[type="text"][aria-label="${label}"]`)
const press = (label: string) => act(() => find<HTMLButtonElement>(`[aria-label="${label}"]`).click())
const enter = (label: string, text: string) => {
  type(box(label), text)
  key(box(label), 'Enter')
}
const fold = (title: string) => [...document.querySelectorAll('button')].find((b) => b.textContent === title)!

const number = { type: 'number', default: 0 }
const object = (properties: Record<string, unknown>) => ({ type: 'object', properties })
const names = object({ names: { type: 'array', items: { type: 'string' } } })

describe('half-typed text in a list', () => {
  it('stays with its item when items are inserted, removed or moved', () => {
    const form = show(names, [{ names: ['a', 'b'] }])
    act(() => box('2').focus())
    type(box('2'), 'typed')
    form.poll([{ names: ['new', 'a', 'b'] }])
    expect(box('3').value).toBe('typed')
    key(box('3'), 'Enter')
    expect(form.values[0]).toEqual({ names: ['new', 'a', 'typed'] })
  })

  it('is dropped with its item', () => {
    const form = show(names, [{ names: ['a', 'b'] }])
    type(box('1'), 'typed')
    form.poll([{ names: ['b'] }])
    expect(form.writes).not.toHaveBeenCalled()
    expect(box('1').value).toBe('b')
  })

  it('keeps focus on the item after Move', async () => {
    const form = show(names, [{ names: ['a', 'b', 'c'] }])
    press('Move Names 1 down')
    await settle()
    expect(form.values[0]).toEqual({ names: ['b', 'a', 'c'] })
    expect(document.activeElement?.getAttribute('aria-label')).toBe('Move Names 2 down')
  })
})

describe('a poll while typing', () => {
  const schema = object({ power: number, at: { type: 'array', items: number, minItems: 3, maxItems: 3 } })

  it('that makes the objects equal leaves the box alone', () => {
    const form = show(schema, [{ power: 1, at: [1, 0, 0] }, { power: 2, at: [2, 0, 0] }])
    act(() => box('Power').focus())
    type(box('Power'), '5')
    form.poll([{ power: 3, at: [1, 0, 0] }, { power: 3, at: [2, 0, 0] }])
    expect(form.writes).not.toHaveBeenCalled()
    expect(box('Power').value).toBe('5')
    act(() => box('At X').focus())
    type(box('At X'), '7')
    form.poll([{ power: 5, at: [1, 0, 0] }, { power: 5, at: [1, 0, 0] }])
    expect(box('At X').value).toBe('7')
  })

  it('is kept by a write to a map', () => {
    const map = object({ poses: { type: 'object', additionalProperties: number } })
    const form = show(map, [{ poses: { a: 1 } }])
    type(box('New name in Poses'), 'c')
    form.poll([{ poses: { a: 1, b: 2 } }])
    key(box('New name in Poses'), 'Enter')
    expect(form.values[0]).toEqual({ poses: { a: 1, b: 2, c: 0 } })
  })
})

describe('several objects', () => {
  it('keep their own opacity and brightness', () => {
    const schema = object({ color: { type: 'array', items: number, minItems: 4, maxItems: 4 } })
    const form = show(schema, [{ color: [4, 0, 0, 1] }, { color: [0, 1, 0, 0.5] }])
    enter('Colour', '#0000ff')
    expect(form.values).toEqual([{ color: [0, 0, 4, 1] }, { color: [0, 0, 1, 0.5] }])
  })

  it('keep their own lists', () => {
    const form = show(names, [{ names: ['a'] }, { names: ['x', 'y'] }])
    press('Add to Names')
    expect(form.values).toEqual([{ names: ['a', ''] }, { names: ['x', 'y', ''] }])
    press('Remove Names 1')
    expect(form.values).toEqual([{ names: [''] }, { names: ['y', ''] }])
  })

  it('get an optional part only where it is missing', async () => {
    const schema = object({ rim: { anyOf: [object({ power: { type: 'number', default: 1 } }), { type: 'null' }] } })
    const form = show(schema, [{ rim: { power: 7 } }, {}])
    await act(async () => find<HTMLElement>('[aria-label="Rim on or off"]').click())
    await settle()
    const option = [...document.querySelectorAll<HTMLElement>('[role="option"]')].find((o) => o.textContent === 'On for all')!
    await act(async () => {
      option.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }))
      option.click()
    })
    expect(form.values).toEqual([{ rim: { power: 7 } }, { rim: { power: 1 } }])
  })
})

describe('refused values', () => {
  it('are held within the limits in a vector', () => {
    const schema = object({ size: { type: 'array', items: { type: 'number', minimum: 0, default: 1 }, minItems: 2, maxItems: 2 } })
    const form = show(schema, [{ size: [1, 1] }])
    enter('Size X', '-3')
    expect(form.values[0]).toEqual({ size: [0, 1] })
  })

  it('wait for the object a choice points at', async () => {
    const entity = { type: 'object', 'x-entity-ref': {} }
    const schema = object({
      mode: { oneOf: [{ const: 'free' }, { type: 'object', required: ['playhead'], properties: { playhead: entity } }] },
    })
    const pick = { index: 4, generation: 1 }
    const form = show(schema, [{ mode: 'free' }], {
      pickers: {
        renderObject: ({ onChange }) => (
          <button type="button" aria-label="Pick" onClick={() => onChange(pick)}>
            pick
          </button>
        ),
      },
    })
    await act(async () => find<HTMLElement>('[aria-label="Mode"]').click())
    await settle()
    const option = [...document.querySelectorAll<HTMLElement>('[role="option"]')].find((o) => o.textContent === 'Playhead')!
    await act(async () => {
      option.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }))
      option.click()
    })
    expect(form.writes).not.toHaveBeenCalled()
    press('Pick')
    expect(form.values[0]).toEqual({ mode: { playhead: pick } })
  })
})

describe('no edit', () => {
  it('is committed when nothing changed', async () => {
    const form = show(object({ power: number }), [{ power: 1, old: 2 }])
    await act(async () => fold('Advanced').click())
    const area = find<HTMLTextAreaElement>('textarea')
    const write = (text: string) => {
      act(() => {
        area.focus()
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(area, text)
        area.dispatchEvent(new Event('input', { bubbles: true }))
      })
      act(() => area.blur())
    }
    write('{"old": 2, "power": 1}')
    expect(form.writes).not.toHaveBeenCalled()
    // A setting the schema lacks, already there, does not stand in the way.
    write('{"old": 2, "power": 3}')
    expect(form.values[0]).toEqual({ old: 2, power: 3 })
  })

  it('is previewed for a stored value outside the limits that an arrow gives up', () => {
    const form = show(object({ power: { type: 'number', maximum: 1, default: 0 } }), [{ power: 5 }])
    key(box('Power'), 'ArrowDown')
    key(box('Power'), 'Escape')
    expect(form.writes).not.toHaveBeenCalled()
    expect(form.cancel).toHaveBeenCalled()
  })
})

describe('paste', () => {
  it('writes the value beside a setting the schema lacks', async () => {
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { readText: async () => '8' } })
    const form = show(object({ power: number }), [{ power: 1, old: 2 }])
    const trigger = find<HTMLButtonElement>('[aria-label="Options for Power"]')
    act(() => trigger.focus())
    act(() => trigger.click())
    await settle()
    const item = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((e) => e.textContent?.includes('Paste'))!
    await act(async () => item.click())
    await settle()
    expect(at(form.values[0], '/power')).toBe(8)
  })
})

describe('a refusal', () => {
  const schema = object({ group: object({ power: number }), state: { ...number, 'x-engine-written': true } })
  const errors = [
    { pointer: '/group/power', message: 'Too big.', help: 'Type less.' },
    { pointer: '/state', message: 'Stale.', help: 'Wait.' },
  ]

  it('shows on a read-only row, and correcting a field does not fold it away', async () => {
    show(schema, [{ group: { power: 1 }, state: 1 }], { errors })
    expect(document.body.textContent).toContain('Stale.')
    enter('Power', '2')
    expect(document.body.textContent).not.toContain('Too big.')
    expect(box('Power').value).toBe('2')
  })
})

describe('a refusal, further', () => {
  const schema = object({ group: object({ power: number }), other: number })
  const refused = () => [{ pointer: '/group/power', message: 'Too big.', help: 'Type less.' }]

  it('stays dismissed when passed again, and leaves unfolded what it unfolded', () => {
    let poll = () => {}
    function Caller() {
      const [errors, setErrors] = useState<ReturnType<typeof refused>>([])
      poll = () => act(() => setErrors(refused()))
      return (
        <SchemaForm
          schema={schema}
          values={[{ group: { power: 1 } }]}
          errors={errors}
          port={{ preview: vi.fn(), commit: vi.fn(), previewEach: vi.fn(), commitEach: vi.fn(), cancel: vi.fn() }}
        />
      )
    }
    mounted = mount(<Caller />)
    act(() => fold('Group').click())
    poll()
    enter('Power', '2')
    expect(box('Power')).toBeTruthy()
    poll()
    expect(document.body.textContent).not.toContain('Too big.')
  })

  it('shows on an overridden row what is wrong below it', () => {
    show(schema, [{}], { errors: refused(), overrides: { '/group': () => <span>own</span> } })
    expect(document.body.textContent).toContain('Too big.')
  })
})

describe('the same content in a new array', () => {
  it('draws no row again, nor does a change to another field', () => {
    const drawn = vi.fn()
    const overrides = {
      '/power': () => {
        drawn()
        return <span />
      },
    }
    const form = show(object({ power: number, other: number }), [{ power: 1, other: 1 }], { overrides })
    const before = drawn.mock.calls.length
    form.poll([{ power: 1, other: 1 }])
    form.poll([{ power: 1, other: 2 }])
    expect(drawn.mock.calls.length).toBe(before)
    form.poll([{ power: 3, other: 2 }])
    expect(drawn.mock.calls.length).toBe(before + 1)
  })
})
