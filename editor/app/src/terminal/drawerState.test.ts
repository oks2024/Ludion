import { describe, expect, it, vi } from 'vitest';
import { AGENT_DECLINED, NOT_TRUSTED } from '../shell/trust';
import { drawerView, dropRefusals, shownError, spawnForView, subscribeDrawer, updateDrawerView } from './drawerState';

const HERE = { openDir: 'C:/mine', folder: 'C:/mine' };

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
    const run = spawnForView('a', HERE, build.spawn);
    // The human is on view `b` by the time the build fails.
    updateDrawerView('b', { activeId: 'b-1', pending: {} });
    build.reject('error: it does not compile');
    await run;
    expect(drawerView('a')).toMatchObject({ building: false, error: { text: 'error: it does not compile', ...HERE } });
    expect(drawerView('b')).toMatchObject({ error: null, activeId: 'b-1', pending: {} });
  });

  it('shows the new tab and closes the chooser in its own view only', async () => {
    updateDrawerView('c', { pending: {} });
    updateDrawerView('d', { pending: {}, activeId: 'd-1' });
    await spawnForView('c', HERE, () => Promise.resolve('c-1'));
    expect(drawerView('c')).toMatchObject({ activeId: 'c-1', pending: null });
    expect(drawerView('d')).toMatchObject({ activeId: 'd-1', pending: {} });
  });

  it('opens one terminal for two quick clicks, and tells whoever is listening', async () => {
    const build = held();
    const listener = vi.fn();
    const stop = subscribeDrawer(listener);
    const first = spawnForView('e', HERE, build.spawn);
    const second = spawnForView('e', HERE, build.spawn);
    expect(drawerView('e').building).toBe(true);
    build.resolve('e-1');
    await Promise.all([first, second]);
    stop();
    expect(build.spawn).toHaveBeenCalledTimes(1);
    expect(listener).toHaveBeenCalledTimes(2);
  });
});

describe('the error of a view', () => {
  it('shows only while the project that was open when it was made is open', () => {
    updateDrawerView('f', { error: { text: 'it failed', openDir: 'C:/mine', folder: 'C:/theirs' } });
    expect(shownError(drawerView('f'), 'C:/mine')).toBe('it failed');
    expect(shownError(drawerView('f'), 'C:/other')).toBeNull();
    expect(shownError(drawerView('f'), 'C:/mine')).toBe('it failed');
  });

  it('is dropped in every view once its folder is trusted, when it was the refusal', () => {
    const refused = { text: NOT_TRUSTED, openDir: 'C:/mine', folder: 'C:/theirs' };
    updateDrawerView('g', { error: refused });
    updateDrawerView('h', { error: { ...refused, openDir: 'C:/theirs' } });
    updateDrawerView('i', { error: { ...refused, folder: 'C:/mine' } });
    updateDrawerView('j', { error: { ...refused, text: AGENT_DECLINED } });
    dropRefusals('C:/theirs');
    expect([drawerView('g').error, drawerView('h').error]).toEqual([null, null]);
    expect(drawerView('i').error).not.toBeNull();
    expect(drawerView('j').error).not.toBeNull();
  });
});
