// Putting a subject on the model stage. A selection can be overtaken while its placement is read, so
// every write is made only while it is still the current one.

import { componentSet } from '../protocol/commands';
import type { ProtocolClient } from '../protocol/client';
import type { ResponseBody } from '@ludion/protocol';
import type { EntityId } from '../editor/undo';

/** The `value` of a `component.get` response, or `null`. `component.set` is a whole-value replace,
 *  so every write has to start from a complete component — one that dropped `color` would silently
 *  retint the subject. */
export function componentValue(body: ResponseBody): Record<string, unknown> | null {
  const b = body as { kind?: unknown; value?: unknown };
  if (b.kind !== 'component_value' || typeof b.value !== 'object' || b.value === null) {
    return null;
  }
  return b.value as Record<string, unknown>;
}

/** Sets the subject's `Mesh`, then stamps `scale` over what its `Transform` holds. */
export async function stageSubject(
  client: Pick<ProtocolClient, 'call'>,
  subject: EntityId,
  mesh: Record<string, unknown>,
  scale: unknown,
  current: () => boolean,
): Promise<void> {
  if (!current()) {
    return;
  }
  await client.call(componentSet(subject, 'Mesh', mesh));
  const transform = await client.call({
    method: 'component.get',
    params: { entity: subject, component: 'Transform' },
  });
  if (!current()) {
    return;
  }
  await client.call(componentSet(subject, 'Transform', { ...(componentValue(transform) ?? {}), scale }));
}
