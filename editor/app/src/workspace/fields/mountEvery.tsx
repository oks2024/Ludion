// The mount test of one quarter of the components, so that the test files can run side by side.

import { readFileSync } from 'node:fs'
import { resolve as path } from 'node:path'
import { expect, it, vi } from 'vitest'
import { parseWire } from '../../protocol/wireJson'
import { mount } from '../ui/testDom.ts'
import { fresh } from './fresh.ts'
import { deriveForm } from './model.ts'
import { withValue } from './pointer.ts'
import { resolve } from './schema.ts'
import { SchemaForm } from './SchemaForm.tsx'

const SNAPSHOT = path('../../crates/ludion-components/tests/snapshots/component_schemas.json')

const port = { preview: () => {}, commit: () => {}, previewEach: () => {}, commitEach: () => {}, cancel: () => {} }

export function mountEvery(part: 0 | 1 | 2 | 3): void {
  it('mounts in every variant with named controls and no raw text', () => {
    // Base UI's slider measures itself.
    globalThis.ResizeObserver ??= class {
      observe() {}
      unobserve() {}
      disconnect() {}
    }
    const schemas = parseWire(readFileSync(SNAPSHOT, 'utf8')) as Record<string, unknown>
    const errors = vi.spyOn(console, 'error')
    const bad: string[] = []
    for (const [at, [name, schema]] of Object.entries(schemas).entries()) {
      if (at % 4 !== part) continue
      const first = fresh(resolve(schema, schema), schema)
      const values = [first]
      for (const node of deriveForm(schema, [first], name)) {
        if (node.kind !== 'variant') continue
        for (const option of node.options) {
          if (option.value !== node.chosen) values.push(withValue(first, node.pointer, option.write))
        }
      }
      for (const value of values) {
        const one = mount(<SchemaForm schema={schema} values={[value]} port={port} component={name} />)
        for (const control of document.querySelectorAll('input, button, select, textarea, [role="switch"], [role="slider"]')) {
          if (control.closest('[aria-hidden="true"]')) continue
          const named = control.getAttribute('aria-label') ?? control.getAttribute('aria-labelledby') ?? control.textContent
          if (!named) bad.push(`${name}: unnamed ${control.outerHTML.slice(0, 120)}`)
        }
        if (document.querySelector('textarea')) bad.push(`${name}: raw text outside Advanced`)
        if (document.body.textContent?.includes('Change this under Advanced')) bad.push(`${name}: a field with no control`)
        one.unmount()
      }
    }
    expect([...new Set(bad)]).toEqual([])
    expect(errors).not.toHaveBeenCalled()
  }, 120_000)
}
