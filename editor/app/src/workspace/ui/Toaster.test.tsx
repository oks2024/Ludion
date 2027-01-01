// @vitest-environment jsdom
import { act } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { mount } from './testDom.ts'
import { Toaster } from './Toaster.tsx'
import { showToast } from './toasts.ts'

describe('Toaster', () => {
  let view: ReturnType<typeof mount>
  afterEach(() => {
    view.unmount()
    vi.useRealTimers()
  })

  it('does not count down a message that waits behind others', () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] })
    view = mount(<Toaster />)
    act(() => {
      showToast({ message: 'deleted' })
      for (let i = 0; i < 3; i++) showToast({ message: `failed ${i}`, error: true })
    })
    act(() => {
      vi.advanceTimersByTime(20_000)
    })
    expect(document.body.textContent).toContain('deleted')
    const close = () =>
      act(() => {
        document.querySelector<HTMLButtonElement>('[aria-label="Close message"]')!.click()
      })
    close()
    act(() => {
      vi.advanceTimersByTime(20_000)
    })
    expect(document.body.textContent).not.toContain('deleted')
  })
})
