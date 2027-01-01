// @vitest-environment jsdom
import { readFileSync } from 'node:fs'
import { resolve as path } from 'node:path'
import { act, useState } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { rejectedField } from '../../viewer/rejectedFields.ts'
import { find, key, mount, settle, type } from '../ui/testDom.ts'
import { Example } from './example.tsx'
import { SchemaForm, type SchemaFormProps } from './SchemaForm.tsx'

// Base UI's slider measures itself.
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
}

let mounted: ReturnType<typeof mount> | undefined
afterEach(() => {
  mounted?.unmount()
  mounted = undefined
})

const SCHEMA = {
  type: 'object',
  properties: {
    speed: { type: 'number', default: 1, minimum: 0, maximum: 10 },
    at: { type: 'array', items: { type: 'number' }, minItems: 3, maxItems: 3, default: [0, 0, 0] },
    name: { type: 'string', default: '' },
  },
}

const port = () => ({ preview: vi.fn(), commit: vi.fn(), cancel: vi.fn(), previewEach: vi.fn(), commitEach: vi.fn() })

function show(props: Partial<SchemaFormProps> = {}) {
  const spy = port()
  mounted = mount(<SchemaForm schema={SCHEMA} values={[{}]} port={spy} {...props} />)
  return spy
}

const input = (label: string) => find<HTMLInputElement>(`input[type="text"][aria-label="${label}"]`)
const enter = (label: string, text: string) => {
  type(input(label), text)
  key(input(label), 'Enter')
}

describe('editing', () => {
  it('commits a slider gesture once', () => {
    const spy = show()
    const thumb = find('input[type="range"]')
    for (let i = 0; i < 3; i++) key(thumb, 'ArrowRight')
    expect(spy.commit).not.toHaveBeenCalled()
    key(thumb, 'ArrowRight', 'keyup')
    expect(spy.commit).toHaveBeenCalledTimes(1)
    expect(spy.commit.mock.calls[0][0]).toBe('/speed')
  })

  it('writes nothing on Escape', () => {
    const spy = show()
    type(input('Speed'), '7')
    key(input('Speed'), 'Escape')
    act(() => input('Speed').blur())
    expect(spy.commit).not.toHaveBeenCalled()
    expect(spy.preview).not.toHaveBeenCalled()
  })

  it('cancels rather than writes when a held arrow is given up', () => {
    const spy = show({ values: [{ at: [1, 0, 0] }, { at: [2, 0, 0] }], schema: { type: 'object', properties: { at: SCHEMA.properties.at } } })
    key(input('At Y'), 'ArrowUp')
    expect(spy.preview).toHaveBeenLastCalledWith('/at/1', 0.1)
    key(input('At Y'), 'Escape')
    expect(spy.cancel).toHaveBeenCalled()
    expect(spy.commit).not.toHaveBeenCalled()
  })

  it('resets through the row menu', async () => {
    const spy = show({ values: [{ speed: 3 }] })
    const trigger = find('[aria-label="Options for Speed"]')
    act(() => trigger.focus())
    act(() => trigger.click())
    await settle()
    const item = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((e) => e.textContent?.includes('Reset'))!
    await act(async () => item.click())
    expect(spy.commit).toHaveBeenCalledWith('', {})
  })

  it('edits one axis of a mixed vector', () => {
    const spy = show({ values: [{ at: [1, 2, 3] }, { at: [4, 2, 3] }] })
    expect(input('At X').placeholder).toBe('Several values')
    enter('At X', '9')
    expect(spy.commit.mock.calls).toEqual([['/at/0', 9]])
  })

  it('keeps half-typed text with the object it was typed on', () => {
    const [first, second] = [port(), port()]
    mounted = mount(<SchemaForm key="a" schema={SCHEMA} values={[{}]} port={first} />)
    type(input('Name'), 'Guard')
    mounted.render(<SchemaForm key="b" schema={SCHEMA} values={[{}]} port={second} />)
    expect(first.commit.mock.calls).toEqual([['/name', 'Guard']])
    expect(second.commit).not.toHaveBeenCalled()
  })

  it('shows a refusal beside its field until that field is edited', () => {
    function Host() {
      const [errors] = useState([{ pointer: '/speed', message: 'Too fast.', help: 'Type 10 or less.' }])
      return <SchemaForm schema={SCHEMA} values={[{}]} port={port()} errors={errors} />
    }
    mounted = mount(<Host />)
    expect(find('[role="alert"]').textContent).toBe('Too fast. Type 10 or less.')
    enter('Speed', '2')
    expect(document.querySelector('[role="alert"]')).toBeNull()
  })
})

describe('the README example', () => {
  it('is the code of example.tsx, and works', () => {
    const text = (file: string) => readFileSync(path('src/workspace/fields', file), 'utf8').replaceAll('\r\n', '\n')
    expect(text('README.md')).toContain(text('example.tsx'))
    mounted = mount(<Example />)
    enter('Max speed', '8')
    expect(input('Max speed').value).toBe('8')
  })
})

describe('unreadable text', () => {
  it('stays, is marked for a save to see, and goes with Escape', () => {
    const spy = show({ values: [{ at: [1, 0, 0] }, { at: [2, 0, 0] }] })
    type(input('At X'), 'abc')
    act(() => input('At X').blur())
    expect(input('At X').value).toBe('abc')
    expect(rejectedField()?.name).toBe('at/0')
    expect(find('[role="alert"]').textContent).toContain('Type a number')
    key(input('At X'), 'Escape')
    expect(rejectedField()).toBeNull()
    expect(spy.commit).not.toHaveBeenCalled()
  })

  it('is refused under Advanced when the box is left', async () => {
    const spy = show()
    const fold = [...document.querySelectorAll('button')].find((b) => b.textContent === 'Advanced')!
    await act(async () => fold.click())
    const box = find<HTMLTextAreaElement>('textarea')
    act(() => {
      box.focus()
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!.call(box, '{')
      box.dispatchEvent(new Event('input', { bubbles: true }))
    })
    act(() => box.blur())
    expect(rejectedField()).not.toBeNull()
    expect(box.value).toBe('{')
    expect(spy.commit).not.toHaveBeenCalled()
  })
})

describe('a number with no limit', () => {
  it('is an empty box that says so, without a slider', () => {
    const schema = { type: 'object', properties: { floor: { type: 'number', default: -3.4028234663852886e38 } } }
    show({ schema, values: [{}] })
    expect(input('Floor').value).toBe('')
    expect(input('Floor').placeholder).toBe('No limit')
    expect(document.querySelector('input[type="range"]')).toBeNull()
  })
})
