import { describe, expect, it } from 'vitest'
import { FileError } from './watchedFile.ts'
import { readYaml } from './yaml.ts'

function failure(run: () => unknown): FileError {
  try {
    run()
  } catch (error) {
    expect(error).toBeInstanceOf(FileError)
    return error as FileError
  }
  throw new Error('it did not fail')
}

const text = `kind: atlas
regions:
  ship/idle:
    rect: [0, 0, 16, 12]
flipbooks:
  - name: bank
    frames: [a]
`

describe('readYaml', () => {
  it('gives the values and their lines', () => {
    const yaml = readYaml(text, 'a.yaml')
    expect(yaml.value.kind).toBe('atlas')
    expect(yaml.lineOf([])).toBe(1)
    expect(yaml.lineOf(['regions', 'ship/idle'])).toBe(3)
    expect(yaml.lineOf(['regions', 'ship/idle', 'rect'])).toBe(4)
    expect(yaml.lineOf(['flipbooks', 0, 'frames'])).toBe(7)
    expect(yaml.lineOf(['flipbooks', 0, 'fps'])).toBe(6)
    expect(yaml.lineOf(['nothing', 'here'])).toBe(1)
  })

  it('fails at a place', () => {
    const error = failure(() => readYaml(text, 'a.yaml').fail(['flipbooks', 0], 'No speed.'))
    expect(error).toMatchObject({ message: 'No speed.', file: 'a.yaml', line: 6 })
  })

  it('names the line of a mistake once, and the parser apart from the message', () => {
    const error = failure(() => readYaml('a: 1\nb: c: d\n', 'a.yaml'))
    expect(error.message).toBe('This file has a mistake, so it cannot be read.')
    expect(error.line).toBe(2)
    expect(error.file).toBe('a.yaml')
    expect(error.detail).toMatch(/^[^\n]+$/)
    expect(error.detail).not.toMatch(/line \d/)
  })

  it('names the line where an unclosed quote or bracket starts', () => {
    const below = 'c: 2\nd: 3\n'
    for (const open of ['"unclosed', "'unclosed", '[1, 2', '{x: 1']) {
      const error = failure(() => readYaml(`a: 1\nb: ${open}\n${below}`, 'a.yaml'))
      expect(error.line, open).toBe(2)
    }
  })

  it('names the line of an alias to nothing', () => {
    expect(failure(() => readYaml('a: 1\nb: *gone\n', 'a.yaml')).line).toBe(2)
  })

  it('refuses an empty file and a list', () => {
    expect(failure(() => readYaml('', 'a.yaml')).message).toMatch(/empty/)
    expect(failure(() => readYaml('- a\n', 'a.yaml')).message).toMatch(/named settings/)
  })
})
