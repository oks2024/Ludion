// What the Add component list shows for the selected objects.

import type { EntityId } from '../../editor/undo'
import type { IconName } from '../ui/icons.tsx'
import { choicesFor, planAdd } from './actions.ts'
import { catalogueOf, describeComponent, GROUPS, type CatalogueRow } from './catalogue.ts'
import { missingFor } from './needs.ts'
import { findObject, isRefusal, type ObjectFacts, type PlanContext } from './plan.ts'
import { searchComponents } from './search.ts'

const MOST_USED = 8
/** Every object is named and placed in the hierarchy by other means. */
const ELSEWHERE = new Set(['Name', 'Parent', 'PrefabInstance'])

export interface AddRow {
  readonly name: string
  readonly title: string
  readonly sentence: string
  readonly icon: IconName
  /** Why it cannot be added. */
  readonly refused?: string
  /** Titles of what is added with it. */
  readonly also: readonly string[]
}

export interface AddSection {
  readonly heading?: string
  readonly rows: readonly AddRow[]
}

function toRow(ctx: PlanContext, row: CatalogueRow, targets: readonly EntityId[], objects: ObjectFacts[]): AddRow {
  // Stand-ins for the choices still to be made, so that only a real refusal is left.
  const choices = Object.fromEntries(choicesFor(row.name).map((c) => [c.pointer, 'chosen']))
  const planned = planAdd(ctx, row.name, targets, { choices })
  const also = new Set<string>()
  for (const object of objects) {
    if (object.components[row.name] !== undefined) continue
    for (const need of missingFor(row.name, Object.keys(object.components))) {
      also.add(describeComponent(need, ctx.schemas[need]).title)
    }
  }
  return {
    name: row.name,
    title: row.title,
    sentence: row.sentence,
    icon: row.icon,
    ...(isRefusal(planned) ? { refused: planned.refused } : {}),
    also: [...also],
  }
}

/** With no query, the most used and then the groups; else one list, best first. */
export function addSections(
  ctx: PlanContext,
  targets: readonly EntityId[],
  query: string,
  /** Why nothing can be added just now. */
  locked?: string,
): AddSection[] {
  const objects = targets.map((t) => findObject(ctx, t)).filter((o): o is ObjectFacts => o !== undefined)
  const offered = searchComponents(catalogueOf(ctx.schemas), query).filter(
    (row) => !ELSEWHERE.has(row.name) && !objects.every((o) => o.components[row.name] !== undefined),
  )
  const rows = (list: readonly CatalogueRow[]) =>
    list.map((row) => {
      const made = toRow(ctx, row, targets, objects)
      return locked === undefined ? made : { ...made, refused: locked }
    })
  if (query.trim() !== '') return offered.length === 0 ? [] : [{ rows: rows(offered) }]

  const top = offered.filter((row) => row.rank !== undefined).slice(0, MOST_USED)
  const rest = offered.filter((row) => !top.includes(row))
  return [
    { heading: 'Most used', rows: top },
    ...[...GROUPS, 'This game'].map((group) => ({
      heading: group,
      rows: rest.filter((row) => row.group === group),
    })),
  ]
    .filter((section) => section.rows.length > 0)
    .map((section) => ({ heading: section.heading, rows: rows(section.rows) }))
}
