import { entityKey } from '../store/selection.ts'
import type { InspectorSection, InspectorTarget } from './contract.ts'

export const INSPECTOR_SECTIONS: readonly InspectorSection[] = []

/** The host's React `key` for a section, beside the section's id. */
export function sectionKey(target: InspectorTarget, component: string | null): string {
  return `${target.entities.map(entityKey).join()}/${component ?? ''}`
}

export type InspectorEntry =
  | { readonly kind: 'custom'; readonly section: InspectorSection }
  | { readonly kind: 'standard'; readonly component: string }

/**
 * What the Inspector shows for `target`: the sections that apply, by `order`, each component's
 * standard form after the last of its own sections, then the forms of the components that have none.
 */
export function sectionsFor(
  target: InspectorTarget,
  sections: readonly InspectorSection[],
): InspectorEntry[] {
  const shown = sections
    .filter(
      (s) =>
        (s.component === null || target.components.includes(s.component)) &&
        (s.when?.(target) ?? true),
    )
    .sort((a, b) => a.order - b.order)
  const replaced = new Set(shown.filter((s) => s.replaces).map((s) => s.component))
  const standard = (component: string): InspectorEntry[] =>
    replaced.has(component) ? [] : [{ kind: 'standard', component }]
  const entries = shown.flatMap((section, at): InspectorEntry[] => {
    const last = !shown.slice(at + 1).some((other) => other.component === section.component)
    const own: InspectorEntry = { kind: 'custom', section }
    return section.component !== null && last ? [own, ...standard(section.component)] : [own]
  })
  const covered = new Set(shown.map((s) => s.component))
  return [...entries, ...target.components.filter((c) => !covered.has(c)).flatMap(standard)]
}
