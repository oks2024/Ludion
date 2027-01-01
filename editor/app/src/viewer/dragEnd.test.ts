import type { Command, ResponseBody } from '@ludion/protocol';
import { describe, expect, it } from 'vitest';
import { gateClient, gateFor } from '../editor/editGate';
import { buildViewProj, worldToScreen, type CameraParams, type Transform, type Viewport } from '../editor/gizmo/camera';
import { GizmoController } from '../editor/gizmo/controller';
import type { SnapSettings } from '../editor/gizmo/drag';
import type { HandleId } from '../editor/gizmo/model';
import { MarkerDragController } from '../editor/pointer/markerDrag';
import { type EntityId, type UndoEntry, UndoHistory, executeUndo } from '../editor/undo';
import { runUndoStep } from '../editor/undoStep';
import { type FullResponse, ProtocolClientError, ProtocolError } from '../protocol/client';
import { endHeldDrag, startDragWrites, writeDragEnd, writePreview, swallowClick } from './dragEnd';

const SIZE: Viewport = { width: 800, height: 600 };
const CAM: Transform = { translation: [0, 0, 0], rotation: [0, 0, 0], scale: [1, 1, 1] };
const PERSP: CameraParams = { projection: { kind: 'perspective', fovYDeg: 60 }, near: 0.1, far: 1000 };
const KIT = buildViewProj(CAM, PERSP, SIZE);
const NO_SNAP: SnapSettings = { translateStep: 0, rotateStepDeg: 0, scaleStep: 0 };
const BASE: Transform = { translation: [0, 0, -10], rotation: [0, 0, 0], scale: [1, 1, 1] };
const ENTITY: EntityId = { index: 5, generation: 1 };
const X_AXIS: HandleId = { kind: 'axis', axis: 'x' };

const px = (world: [number, number, number]) => worldToScreen(world, KIT.viewProj, SIZE)!;

function held(): { gizmo: GizmoController; marker: MarkerDragController } {
  return { gizmo: new GizmoController(), marker: new MarkerDragController() };
}

describe('endHeldDrag', () => {
  it('ends a gizmo drag once: the final value, one entry, then nothing', () => {
    const { gizmo, marker } = held();
    gizmo.pointerDown(X_AXIS, 'translate', BASE, ENTITY, px([0, 0, -10]), KIT, SIZE);
    const moved = gizmo.pointerMove(px([1, 0, -10]), 0, NO_SNAP);

    const end = endHeldDrag(gizmo, marker);
    expect(end).toMatchObject({ kind: 'entity', send: moved.preview, entry: { kind: 'set', before: BASE } });

    expect(endHeldDrag(gizmo, marker)).toBeNull();
    expect(gizmo.pointerMove(px([2, 0, -10]), 1000, NO_SNAP)).toEqual({});
  });

  it('ends a marker drag once, at its last position', () => {
    const { gizmo, marker } = held();
    marker.pointerDown(X_AXIS, [0, 0, -10], px([0, 0, -10]), KIT, SIZE);
    const last = marker.pointerMove(px([1, 0, -10]), NO_SNAP);

    expect(endHeldDrag(gizmo, marker)).toEqual({ kind: 'marker', commit: last });

    expect(endHeldDrag(gizmo, marker)).toBeNull();
    expect(marker.pointerMove(px([2, 0, -10]), NO_SNAP)).toBeNull();
  });
});

/** An engine with one `Transform`, behind a gate. `hold` delays the next read until it is called. */
function engine() {
  let value: unknown = at(2);
  const reads: (() => void)[] = [];
  let holding = false;
  const answer = (body: unknown): FullResponse => ({ body: body as ResponseBody, frame: 0 }) as FullResponse;
  const client = gateClient(
    {
      callFull: async (command: Command): Promise<FullResponse> => {
        if (command.method === 'component.get') {
          if (holding) {
            holding = false;
            await new Promise<void>((resolve) => reads.push(resolve));
          }
          return answer({ kind: 'component_value', value });
        }
        if (command.method === 'component.set') value = (command.params as { value: unknown }).value;
        return answer({ kind: 'ack' });
      },
    },
    () => 0,
    () => {},
  );
  return {
    client,
    call: async (command: Command) => (await client.callFull(command)).body,
    value: () => value,
    holdRead: () => {
      holding = true;
    },
    release: () => reads.shift()?.(),
  };
}

function at(x: number): Transform {
  return { translation: [x, 0, 0], rotation: [0, 0, 0], scale: [1, 1, 1] };
}

function set(before: number, after: number): UndoEntry {
  return { kind: 'set', entity: ENTITY, component: 'Transform', before: at(before), after: at(after) };
}

const tick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

