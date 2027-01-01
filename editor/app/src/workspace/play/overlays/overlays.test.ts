import { describe, expect, it } from 'vitest'
import {
  availability,
  DEFAULT_CHOICE,
  extraCount,
  nextCategories,
  OVERLAYS,
  partly,
  shownChoice,
  showsNothing,
} from './overlays.ts'

const of = (id: string) => OVERLAYS.find((o) => o.id === id)!

describe('overlays', () => {
  it('lists the six of the menu in order, with the engine’s names', () => {
    expect(OVERLAYS.map((o) => [o.label, o.category])).toEqual([
      ['Icons', 'icons'],
      ['Colliders', 'colliders'],
      ['Paths', 'path'],
      ['AI sight', 'perception'],
      ['Navigation', 'nav'],
      ['Zones', 'zones'],
    ])
  })

  it('treats icons and zones as missing without the engine’s list', () => {
    expect([...availability(null)]).toEqual(['colliders', 'paths', 'sight', 'navigation'])
    expect([...availability(['icons', 'colliders'])]).toEqual(['icons', 'colliders'])
  })

  it('keeps what others switched on, adding and removing only what is named', () => {
    expect(nextCategories(['motor', 'colliders', 'nav:grid'], ['nav'], ['colliders'])).toEqual([
      'motor',
      'nav:grid',
      'nav',
    ])
    expect(nextCategories(['nav'], ['nav'], [])).toEqual(['nav'])
    expect(nextCategories(['all'], ['nav'], ['colliders'])).toEqual(['all'])
  })

  it('ticks a click, then the engine’s set, then the wish', () => {
    const wanted = { ...DEFAULT_CHOICE, navigation: true }
    expect(shownChoice(wanted, {}, null, null)).toEqual(wanted)
    expect(shownChoice(wanted, {}, ['colliders'], null)).toEqual({
      ...DEFAULT_CHOICE,
      colliders: true,
    })
    expect(shownChoice(wanted, { paths: true }, ['all'], null)).toMatchObject({
      colliders: true,
      paths: true,
    })
    expect(shownChoice(wanted, { colliders: false }, ['all'], null).colliders).toBe(false)
    expect(partly(of('navigation'), ['nav:grid'])).toBe(true)
    expect(partly(of('navigation'), ['nav:grid', 'nav'])).toBe(false)
    expect(partly(of('navigation'), ['all'])).toBe(false)
    expect(partly(of('navigation'), null)).toBe(false)
  })

  it('says nothing is drawn only when drawn can tell', () => {
    const on = { ...DEFAULT_CHOICE, colliders: true, paths: true }
    expect(showsNothing(of('colliders'), on, [], null)).toBe(true)
    expect(showsNothing(of('colliders'), on, ['colliders'], null)).toBe(false)
    expect(showsNothing(of('colliders'), on, null, null)).toBe(false)
    expect(showsNothing(of('navigation'), on, [], null)).toBe(false)
    expect(showsNothing(of('paths'), on, [], null)).toBe(false)
    expect(showsNothing(of('paths'), on, [], ['path'])).toBe(true)
    expect(showsNothing(of('icons'), on, [], null)).toBe(false)
  })

  it('counts what is on besides the icons', () => {
    expect(extraCount(DEFAULT_CHOICE, null)).toBe(0)
    expect(extraCount({ ...DEFAULT_CHOICE, colliders: true, zones: true }, null)).toBe(1)
  })
})
