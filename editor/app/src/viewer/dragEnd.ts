// What ending a gizmo or marker drag sends, records and commits. A drag ends on a pointer-up, a
// pointer-cancel or the mode leaving Edit; the controllers say whether one is still held.

import type { Command, ResponseBody } from '@ludion/protocol';
import type { Transform } from '../editor/gizmo/camera';
import type { GizmoController } from '../editor/gizmo/controller';
import type { Vec3 } from '../editor/gizmo/vecmath';
import type { MarkerDragController } from '../editor/pointer/markerDrag';
import type { EntityId, UndoEntry } from '../editor/undo';
import { ProtocolClientError } from '../protocol/client';
import { componentSet } from '../protocol/commands';
import { stringifyWire } from '../protocol/wireJson';
import { type DiagnosticView, toDiagnostic } from './diagnostic';

type Call = (command: Command) => Promise<ResponseBody>;

export type EndedDrag =
  | { readonly kind: 'marker'; readonly commit: Vec3 | null }
  | { readonly kind: 'entity'; readonly send?: Transform; readonly world?: Transform; readonly entry?: UndoEntry };

/** Ends the held drag, the marker's or the entity's, or returns null when none is held. */
export function endHeldDrag(gizmo: GizmoController, marker: MarkerDragController): EndedDrag | null {
  if (marker.dragging) return { kind: 'marker', commit: marker.pointerUp() };
  if (!gizmo.dragging) return null;
  const { send, world, entry } = gizmo.pointerUp();
  return { kind: 'entity', send, world, entry };
}

/**
 * Whether a click on the stage is no pick, using up the one note it answers for. `gesture` is set by
 * a press that takes the click for itself (a gizmo grab, a camera gesture), `second` by a press that
 * is ignored because a drag is `held`: its pointer may be lifted only after the drag has ended.
 */
export function swallowClick(held: boolean, gesture: { current: boolean }, second: { current: boolean }): boolean {
  if (held) {
    second.current = false;
    return true;
  }
  const note = gesture.current ? gesture : second;
  const noted = note.current;
  note.current = false;
  return noted;
}

/** What one drag has put into the world: the last value whose write was answered. */
export interface DragWrites {
  landed?: Transform;
  /** The world the drag began in is out of reach: the history was cleared, or the client is another one. */
  readonly over: () => boolean;
}

export function startDragWrites(clearings: () => number, client: () => unknown): DragWrites {
  const at = clearings();
  const began = client();
  return { over: () => clearings() !== at || client() !== began };
}

const LOST = 'The connection was lost at the end of the drag. The last position may or may not have arrived.';

/** Sends a preview of a drag, noting the value once the engine has it. */
export function writePreview(call: Call, entity: EntityId, drag: DragWrites, value: Transform): void {
  if (drag.over()) return;
  void call(componentSet(entity, 'Transform', value)).then(
    () => {
      drag.landed = value;
    },
    // Best effort, like input: the final write reports.
    () => {},
  );
}

/**
 * Sends a drag's final value and records its entry once the write has landed: an undo asked before the
 * write must not take an edit the world does not hold yet. When it fails, the previews that landed
 * are still in the world, so the entry ends at the last of them. A drag that is over sends and
 * records nothing.
 */
export function writeDragEnd(
  call: Call,
  entity: EntityId,
  drag: DragWrites,
  end: { readonly send: Transform; readonly entry?: UndoEntry },
  record: (entry: UndoEntry) => void,
  failed: (diagnostic: DiagnosticView) => void,
): void {
  if (drag.over()) return;
  void call(componentSet(entity, 'Transform', end.send)).then(
    () => {
      if (end.entry !== undefined && !drag.over()) record(end.entry);
    },
    (error: unknown) => {
      const diagnostic = toDiagnostic(error);
      failed(error instanceof ProtocolClientError ? { ...diagnostic, message: LOST } : diagnostic);
      // A drag back to its start has no entry, and what it sends is that start.
      const before = end.entry?.kind === 'set' ? end.entry.before : end.send;
      const after = drag.landed;
      if (drag.over() || after === undefined || stringifyWire(after) === stringifyWire(before)) return;
      record({ kind: 'set', entity, component: 'Transform', before, after });
    },
  );
}
