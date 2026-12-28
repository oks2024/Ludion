// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ensureTrusted, useTrust } from './useTrust';

// The host's list, as `trust.rs` keeps it: recent projects are taken over only while there is none.
const host = vi.hoisted(() => ({
  list: null as Set<string> | null,
  writable: true,
  handedOver: [] as string[][],
  calls: [] as string[],
}));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: async (command: string, args: { dirs: string[]; dir: string }) => {
    host.calls.push(command);
    if (command === 'adopt_recent_projects') {
      host.handedOver.push(args.dirs);
      await new Promise((resolve) => setTimeout(resolve, 5));
      if (host.list !== null || !host.writable) return false;
      host.list = new Set(args.dirs);
      return true;
    }
    return {
      state: host.list?.has(args.dir) ? 'trusted' : 'unknown',
      path: args.dir,
      files: [],
      seen: '',
      problem: null,
      notice: null,
      shownBefore: false,
    };
  },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const RECENT = 'C:/games/theirs';
const choose = async () => 'no';
const notify = () => {};

/** One run of the editor's window, and what asking for the recent project gives in it. */
async function start(): Promise<boolean> {
  function Window() {
    useTrust({ choose, notify, repoRoot: 'C:/engine', stored: STORED });
    return null;
  }
  const root = createRoot(document.createElement('div'));
  act(() => root.render(<Window />));
  let ok = false;
  await act(async () => {
    ok = (await ensureTrusted(RECENT, 'build')).ok;
  });
  act(() => root.unmount());
  return ok;
}
const STORED = [RECENT];

describe('the hand-over of the recent projects', () => {
  beforeEach(() => {
    localStorage.clear();
    Object.assign(host, { list: null, writable: true, handedOver: [], calls: [] });
    vi.restoreAllMocks();
  });

  it('is done once, before the first question', async () => {
    expect(await start()).toBe(true);
    expect(host.calls.indexOf('adopt_recent_projects')).toBeLessThan(host.calls.indexOf('project_trust'));
    await start();
    expect(host.handedOver).toEqual([[RECENT], []]);
  });

  it('is not tried again after the list could not be written', async () => {
    host.writable = false;
    expect(await start()).toBe(false);
    host.writable = true;
    expect(await start()).toBe(false);
  });

  it('does not give the answers back after the list is deleted', async () => {
    await start();
    host.list = null;
    expect(await start()).toBe(false);
  });

  it('hands nothing over when the window cannot remember that it did', async () => {
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new Error('full');
    });
    expect(await start()).toBe(false);
    expect(host.handedOver).toEqual([[]]);
  });
});
