// @vitest-environment jsdom
import { act, useState } from 'react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { Dialog } from './Dialog.tsx'
import { find, key, mount, settle } from './testDom.ts'

function Opener({ busy, onClose }: { busy?: string; onClose: () => void }) {
  const [open, setOpen] = useState(false)
  return (
    <>
      <button onClick={() => setOpen(true)}>open</button>
      <Dialog
        open={open}
        title="Delete?"
        busy={busy}
        onClose={() => {
          setOpen(false)
          onClose()
        }}
        actions={[{ label: 'Delete', run: () => {} }]}
      />
    </>
  )
}

describe('Dialog', () => {
  let view: ReturnType<typeof mount>
  afterEach(() => view.unmount())

  const open = async (busy?: string) => {
    const onClose = vi.fn()
    view = mount(<Opener busy={busy} onClose={onClose} />)
    const opener = find<HTMLButtonElement>('button')
    act(() => opener.focus())
    act(() => opener.click())
    await settle()
    return { opener, onClose }
  }

  it('takes the focus, and gives it back after Escape', async () => {
    const { opener, onClose } = await open()
    expect(find('[role="dialog"]').contains(document.activeElement)).toBe(true)
    key(document.activeElement!, 'Escape')
    await settle()
    expect(onClose).toHaveBeenCalledTimes(1)
    expect(document.activeElement).toBe(opener)
  })

  it('stays while busy', async () => {
    const { onClose } = await open('Deleting…')
    key(document.activeElement!, 'Escape')
    await settle()
    expect(onClose).not.toHaveBeenCalled()
    expect(document.querySelector('[role="dialog"]')).not.toBeNull()
  })
})
