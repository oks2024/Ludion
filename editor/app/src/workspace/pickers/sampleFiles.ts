// A small project for the fake asset source.
import type { AssetRef } from '../assets.ts'

const asset = (name: string, kind: string, file: string): AssetRef => ({ name, kind, file, path: file })

export const SAMPLE_ASSETS: readonly AssetRef[] = [
  asset('courtyard', 'scene', 'scenes/courtyard.yaml'),
  asset('gatehouse', 'scene', 'scenes/gatehouse.yaml'),
  asset('guard', 'character', 'characters/guard.character.yaml'),
  asset('anvil', 'voxel', 'voxels/anvil.voxel.yaml'),
  asset('tree', 'voxel', 'voxels/tree.voxel.yaml'),
  asset('lantern', 'voxel', 'voxels/lantern.voxel.yaml'),
  asset('hammer', 'voxel', 'voxels/hammer.voxel.yaml'),
  asset('ship', 'sprite', 'sprites/ship.sprite.yaml'),
  asset('explosion', 'sprite', 'sprites/explosion.sprite.yaml'),
  asset('embers', 'pattern', 'effects/embers.pattern.yaml'),
  asset('smoke', 'pattern', 'effects/smoke.pattern.yaml'),
  asset('market-stall', 'prefab', 'prefabs/market-stall.prefab.yaml'),
  asset('forge-loop', 'sound', 'sounds/forge-loop.ogg'),
  asset('footstep', 'sound', 'sounds/footstep.wav'),
  asset('yard-loop', 'patrol', 'paths/yard-loop.path.yaml'),
  asset('brick-wall', 'texture', 'textures/brick-wall.texture.yaml'),
]
