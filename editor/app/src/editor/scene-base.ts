// The based-scene read for the Level Designer: which entities a scene inherits from its `base:`
// chain (`engine.describe` → `description.scene_base`), so the panels can show them read-only and
// offer to open the layer that authored them.
//
// Transport-free like `hierarchy.ts`: `parseSceneBase` reads a plain `ResponseBody`, the rest takes
// plain data (see scene-base.test.ts).

import type { ResponseBody } from '@ludion/protocol';
import { entityKey } from '../viewer/Inspector';
import type { EntityId } from './undo';

/** A based session's provenance: `inherited` maps an entity's `entityKey` to the index in `layers`
 *  of the file that authored it. Layer paths are content-root-relative (what `scene.load` takes). */
export interface SceneBase {
  readonly scene: string;
  /** The `base:` value as written in the scene. */
  readonly base: string;
  /** The base chain, nearest first. */
  readonly layers: readonly string[];
  readonly inherited: ReadonlyMap<string, number>;
}

/** Reads `engine.describe`'s `scene_base` section, or `null` when absent or unusable. Malformed
 *  entries and out-of-range layer indices are skipped. */
export function parseSceneBase(body: ResponseBody): SceneBase | null {
  const b = body as { kind?: unknown; description?: unknown };
  if (b.kind !== 'engine_description' || typeof b.description !== 'object' || b.description === null) {
    return null;
  }
  const raw = (b.description as { scene_base?: unknown }).scene_base;
  if (typeof raw !== 'object' || raw === null) {
    return null;
  }
  const o = raw as { scene?: unknown; base?: unknown; layers?: unknown; inherited?: unknown };
  if (typeof o.scene !== 'string' || typeof o.base !== 'string' || !Array.isArray(o.layers)) {
    return null;
  }
  const layers = o.layers.filter((l): l is string => typeof l === 'string');
  if (layers.length !== o.layers.length || layers.length === 0) {
    return null;
  }
  const inherited = new Map<string, number>();
  if (Array.isArray(o.inherited)) {
    for (const item of o.inherited) {
      if (typeof item !== 'object' || item === null) {
        continue;
      }
      const { entity, layer } = item as { entity?: unknown; layer?: unknown };
      const e = entity as { index?: unknown; generation?: unknown } | null;
      if (
        typeof e !== 'object' ||
        e === null ||
        typeof e.index !== 'number' ||
        typeof e.generation !== 'number' ||
        typeof layer !== 'number' ||
        !Number.isInteger(layer) ||
        layer < 0 ||
        layer >= layers.length
      ) {
        continue;
      }
      inherited.set(entityKey({ index: e.index, generation: e.generation }), layer);
    }
  }
  return { scene: o.scene, base: o.base, layers, inherited };
}

/** The layer file that authored `entity`, or `null` for an own entity or a scene without a base. */
export function inheritedFrom(sb: SceneBase | null, entity: EntityId | null): string | null {
  if (sb === null || entity === null) {
    return null;
  }
  const layer = sb.inherited.get(entityKey(entity));
  return layer === undefined ? null : (sb.layers[layer] ?? null);
}

/** The file "Open base" loads for `entity`: its own layer, else the direct base. */
export function baseToOpen(sb: SceneBase, entity: EntityId | null): string {
  return inheritedFrom(sb, entity) ?? sb.layers[0]!;
}

/** Whether every entity of `selection` is the scene's own: duplicating or destroying an inherited
 *  one would save a scene that references its base (L1857) or repeats a singleton (L1855). An empty
 *  selection is not actionable. */
export function canEditSelection(sb: SceneBase | null, selection: readonly EntityId[]): boolean {
  return selection.length > 0 && selection.every((e) => inheritedFrom(sb, e) === null);
}
