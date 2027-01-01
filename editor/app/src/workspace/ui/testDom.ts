// Mounting and input helpers for the control tests.
import { act, type ReactNode } from 'react'
import { createRoot } from 'react-dom/client'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

export function mount(node: ReactNode) {
  const host = document.body.appendChild(document.createElement('div'))
  const root = createRoot(host)
  const render = (next: ReactNode) => act(() => root.render(next))
  render(node)
  return {
    render,
    unmount() {
      act(() => root.unmount())
      host.remove()
    },
  }
}

export const find = <T extends HTMLElement = HTMLElement>(selector: string): T => {
  const element = document.querySelector<T>(selector)
  if (!element) throw new Error(`nothing matches ${selector}`)
  return element
}

export function type(input: HTMLInputElement, text: string) {
  act(() => {
    input.focus()
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, text)
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })
}

export function key(target: EventTarget, name: string, type = 'keydown') {
  act(() => {
    target.dispatchEvent(new KeyboardEvent(type, { key: name, bubbles: true, cancelable: true }))
  })
}

export function pointer(target: EventTarget, type: string, x = 0, y = 0) {
  act(() => {
    target.dispatchEvent(
      new PointerEvent(type, {
        bubbles: true,
        cancelable: true,
        button: 0,
        buttons: type === 'pointerup' ? 0 : 1,
        clientX: x,
        clientY: y,
        pointerId: 1,
        pointerType: 'mouse',
        isPrimary: true,
      }),
    )
  })
}

/** Lets timers and animation frames queued by a popup run. */
export const settle = () => act(() => new Promise<void>((done) => setTimeout(done, 20)))
