// The things the Add menu makes. Each is a piece of `editor/palette.ts` where there is one.

import { ARCHETYPES, type Archetype } from '../../editor/palette'
import type { IconName } from '../ui/icons.tsx'

export interface Recipe extends Archetype {
  readonly icon: IconName
}

export interface RecipeGroup {
  readonly heading: string
  readonly recipes: readonly Recipe[]
}

const ORIGIN = { translation: [0, 0, 0] }

const OWN: Record<string, Record<string, unknown>> = {
  empty: { Transform: ORIGIN },
  sphere: { Transform: ORIGIN, Mesh: { shape: 'sphere', color: [0.8, 0.8, 0.82, 1] } },
  sound: { Transform: ORIGIN, AudioEmitter: {} },
}

function recipe(id: string, label: string, icon: IconName): Recipe {
  const piece = ARCHETYPES.find((a) => a.id === id)
  const components = piece?.components ?? OWN[id]
  if (components === undefined) throw new Error(`There is no piece "${id}".`)
  // The object is named after what was clicked.
  return { id, label, icon, name: label, components }
}

export const RECIPE_GROUPS: readonly RecipeGroup[] = [
  {
    heading: 'Basic',
    recipes: [
      recipe('empty', 'Empty object', 'box'),
      recipe('mesh', 'Cube', 'cube'),
      recipe('sphere', 'Sphere', 'cube'),
      recipe('sprite', 'Sprite', 'image'),
    ],
  },
  {
    heading: 'Light and view',
    recipes: [
      recipe('light', 'Lamp', 'bulb'),
      recipe('spot', 'Spotlight', 'bulb'),
      recipe('sun', 'Sun', 'sun'),
      recipe('camera', 'Camera view', 'camera'),
    ],
  },
  {
    heading: 'Game',
    recipes: [recipe('particles', 'Effect', 'spark'), recipe('sound', 'Sound', 'sound')],
  },
  {
    heading: 'Interface',
    recipes: [
      recipe('text', 'Text', 'layers'),
      recipe('hud-panel', 'Panel', 'layers'),
      recipe('ui-list', 'List', 'layers'),
    ],
  },
  {
    heading: 'More',
    recipes: [
      recipe('reflection-probe', 'Reflection probe', 'zone'),
      recipe('drop-shadow', 'Drop shadow', 'zone'),
      recipe('decal', 'Decal', 'image'),
    ],
  },
]

export const RECIPES: readonly Recipe[] = RECIPE_GROUPS.flatMap((group) => group.recipes)
