// "Add ...": one command for each thing the Add menu makes.

import { sceneControls } from '../frame/sceneControls.ts'
import { editRefusal, runObjectOp } from '../objects/objectOps.ts'
import { RECIPES, type Recipe } from '../objects/recipes.ts'
import { windowServices } from '../windowServices.ts'
import type { AssetRef } from '../assets.ts'
import type { EditorCommand } from './contract.ts'

const NOWHERE = [0, 0, 0] as const

/** The first sound a Sound can loop: the engine reads WAV files only. */
async function firstSound(): Promise<string | undefined> {
  const assets = await windowServices().listAssets()
  return assets.find((a) => a.kind === 'sound' && a.path?.toLowerCase().endsWith('.wav'))?.path
}

async function add(recipe: Recipe): Promise<void> {
  let sound: string | undefined
  if (recipe.id === 'sound') {
    sound = await firstSound()
    if (sound === undefined) {
      throw new Error('This project has no sound to play. Add a WAV file to it, then add a Sound.')
    }
  }
  const at = (await sceneControls()?.pointInFront()) ?? null
  await runObjectOp((ops) => ops.add(recipe.id, at, sound))
}

export async function addPrefab(asset: AssetRef): Promise<void> {
  const at = (await sceneControls()?.pointInFront()) ?? [...NOWHERE]
  await runObjectOp((ops) => ops.addPrefab(asset.path!, at))
}

export const CREATE_COMMANDS: readonly EditorCommand[] = RECIPES.map((recipe) => ({
  id: `create.${recipe.id}`,
  title: `Add ${recipe.label.toLowerCase()}`,
  group: 'Create',
  icon: recipe.icon,
  when: (s) => editRefusal(s) === null,
  reason: (s) => editRefusal(s) ?? '',
  run: () => add(recipe),
}))
