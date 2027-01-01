// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { TerminalDrawer } from './TerminalDrawer';
import { AGENT_DECLINED, NOT_TRUSTED } from '../shell/trust';
import { dropRefusals, updateDrawerView } from './drawerState';

const host = vi.hoisted(() => ({
  ensureTrusted: vi.fn(),
  engineTools: vi.fn(),
  spawnSession: vi.fn(),
  disposeSession: vi.fn(),
  /** Labels of further tabs, after the one of `tab`. */
  more: [] as string[],
}));

vi.mock('../shell/tauri', () => ({ isTauri: () => true }));
vi.mock('../shell/useTrust', () => ({ ensureTrusted: host.ensureTrusted }));
vi.mock('./pty', () => ({
  editorPaths: async () => ({ repoRoot: 'C:/engine', personasDir: 'C:/engine/p', relayScript: 'C:/engine/r.mjs' }),
  engineTools: host.engineTools,
  readEditorFile: async () => 'persona',
  writeEditorFile: async () => ({ mtimeMs: 1 }),
}));
// One tab unless a test adds some, of another project than the current one.
const tab = vi.hoisted(() => ({
  id: 'term-1',
  modelId: 'sonnet',
  label: 'Sonnet · 1',
  projectDir: 'C:/theirs',
  projectName: 'theirs',
  toolsNotices: [],
  exited: true,
  exitCode: 0,
  status: null,
  cache: {},
}));
vi.mock('./sessions', () => ({
  listSessions: () =>
    [tab, ...host.more.map((label) => ({ ...tab, id: label, label }))].map((of) => ({
      ...of,
      host: document.createElement('div'),
    })),
  spawnSession: host.spawnSession,
  fitSession: () => {},
  disposeSession: host.disposeSession,
  nextTermId: () => 'term-2',
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const settle = () => act(() => new Promise<void>((resolve) => setTimeout(resolve, 10)));

const mounted: (() => void)[] = [];

// Here, so that a test that fails leaves no drawer behind to draw after the environment is gone.
afterEach(() => {
  for (const unmount of mounted.splice(0)) unmount();
});

/** The drawer with `C:/mine` open, and `open` to switch the project under it. */
async function drawer() {
  const element = document.createElement('div');
  document.body.append(element);
  const root = createRoot(element);
  mounted.push(() => {
    act(() => root.unmount());
    element.remove();
  });
  const open = async (projectDir: string): Promise<void> => {
    act(() =>
      root.render(
        <TerminalDrawer
          url="ws://x"
          viewId="level-designer"
          scenePath=""
          projectDir={projectDir}
          projectName={projectDir}
          onOpenProjectSwitcher={() => {}}
        />,
      ),
    );
    await settle();
  };
  await open('C:/mine');
  return { element, open };
}

async function clickRestart(element: HTMLElement): Promise<void> {
  const button = element.querySelector<HTMLButtonElement>('.term-restart');
  act(() => button!.click());
  await settle();
}

async function restart(): Promise<HTMLElement> {
  const { element } = await drawer();
  await clickRestart(element);
  return element;
}

describe('a restart of a tab', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    updateDrawerView('level-designer', { building: false, error: null });
    host.engineTools.mockResolvedValue({ mcpPath: 'm', binDir: 'b', ludionPresent: true });
    host.spawnSession.mockResolvedValue({});
  });

  it('asks about the folder of that tab, and builds nothing after a no', async () => {
    host.ensureTrusted.mockResolvedValue({ ok: false, why: 'not accepted' });
    const element = await restart();
    expect(host.ensureTrusted.mock.calls[0]).toEqual(['C:/theirs', 'agent', undefined]);
    expect(host.engineTools).not.toHaveBeenCalled();
    expect(host.spawnSession).not.toHaveBeenCalled();
    expect(element.textContent).toContain('not accepted');
  });

  it('says why when its project cannot be checked', async () => {
    host.ensureTrusted.mockRejectedValue('`C:/theirs`: not found');
    const element = await restart();
    expect(element.textContent).toContain('`C:/theirs`: not found');
    expect(host.spawnSession).not.toHaveBeenCalled();
  });

  it('asks again when the host finds the files changed during the build', async () => {
    host.ensureTrusted.mockResolvedValue({ ok: true });
    host.spawnSession.mockRejectedValueOnce('`C:/theirs` is not trusted to run an agent').mockResolvedValue({});
    await restart();
    expect(host.ensureTrusted).toHaveBeenCalledTimes(2);
    expect(host.spawnSession).toHaveBeenCalledTimes(2);
  });

  it('keeps a refusal to the project that was open', async () => {
    host.ensureTrusted.mockResolvedValue({ ok: false, why: 'not accepted' });
    const { element, open } = await drawer();
    await clickRestart(element);
    await open('C:/other');
    expect(element.textContent).not.toContain('not accepted');
    await open('C:/mine');
    expect(element.textContent).toContain('not accepted');
  });

  it('does not show a build that fails after a switch in the other project', async () => {
    host.ensureTrusted.mockResolvedValue({ ok: true });
    let fail: (error: unknown) => void = () => {};
    host.engineTools.mockReturnValue(new Promise((_, reject) => (fail = reject)));
    const { element, open } = await drawer();
    await clickRestart(element);
    await open('C:/other');
    await act(async () => fail(new Error('it does not compile')));
    await settle();
    expect(element.textContent).not.toContain('it does not compile');
    await open('C:/mine');
    expect(element.textContent).toContain('it does not compile');
  });

  it('drops a refusal once the folder is trusted elsewhere', async () => {
    host.ensureTrusted.mockResolvedValue({ ok: false, why: NOT_TRUSTED });
    const element = await restart();
    expect(element.textContent).toContain(NOT_TRUSTED);
    act(() => dropRefusals('C:/theirs'));
    expect(element.textContent).not.toContain(NOT_TRUSTED);
  });

  it('keeps refused agent settings on screen after a yes to building', async () => {
    host.ensureTrusted.mockResolvedValue({ ok: false, why: AGENT_DECLINED });
    const element = await restart();
    act(() => dropRefusals('C:/theirs'));
    expect(element.textContent).toContain(AGENT_DECLINED);
  });
});

describe('the close mark of a tab', () => {
  it('is a button of its own beside the tab, and closes without selecting it', async () => {
    host.more = ['Sonnet · 2'];
    const { element } = await drawer();
    const close = element.querySelector<HTMLButtonElement>('button[aria-label="Close terminal Sonnet · 1"]')!;
    expect(close).not.toBeNull();
    expect(close.parentElement!.closest('button')).toBeNull();
    expect(element.querySelector('button button, button [role="button"]')).toBeNull();
    act(() => close.focus());
    expect(document.activeElement).toBe(close);
    const active = () => element.querySelector('.term-tab.active .tt-name')!.textContent;
    act(() => element.querySelectorAll<HTMLButtonElement>('button.term-tab')[1]!.click());
    expect(active()).toBe('Sonnet · 2');
    act(() => close.click());
    expect(host.disposeSession).toHaveBeenCalledWith('term-1');
    expect(active()).toBe('Sonnet · 2');
    host.more = [];
  });
});