describe('writeDragEnd', () => {
  it('records the entry once the write has landed, behind the undos asked before it', async () => {
    const { client, call, value, holdRead, release } = engine();
    const history = new UndoHistory();
    history.setEntityRefs(new Map());
    history.push(set(0, 1));
    history.push(set(1, 2));
    const undo = () => gateFor(client).step((raw) => runUndoStep(history, executeUndo, raw));

    holdRead();
    const first = undo();
    const second = undo();
    await tick();
    const drag = startDragWrites(() => history.clearings, () => client);
    writeDragEnd(call, ENTITY, drag, { send: at(9), entry: set(2, 9) }, (entry) => history.push(entry), () => {});
    release();
    await first;
    await second;
    await tick();
    expect(value()).toEqual(at(9));

    await undo();
    expect(value()).toEqual(at(2));
  });

  const refused = new ProtocolError({ code: 'L2002', message: 'no such component' } as never);
  const lost = new ProtocolClientError('the socket closed');
  const LOST = 'The connection was lost at the end of the drag. The last position may or may not have arrived.';

  /** A drag from 0 to 9 whose final write fails; `previewed` lands a preview at 5 first. */
  async function failing(error: Error, previewed: boolean, replaced = false) {
    const history = new UndoHistory();
    history.setEntityRefs(new Map());
    const messages: string[] = [];
    const { client, call, value } = engine();
    const drag = startDragWrites(() => history.clearings, () => client);
    if (previewed) writePreview(call, ENTITY, drag, at(5));
    await tick();
    if (replaced) history.clear();
    writeDragEnd(
      () => Promise.reject(error),
      ENTITY,
      drag,
      { send: at(9), entry: set(0, 9) },
      (entry) => history.push(entry),
      (diagnostic) => messages.push(diagnostic.message),
    );
    await tick();
    const undo = async () => {
      await gateFor(client).step((raw) => runUndoStep(history, executeUndo, raw));
      return value();
    };
    return { history, messages, undo };
  }

  it('records what had landed when the final write is refused, so that undo restores the start', async () => {
    const { messages, undo } = await failing(refused, true);
    expect(messages).toEqual(['no such component']);
    expect(await undo()).toEqual(at(0));
  });

  it('records nothing for a refused write with no preview landed', async () => {
    const { history, messages } = await failing(refused, false);
    expect(messages).toEqual(['no such component']);
    expect(history.canUndo).toBe(false);
  });

  it('claims neither way when the connection was lost, and keeps what had landed', async () => {
    const { history, messages } = await failing(lost, true);
    expect(messages).toEqual([LOST]);
    expect(history.popUndo()).toEqual([set(0, 5)]);
  });

  it('records nothing once the scene was replaced', async () => {
    const { history } = await failing(new Error('not sent'), true, true);
    expect(history.canUndo).toBe(false);
  });

  it('records a drag back to its start that could not be sent', async () => {
    const history = new UndoHistory();
    const drag = startDragWrites(() => history.clearings, () => 'client');
    writePreview(async () => ({ kind: 'ack' }) as ResponseBody, ENTITY, drag, at(5));
    await tick();
    writeDragEnd(() => Promise.reject(refused), ENTITY, drag, { send: at(0) }, (entry) => history.push(entry), () => {});
    await tick();
    expect(history.popUndo()).toEqual([set(0, 5)]);
  });
});

describe('a drag that is over', () => {
  const worlds = [
    ['the history was cleared', (history: UndoHistory) => history.clear()],
    ['the client is another one', (_: UndoHistory, reconnect: () => void) => reconnect()],
  ] as const;

  function dragging() {
    const history = new UndoHistory();
    let client = {};
    const sent: Command[] = [];
    const recorded: UndoEntry[] = [];
    const call = async (command: Command) => {
      sent.push(command);
      return { kind: 'ack' } as ResponseBody;
    };
    const drag = startDragWrites(() => history.clearings, () => client);
    const reconnect = () => {
      client = {};
    };
    return { history, reconnect, drag, call, sent, recorded };
  }

  it.each(worlds)('sends no preview once %s', async (_, end) => {
    const { history, reconnect, drag, call, sent } = dragging();
    end(history, reconnect);
    writePreview(call, ENTITY, drag, at(5));
    await tick();
    expect(sent).toEqual([]);
  });

  it.each(worlds)('sends and records no final value once %s', async (_, end) => {
    const { history, reconnect, drag, call, sent, recorded } = dragging();
    end(history, reconnect);
    writeDragEnd(call, ENTITY, drag, { send: at(9), entry: set(0, 9) }, (entry) => recorded.push(entry), () => {});
    await tick();
    expect(sent).toEqual([]);
    expect(recorded).toEqual([]);
  });
});

describe('a click on the stage', () => {
  /** The stage's two notes, with a click as the browser raises it. */
  const stage = () => {
    const gesture = { current: false };
    const second = { current: false };
    return { gesture, second, click: (held = false) => swallowClick(held, gesture, second) };
  };

  it('of a second pointer lifted after the drag ended is no pick', () => {
    const { gesture, second, click } = stage();
    gesture.current = true; // the grab
    second.current = true; // pressed while the drag was held
    expect(click()).toBe(true); // the drag's own click
    expect(click()).toBe(true); // the second pointer's
    expect(click()).toBe(false);
  });

  it('of a second pointer lifted during the drag leaves nothing behind', () => {
    const { gesture, second, click } = stage();
    gesture.current = true;
    second.current = true;
    expect(click(true)).toBe(true);
    expect(click()).toBe(true); // the drag's own
    expect(click()).toBe(false);
  });

  it('is a pick when nothing stands against it', () => {
    expect(stage().click()).toBe(false);
  });
});
