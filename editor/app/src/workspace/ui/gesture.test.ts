import { describe, expect, it, vi } from 'vitest'
import { beginGesture } from './gesture.ts'

describe('a gesture', () => {
  const begin = () => {
    const onPreview = vi.fn()
    const onCommit = vi.fn()
    return { onPreview, onCommit, gesture: beginGesture({ value: 1, onPreview, onCommit }) }
  }

  it('commits once, and only a changed value', () => {
    const { onCommit, gesture } = begin()
    gesture.move(2)
    gesture.commit()
    gesture.commit()
    expect(onCommit.mock.calls).toEqual([[2]])
    const other = begin()
    other.gesture.move(2)
    other.gesture.move(1)
    other.gesture.commit()
    expect(other.onCommit).not.toHaveBeenCalled()
  })

  it('puts the start back on revert and takes no more moves', () => {
    const { onPreview, onCommit, gesture } = begin()
    gesture.move(2)
    gesture.revert()
    gesture.move(3)
    gesture.commit()
    expect(onPreview.mock.calls).toEqual([[2], [1]])
    expect(onCommit).not.toHaveBeenCalled()
  })
})
