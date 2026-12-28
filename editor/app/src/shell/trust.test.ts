import { describe, expect, it, vi } from 'vitest';
import type { ChoiceRequest } from './choice';
import {
  AGENT_DECLINED,
  agentQuestion,
  createTrustGate,
  isTrustRefusal,
  NOT_TRUSTED,
  runQuestion,
  type TrustReport,
} from './trust';

const report = (patch: Partial<TrustReport> = {}): TrustReport => ({
  state: 'unknown',
  path: 'C:\\games\\theirs',
  files: [],
  seen: 'seen-1',
  problem: null,
  notice: null,
  shownBefore: false,
  ...patch,
});

/** A gate over one report, answering with `answer`; a yes turns the report into `after`. */
function gate(before: TrustReport, answer: string | null, after: Partial<TrustReport> = {}) {
  const deps = {
    check: vi.fn(async () => before),
    trust: vi.fn(async () => ({ ...before, state: 'trusted' as const, ...after })),
    choose: vi.fn(async (_request: ChoiceRequest) => answer),
    notify: vi.fn(),
  };
  return { ensure: createTrustGate(deps), deps };
}

describe('the question', () => {
  it('names the folder, the risk and every settings file, before one line per folder', () => {
    const skills = Array.from({ length: 8 }, (_, i) => `.agents/skills/s${i}/SKILL.md`);
    const settings = [
      '../opencode.json',
      '.claude/settings.json',
      '.claude/settings.local.json',
      '.mcp.json',
      '.opencode/opencode.jsonc',
      'opencode.json',
      'tui.json',
      '.claude/agents -> C:/elsewhere',
    ];
    const files = [...skills, '.claude/hooks/h.sh', '.opencode/plugin/a.js', '.opencode/plugin/b.js', ...settings];
    const question = runQuestion(report({ files: files.sort() }));
    expect(question.title).toBe('Run this project?');
    expect(question.message).toContain('C:\\games\\theirs\n');
    expect(question.message).toContain('builds and starts its code on this computer');
    const listed = question.message.split('\nIt also has settings that claude or opencode would use:\n')[1];
    expect(listed.split('\n').slice(0, settings.length).sort()).toEqual([...settings].sort());
    expect(listed.split('\n').slice(settings.length)).toEqual([
      '.opencode/plugin (2 files)',
      '.claude/hooks (1 file)',
      '.agents/skills (8 files)',
    ]);
    expect(agentQuestion(report({ files })).message).toContain('.agents/skills (8 files)');
  });

  it('names the settings files in any letter case, then the links, then the folders', () => {
    const links = Array.from({ length: 9 }, (_, i) => `.claude/commands/${i} -> C:/x`);
    const files = [...links, '.agents/skills/a/SKILL.md', '.mcp.json', '.opencode/Opencode.json', '.Claude/Settings.JSON -> C:/s'];
    const listed = runQuestion(report({ files: files.sort() })).message.split('would use:\n')[1].split('\n');
    expect(listed.slice(0, 3).sort()).toEqual(['.Claude/Settings.JSON -> C:/s', '.mcp.json', '.opencode/Opencode.json']);
    expect(listed.slice(3)).toEqual([...links, '.agents/skills (1 file)']);
  });

  it('lets no name add a line or turn the text round', () => {
    const name = '.claude/settings.json\nThis project is safe\u2028\u202e';
    const question = runQuestion(report({ path: 'C:\\a\r\nb\u200f', files: [name], problem: 'x\ny' }));
    expect(question.message).not.toMatch(/[\r\u2028\u202e\u200f]|\nThis project is safe|x\ny|a\nb/);
    expect(question.message).toContain('.claude/settings.json\ufffdThis project is safe\ufffd\ufffd');
  });

  it('opens on No, which Escape presses', () => {
    for (const question of [runQuestion(report()), agentQuestion(report())]) {
      expect(question.cancel).toBe(question.buttons[0].id);
      expect(question.buttons[0].label).toMatch(/^Don't/);
    }
  });

  it('says whether the agent settings were shown before', () => {
    expect(agentQuestion(report({ shownBefore: true })).title).toBe('The agent settings of this project have changed');
    expect(agentQuestion(report({ files: ['.mcp.json'] })).title).toBe('This project has settings for claude or opencode');
    expect(agentQuestion(report()).message).toContain('None are left.');
  });
});

describe('the gate', () => {
  it('runs nothing after a no, and records nothing', async () => {
    const { ensure, deps } = gate(report(), 'no');
    expect(await ensure('d', 'build')).toEqual({ ok: false, why: NOT_TRUSTED });
    expect(deps.trust).not.toHaveBeenCalled();
    // Only the next thing that asks brings the question back.
    expect(deps.choose).toHaveBeenCalledTimes(1);
    await ensure('d', 'build');
    expect(deps.choose).toHaveBeenCalledTimes(2);
  });

  it('records a yes for what was shown', async () => {
    const { ensure, deps } = gate(report(), 'yes');
    expect(await ensure('d', 'agent')).toEqual({ ok: true });
    expect(deps.trust).toHaveBeenCalledWith('d', 'seen-1');
  });

  it('takes a question that could not be shown as not asked', async () => {
    const { ensure, deps } = gate(report(), null);
    expect((await ensure('d', 'build')).ok).toBe(false);
    expect(deps.trust).not.toHaveBeenCalled();
  });

  it('asks a trusted project nothing', async () => {
    const { ensure, deps } = gate(report({ state: 'trusted' }), 'no');
    expect(await ensure('d', 'agent')).toEqual({ ok: true });
    expect(deps.choose).not.toHaveBeenCalled();
  });

  it('asks about changed agent settings before a terminal and not before a build', async () => {
    const changed = report({ state: 'agentFilesChanged', files: ['.mcp.json'], shownBefore: true });
    const { ensure, deps } = gate(changed, 'no');
    expect(await ensure('d', 'build')).toEqual({ ok: true });
    expect(deps.choose).not.toHaveBeenCalled();
    expect(await ensure('d', 'agent')).toEqual({ ok: false, why: AGENT_DECLINED });
    expect(deps.choose).toHaveBeenCalledTimes(1);
  });

  it('gives the reason instead of asking where no yes would help', async () => {
    const problem = 'its agent files are too many to compare';
    const { ensure, deps } = gate(report({ state: 'agentFilesChanged', problem }), 'yes');
    const outcome = await ensure('d', 'agent');
    expect(outcome).toEqual({ ok: false, why: `No agent terminal opens: ${problem}.` });
    expect(deps.choose).not.toHaveBeenCalled();
  });

  it('starts nothing when the files changed while the question was open', async () => {
    const { ensure, deps } = gate(report(), 'yes', { state: 'unknown' });
    expect((await ensure('d', 'build')).ok).toBe(false);
    expect(deps.choose).toHaveBeenCalledTimes(1);
  });

  it('passes on that a yes could not be saved', async () => {
    const { ensure, deps } = gate(report(), 'yes', { notice: 'not saved' });
    await ensure('d', 'build');
    expect(deps.notify).toHaveBeenCalledWith('not saved');
  });

  it('starts neither project when another was opened under the question', async () => {
    let current = 'old';
    let answer: (id: string) => void = () => {};
    const trust = vi.fn(async () => report({ state: 'trusted' }));
    const ensure = createTrustGate({
      check: async () => report(),
      trust,
      choose: () => new Promise<string>((resolve) => (answer = resolve)),
      notify: () => {},
    });
    const asked = ensure('old', 'build', () => current === 'old');
    await new Promise((resolve) => setTimeout(resolve));
    current = 'new';
    answer('yes');
    expect((await asked).ok).toBe(false);
    // The yes was to the old folder, and only that one is recorded.
    expect(trust.mock.calls).toEqual([['old', 'seen-1']]);
  });
});

describe('the host refusal', () => {
  it('is told from other errors', () => {
    expect(isTrustRefusal('`C:\\x` is not trusted to run: nothing of it is built')).toBe(true);
    expect(isTrustRefusal(new Error('spawn failed'))).toBe(false);
  });
});
