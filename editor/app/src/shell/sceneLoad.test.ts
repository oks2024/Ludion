import { describe, expect, it } from 'vitest';
import { loadScene, type SceneLoadDeps } from './sceneLoad';

function rig(over: Partial<SceneLoadDeps> = {}) {
  const sent: string[] = [];
  const failures: unknown[] = [];
  const state = { mode: 'edit' as 'play' | 'edit' };
  const send = (what: string) => async () => {
    sent.push(what);
  };
  const deps: SceneLoadDeps = {
    load: send('load'),
    mode: () => state.mode,
    pause: send('pause'),
    resume: send('resume'),
    pauseFailed: (error) => failures.push(error),
    ...over,
  };
  return { deps, sent, failures, state, send };
}

describe('loadScene', () => {
  it('pauses again after a load in Edit mode', async () => {
    const { deps, sent } = rig();
    await loadScene(deps);
    expect(sent).toEqual(['load', 'pause']);
  });

  it('leaves a game in Play mode running', async () => {
    const { deps, sent, state } = rig();
    state.mode = 'play';
    await loadScene(deps);
    expect(sent).toEqual(['load']);
  });

  it('sends nothing after a refused load', async () => {
    const { deps, sent } = rig({ load: () => Promise.reject(new Error('L3040')) });
    await expect(loadScene(deps)).rejects.toThrow('L3040');
    expect(sent).toEqual([]);
  });

  it('reports a pause that fails instead of throwing', async () => {
    const { deps, failures } = rig({ pause: () => Promise.reject(new Error('gone')) });
    await loadScene(deps);
    expect(failures).toHaveLength(1);
  });

  it('goes by the mode at the reply, not at the send', async () => {
    for (const [before, after, expected] of [
      ['edit', 'play', ['load']],
      ['play', 'edit', ['load', 'pause']],
    ] as const) {
      const made = rig();
      made.state.mode = before;
      await loadScene({
        ...made.deps,
        load: async () => {
          await made.send('load')();
          made.state.mode = after;
        },
      });
      expect(made.sent).toEqual(expected);
    }
  });

  it('resumes when Play was pressed while the pause was on its way', async () => {
    const made = rig();
    await loadScene({
      ...made.deps,
      pause: async () => {
        await made.send('pause')();
        made.state.mode = 'play';
      },
    });
    expect(made.sent).toEqual(['load', 'pause', 'resume']);
  });
});
