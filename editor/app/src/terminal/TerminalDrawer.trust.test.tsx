// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { TerminalDrawer } from './TerminalDrawer';

const host = vi.hoisted(() => ({
  ensureTrusted: vi.fn(),
  engineTools: vi.fn(),
  spawnSession: vi.fn(),
}));

vi.mock('../shell/tauri', () => ({ isTauri: () => true }));
vi.mock('../shell/useTrust', () => ({ ensureTrusted: host.ensureTrusted }));
vi.mock('./pty', () => ({
  editorPaths: async () => ({ repoRoot: 'C:/engine', personasDir: 'C:/engine/p', relayScript: 'C:/engine/r.mjs' }),
  engineTools: host.engineTools,
  readEditorFile: async () => 'persona',
  writeEditorFile: async () => ({ mtimeMs: 1 }),
}));
// One tab, of another project than the current one.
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
  listSessions: () => [{ ...tab, host: document.createElement('div') }],
  spawnSession: host.spawnSession,
  fitSession: () => {},
  disposeSession: () => {},
  nextTermId: () => 'term-2',
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const settle = () => act(() => new Promise<void>((resolve) => setTimeout(resolve, 10)));

async function restart(): Promise<HTMLElement> {
  const element = document.createElement('div');
  document.body.append(element);
  const root = createRoot(element);
  act(() =>
    root.render(
      <TerminalDrawer
        url="ws://x"
        viewId="level-designer"
        scenePath=""
        projectDir="C:/mine"
        projectName="mine"
        onOpenProjectSwitcher={() => {}}
      />,
    ),
  );
  await settle();
  const button = element.querySelector<HTMLButtonElement>('.term-restart');
  act(() => button!.click());
  await settle();
  return element;
}

describe('a restart of a tab', () => {
  beforeEach(() => {
    vi.clearAllMocks();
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
});
