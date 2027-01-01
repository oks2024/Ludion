// jsdom has no layout: every element gets a viewport, so that virtual lists render.

import { afterAll, beforeAll } from 'vitest'

export function fakeLayout(): void {
  const size = { offsetHeight: 400, offsetWidth: 390, clientHeight: 400, clientWidth: 390 }
  const previous = new Map<string, PropertyDescriptor | undefined>()
  beforeAll(() => {
    for (const [name, value] of Object.entries(size)) {
      previous.set(name, Object.getOwnPropertyDescriptor(HTMLElement.prototype, name))
      Object.defineProperty(HTMLElement.prototype, name, { configurable: true, get: () => value })
    }
  })
  afterAll(() => {
    for (const [name, descriptor] of previous) {
      if (descriptor) Object.defineProperty(HTMLElement.prototype, name, descriptor)
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>)[name]
    }
  })
}
