// Adding a palette piece as the designer means it: in front of the view being looked through, and for a
// camera without stopping the picture. Transport-free like `entity-ops.ts`.

import type { ContextCamera } from '../terminal/context';
import { parseEntityBounds } from '../viewer/picking';
import { spawnArchetype, type EntityOpResult } from './entity-ops';
import { OVERRIDE_FALLBACK_FOV_Y_DEG, readSceneCamera, sceneCameraQuery } from './gizmo/scene';
import { componentsFor, sceneCameras, spawnCommand, type Archetype } from './palette';
import { placeComponents, type Box, type ViewPose } from './spawn-place';
import type { CallFn } from './undo';

/** The camera in force: the designer's own view while it is showing, else the scene's main camera. */
function viewPose(query: unknown, showing: ContextCamera | null): ViewPose | null {
  const scene = readSceneCamera(query);
  if (showing?.mode !== 'view' || showing.pose === null) {
    return scene;
  }
  // The free view is always a perspective one, as `viewOverrideKit` draws it.
  const projection = scene?.camera.projection;
  const fovYDeg = projection?.kind === 'perspective' ? projection.fovYDeg : OVERRIDE_FALLBACK_FOV_Y_DEG;
  return {
    transform: { translation: showing.pose.translation, rotation: showing.pose.rotation, scale: [1, 1, 1] },
    camera: { projection: { kind: 'perspective', fovYDeg }, near: scene?.camera.near ?? 0.1, far: scene?.camera.far ?? 1000 },
  };
}

/** The boxes a new object can be set on; none when the engine cannot say. */
async function boxes(call: CallFn, showing: ContextCamera | null): Promise<Box[]> {
  try {
    const camera = showing?.mode === 'view' ? 'view' : 'scene';
    const body = await call({ method: 'render.bounds', params: { camera } });
    return (parseEntityBounds(body) ?? []).map((b) => b.worldAabb);
  } catch {
    return [];
  }
}

export async function addPiece(archetype: Archetype, showing: ContextCamera | null, call: CallFn): Promise<EntityOpResult> {
  try {
    const query = await call({ method: 'query.entities', params: sceneCameraQuery() });
    const found = (query as unknown as { entities?: { components?: Record<string, unknown> }[] }).entities ?? [];
    const components = componentsFor(archetype, sceneCameras(found.map((e) => e.components ?? {})));
    const placed = placeComponents(archetype.id, components, viewPose(query, showing), await boxes(call, showing));
    return await spawnArchetype(spawnCommand(archetype, placed), call);
  } catch (error) {
    return { records: [], error };
  }
}
