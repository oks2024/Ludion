import { describe, expect, it } from 'vitest'
import type { FolderReport } from './host.ts'
import {
  buildNote,
  folderName,
  folderScreen,
  joinPath,
  openedText,
  pastedFolder,
  placeText,
} from './model.ts'

describe('folderName', () => {
  it.each([
    ['My Game!', 'my-game'],
    ['Élan  vital', 'elan-vital'],
    ['snake_case-ok', 'snake_case-ok'],
    ['__-trim-__', 'trim'],
    ['2048', 'game-2048'],
    ['ﬁsh', 'fish'],
    ['  ', ''],
    ['!!!', ''],
    ['日本', ''],
  ])('%j makes %j', (name, folder) => expect(folderName(name)).toBe(folder))
})

describe('pastedFolder', () => {
  it.each([
    ['  D:\\Games\\a  ', 'D:\\Games\\a'],
    ['"D:\\Games\\My Game"', 'D:\\Games\\My Game'],
    ["'/home/a/b'", '/home/a/b'],
    ['file:///D:/Games/My%20Game', 'D:/Games/My Game'],
    ['file:///Users/a/game', '/Users/a/game'],
    ['D:\\Games\\a\\ludion.toml', 'D:\\Games\\a'],
    ['D:\\ludion.toml', 'D:\\'],
    ['/ludion.toml', '/'],
    ['\\\\server\\share\\game', '\\\\server\\share\\game'],
  ])('reads %j', (text, folder) => expect(pastedFolder(text)).toBe(folder))

  it.each(['games/a', 'hello', '', 'D:\\a\nD:\\b', 'file:///D:/%E0'])('refuses %j', (text) =>
    expect(pastedFolder(text)).toBeNull(),
  )
})

describe('openedText', () => {
  // Local times, so that the calendar day is what the text is about.
  const now = new Date(2026, 2, 20, 0, 30).getTime()
  const at = (...parts: [number, number, number, number, number?]) => new Date(...parts).getTime()
  it.each([
    [null, ''],
    [now - 30_000, 'Opened just now'],
    [now - 60_000, 'Opened 1 minute ago'],
    [now - 5 * 60_000, 'Opened 5 minutes ago'],
    [at(2026, 2, 20, 0), 'Opened 30 minutes ago'],
    [at(2026, 2, 19, 23, 0), 'Opened yesterday'],
    [at(2026, 2, 19, 0, 1), 'Opened yesterday'],
    [at(2026, 2, 18, 23, 59), 'Opened 2 days ago'],
    [at(2026, 2, 14, 12), 'Opened 6 days ago'],
    [at(2026, 2, 12, 12), 'Opened 12 March 2026'],
    [now + 3_600_000, 'Opened today'],
  ])('%s reads %j', (opened, text) => expect(openedText(opened, now)).toBe(text))

  it('says today for an earlier hour of the same day', () => {
    expect(openedText(at(2026, 2, 20, 1), at(2026, 2, 20, 9))).toBe('Opened today')
  })
})

describe('placeText', () => {
  it('gives the parent folder', () => {
    expect(placeText('D:\\Games\\shooter')).toBe('D:\\Games')
    expect(placeText('D:\\shooter')).toBe('D:\\')
    expect(placeText('/shooter')).toBe('/')
    expect(placeText('/home/a/shooter/')).toBe('/home/a')
  })

  it('cuts the middle and keeps both ends', () => {
    const text = placeText(`D:\\Start\\${'x'.repeat(80)}\\End\\game`, 30)
    expect(text).toHaveLength(30)
    expect(text.startsWith('D:\\Start\\')).toBe(true)
    expect(text).toContain('…')
    expect(text.endsWith('\\End')).toBe(true)
  })
})

it('joins with the separator of the place', () => {
  expect(joinPath('D:\\Games\\', 'a')).toBe('D:\\Games\\a')
  expect(joinPath('/home/b', 'a')).toBe('/home/b/a')
})

describe('folderScreen', () => {
  const actions = (report: Parameters<typeof folderScreen>[0]) =>
    folderScreen(report).actions.map((action) => action.action)
  const inside: Extract<FolderReport, { kind: 'notProject' }> = {
    kind: 'notProject',
    dir: '/a',
    above: null,
    inside: [{ dir: '/a/b', name: 'b' }],
    more: true,
  }

  it('follows the table', () => {
    expect(actions(inside)).toEqual(['makeHere', 'choose'])
    expect(folderScreen(inside).title).toBe('This folder is not a project, but it holds some')
    expect(folderScreen(inside).more).not.toBeNull()
    const above = { ...inside, inside: [], more: false, above: { dir: '/', name: 'Top' } }
    expect(actions(above)).toEqual(['openAbove', 'choose'])
    expect(folderScreen(above).title).toBe('This folder is part of the project Top')
    expect(actions({ ...above, above: null })).toEqual(['makeHere', 'choose'])
    expect(actions({ kind: 'broken', dir: '/a', details: 'x' })).toEqual(['checkAgain', 'choose'])
    expect(actions({ kind: 'missing', dir: '/a' })).toEqual(['checkAgain', 'choose'])
    expect(actions({ kind: 'notFolder', dir: '/a' })).toEqual(['choose'])
    expect(actions({ kind: 'unreadable', dir: '/a', details: 'x' })).toEqual(['checkAgain'])
  })
})

describe('buildNote', () => {
  it('says nothing when unknown or ready', () => {
    expect(buildNote(null)).toBeNull()
    expect(buildNote({ rust: true, engineSource: true })).toBeNull()
  })

  it('names what is missing, Rust first', () => {
    const rust = buildNote({ rust: false, engineSource: true })!
    const source = buildNote({ rust: true, engineSource: false })!
    const both = buildNote({ rust: false, engineSource: false })!
    expect(rust.sentence).toContain('cannot build games yet')
    expect(source.sentence).toContain('New projects')
    expect(both.sentence).toBe(rust.sentence)
    expect(both.details).toEqual([...rust.details, ...source.details])
    expect(both.details.concat(both.sentence, source.sentence).join(' ')).not.toMatch(
      /checkout|published/i,
    )
  })
})
