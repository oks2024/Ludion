import type { ResponseBody } from '@ludion/protocol';
import { describe, expect, it } from 'vitest';
import { type CallFn, UndoHistory, executeUndo } from './undo';
import { runUndoStep } from './undoStep';

const entity = { index: 1, generation: 0 };

function group(): UndoHistory {
  const h = new UndoHistory();
  h.setEntityRefs(new Map());
  h.pushGroup(['A', 'B'].map((component) => ({ kind: 'set' as const, entity, component, before: {}, after: {} })));
  return h;
}

/** Fails the `nth` command. */
function failing(nth: number): CallFn {
  let sent = 0;
  return async () => {
    if (++sent === nth) throw new Error('boom');
    return { kind: 'ack' } as ResponseBody;
  };
}

describe('runUndoStep', () => {
  it('counts a failed group whose first command landed as an edit', async () => {
    const report = await runUndoStep(group(), executeUndo, failing(2));
    expect(report).toMatchObject({ edited: true, diagnostic: { message: 'boom' } });
  });

  it('does not count a failed group where nothing landed', async () => {
    const report = await runUndoStep(group(), executeUndo, failing(1));
    expect(report).toMatchObject({ edited: false, diagnostic: { message: 'boom' } });
  });

  it('hands back the remaps of a step that failed after a respawn', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(new Map());
    h.pushGroup([
      { kind: 'destroy', entity, components: {} },
      { kind: 'destroy', entity: { index: 2, generation: 0 }, components: {} },
    ]);
    let spawns = 0;
    const call: CallFn = async () => {
      if (++spawns === 2) throw new Error('boom');
      return { kind: 'spawned', entity: { index: 2, generation: 1 } } as ResponseBody;
    };
    const report = await runUndoStep(h, executeUndo, call);
    expect(report.edited).toBe(true);
    expect(report.remaps).toEqual([{ from: { index: 2, generation: 0 }, to: { index: 2, generation: 1 } }]);
  });

  it('reports nothing on an empty stack', async () => {
    const h = new UndoHistory();
    h.setEntityRefs(new Map());
    expect(await runUndoStep(h, executeUndo, failing(1))).toMatchObject({ stepped: false, edited: false });
  });
});
