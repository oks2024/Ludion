// The overlays of the menu, and how the choice meets the engine's set of drawn categories.

export type OverlayId = 'icons' | 'colliders' | 'paths' | 'sight' | 'navigation' | 'zones'

export interface Overlay {
  readonly id: OverlayId
  readonly label: string
  readonly hint: string
  /** The engine's name for it, in `render.debug`. */
  readonly category: string
}

export const OVERLAYS: readonly Overlay[] = [
  { id: 'icons', label: 'Icons', hint: 'Lights, cameras, sounds', category: 'icons' },
  { id: 'colliders', label: 'Colliders', hint: 'What blocks movement', category: 'colliders' },
  { id: 'paths', label: 'Paths', hint: 'Patrols and routes', category: 'path' },
  { id: 'sight', label: 'AI sight', hint: 'What characters can see', category: 'perception' },
  { id: 'navigation', label: 'Navigation', hint: 'Where characters can walk', category: 'nav' },
  { id: 'zones', label: 'Zones', hint: 'Triggers, sound, camera', category: 'zones' },
]

export type Choice = Readonly<Record<OverlayId, boolean>>

export const DEFAULT_CHOICE: Choice = {
  icons: true,
  colliders: false,
  paths: false,
  sight: false,
  navigation: false,
  zones: false,
}

/** What an engine that does not name its categories cannot be trusted to have. */
const LATER = new Set(['icons', 'zones'])

/** Whether the engine can show it; `known` is the engine's own list, null when it sends none. */
export function available(overlay: Overlay, known: readonly string[] | null): boolean {
  return known === null ? !LATER.has(overlay.category) : known.includes(overlay.category)
}

export function availability(known: readonly string[] | null): ReadonlySet<OverlayId> {
  return new Set(OVERLAYS.filter((o) => available(o, known)).map((o) => o.id))
}

/** The engine's names of the wanted overlays it can show. */
export const wantedCategories = (wanted: Choice, known: readonly string[] | null): string[] =>
  OVERLAYS.filter((o) => wanted[o.id] && available(o, known)).map((o) => o.category)

/**
 * What to send: what is there, without `remove` and with `add`. `all` (another program's) stays as
 * it is, since any other list would switch off what nobody here named.
 */
export function nextCategories(
  enabled: readonly string[],
  add: readonly string[],
  remove: readonly string[],
): string[] {
  if (enabled.includes('all')) return ['all']
  const kept = enabled.filter((name) => !remove.includes(name))
  return [...new Set([...kept, ...add])]
}

/**
 * The ticks of the menu: a click still on its way, else what the engine has. Before its first reply,
 * and for what it cannot draw, the person's wish.
 */
export function shownChoice(
  wanted: Choice,
  pending: Partial<Choice>,
  enabled: readonly string[] | null,
  known: readonly string[] | null,
): Choice {
  const shown = { ...wanted }
  if (enabled === null) return { ...shown, ...pending }
  for (const overlay of OVERLAYS) {
    if (!available(overlay, known)) continue
    const on = enabled.includes('all') || enabled.includes(overlay.category)
    shown[overlay.id] = pending[overlay.id] ?? on
  }
  return shown
}

/** Whether only parts of the overlay are on, such as `nav:grid` of `nav`. */
export function partly(overlay: Overlay, enabled: readonly string[] | null): boolean {
  if (enabled === null || enabled.includes('all') || enabled.includes(overlay.category)) return false
  return enabled.some((name) => name.startsWith(`${overlay.category}:`))
}

/**
 * Whether a switched-on overlay has nothing to draw in this scene. `drawn` follows the scene's
 * content, except for paths in an engine without `known`: there a system draws them each tick,
 * so a scene that has not run shows none although it has some.
 */
export function showsNothing(
  overlay: Overlay,
  choice: Choice,
  drawn: readonly string[] | null,
  known: readonly string[] | null,
): boolean {
  if (drawn === null || !choice[overlay.id] || !available(overlay, known)) return false
  if (overlay.category === 'path' && known === null) return false
  return !drawn.includes(overlay.category)
}

/** How many overlays besides the icons are on. */
export function extraCount(choice: Choice, known: readonly string[] | null): number {
  return OVERLAYS.filter((o) => o.id !== 'icons' && choice[o.id] && available(o, known)).length
}
