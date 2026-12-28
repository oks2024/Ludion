import { describe, expect, it, vi } from 'vitest';
import { drawerView, spawnForView, subscribeDrawer, updateDrawerView } from './drawerState';

/** A spawn the test settles by hand, standing for a long build. */
function held() {
  let resolve: (id: string) => void = () => {};
  let reject: (error: unknown) => void = () => {};
  const promise = new Promise<string>((ok, fail) => {
    resolve = ok;
    reject = fail;
  });
  return { spawn: vi.fn(() => promise), resolve, reject };
}

describe('spawnForView', () => {
  it('keeps the outcome for the view that asked, whatever view is on screen', async () => {
    const build = held();
    const run = spawnForView('a', build.spawn);
    // The human is on view `b` by the time the build fails.
    updateDrawerView('b', { activeId: 'b-1', pending: {} });
    build.reject('error: it does not compile');
    await run;
    expect(drawerView('a')).toMatchObject({ building: false, error: 'error: it does not compile' });
    expect(drawerView('b')).toMatchObject({ error: null, activeId: 'b-1', pending: {} });
  });

  it('shows the new tab and closes the chooser in its own view only', async () => {
    updateDrawerView('c', { pending: {} });
    updateDrawerView('d', { pending: {}, activeId: 'd-1' });
    await spawnForView('c', () => Promise.resolve('c-1'));
    expect(drawerView('c')).toMatchObject({ activeId: 'c-1', pending: null });
    expect(drawerView('d')).toMatchObject({ activeId: 'd-1', pending: {} });
  });

  it('opens one terminal for two quick clicks, and tells whoever is listening', async () => {
    const build = held();
    const listener = vi.fn();
    const stop = subscribeDrawer(listener);
    const first = spawnForView('e', build.spawn);
    const second = spawnForView('e', build.spawn);
    expect(drawerView('e').building).toBe(true);
    build.resolve('e-1');
    await Promise.all([first, second]);
    stop();
    expect(build.spawn).toHaveBeenCalledTimes(1);
    expect(listener).toHaveBeenCalledTimes(2);
  });
});
