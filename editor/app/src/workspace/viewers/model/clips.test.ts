import { describe, expect, it } from 'vitest'
import { readClips } from './clips.ts'
import { galleryFiles } from './testFiles.ts'

const clip = 'duration: 2.0\nloop: false\nevents:\n  - t: 1.0\n    name: hit\n'

describe('readClips', () => {
  const files = galleryFiles({ 'c.anim.yaml': clip })

  it('keeps the authored order and divides by the speed', async () => {
    const clips = await readClips(
      'a.yaml',
      { z: { clip: 'c.anim.yaml', speed: 4 }, a: { clip: 'c.anim.yaml', speed: 0 } },
      files,
    )
    expect(clips.map((c) => [c.name, c.length, c.loops, c.events[0].time])).toEqual([
      ['z', 0.5, false, 0.25],
      ['a', 2, false, 1],
    ])
  })

  it('names a clip file that is missing or has no length', async () => {
    await expect(
      readClips('a.yaml', { x: 'no.anim.yaml' }, galleryFiles({ 'no.anim.yaml': null })),
    ).rejects.toMatchObject({ file: 'no.anim.yaml' })
    await expect(
      readClips('a.yaml', { x: 'd.anim.yaml' }, galleryFiles({ 'd.anim.yaml': 'loop: true\n' })),
    ).rejects.toMatchObject({
      file: 'd.anim.yaml',
      message: expect.not.stringContaining('`'),
      detail: expect.stringContaining('duration'),
    })
  })
})
