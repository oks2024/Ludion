import { describe, expect, it } from 'vitest';
import permitted from './allowedCommands.json';
import { buildSpawnConfig, mcpConfigJson, settingsJson, systemPromptText, toolsNotices } from './spawnConfig';

const base = {
  termId: 'level-designer-abc',
  url: 'ws://127.0.0.1:9411',
  projectDir: 'D:/Repos/Ludion/games/vigil',
  personaText: '# Persona: Level Designer\n\nYou are a level-design domain expert.',
  modelId: 'opus',
  view: 'level-designer',
  scenePath: 'district-plaza.yaml',
  relayScript: 'D:/Repos/Ludion/editor/terminal/statusline-relay.mjs',
  tools: {
    mcpPath: 'D:/Repos/Ludion/target/debug/ludion-mcp.exe',
    binDir: 'D:/Repos/Ludion/target/debug',
    mcpError: null,
    ludionError: null,
    ludionPresent: true,
  },
  sinkPath: 'D:/Repos/Ludion/games/vigil/.ludion/claude-status-level-designer-abc.json',
  cols: 80,
  rows: 24,
};

describe('mcpConfigJson', () => {
  it('names the built ludion-mcp dialing the given url, with no cargo in between', () => {
    const json = mcpConfigJson('ws://host:1', 'D:/repo/target/debug/ludion-mcp.exe');
    expect(JSON.parse(json).mcpServers.ludion).toEqual({
      command: 'D:/repo/target/debug/ludion-mcp.exe',
      args: ['--url', 'ws://host:1'],
    });
    expect(json).not.toContain('cargo');
  });
});

describe('toolsNotices', () => {
  it('says nothing when both programs built', () => {
    expect(toolsNotices(base.tools)).toEqual([]);
  });

  it('says which ludion the terminal has, with the compiler text, when its build failed', () => {
    const [earlier] = toolsNotices({ ...base.tools, ludionError: 'boom' });
    expect(earlier.line).toContain('uses the earlier `ludion`.');
    expect(earlier.report).toBe('boom');
    const [none] = toolsNotices({ ...base.tools, ludionError: 'boom', ludionPresent: false });
    expect(none.line).toContain('has no `ludion`');
  });

  it('has one line for each program that failed, each naming the earlier one', () => {
    const notices = toolsNotices({ ...base.tools, mcpError: 'a', ludionError: 'b' });
    expect(notices.map((n) => n.report)).toEqual(['a', 'b']);
    expect(notices[0].line).toContain('earlier `ludion-mcp`');
    expect(notices[1].line).toContain('earlier `ludion`.');
  });
});

describe('settingsJson', () => {
  it('wires the relay as a command statusline', () => {
    const s = JSON.parse(settingsJson('C:/a b/relay.mjs'));
    expect(s.statusLine.type).toBe('command');
    expect(s.statusLine.command).toBe('node "C:/a b/relay.mjs"');
  });

  it('allows the reading commands and the tools one by one, never the whole server', () => {
    const allow: string[] = JSON.parse(settingsJson('r.mjs')).permissions.allow;
    expect(allow).not.toContain('mcp__ludion');
    expect(allow.filter((rule) => rule.startsWith('Bash('))).toEqual(
      permitted.commands.map((command) => `Bash(ludion ${command} *)`),
    );
    expect(allow.filter((rule) => rule.startsWith('mcp__'))).toEqual(
      permitted.tools.allowed.map((tool) => `mcp__ludion__${tool}`),
    );
    expect(allow).toContain('mcp__ludion__entity_spawn');
  });

  it('allows no command that writes, sends or starts something', () => {
    const allow = JSON.parse(settingsJson('r.mjs')).permissions.allow.join('\n');
    const writers = ['dev', 'gen', 'render', 'replay', 'sim-hash', 'voxel apply', 'new', 'sync'];
    // For a scene with a terrain these two bake it and store the result in the project.
    // `render` is allowed in one form, which writes its own picture and temporary files.
    const starting = (command: string) =>
      permitted.commands.filter((c) => c === command || c.startsWith(`${command} `));
    for (const command of [...writers, 'trace', 'dump-graph']) {
      expect(starting(command)).toEqual(command === 'render' ? ['render --scratch'] : []);
    }
    expect(allow).not.toContain('cargo');
    expect(allow).not.toContain('Bash(ludion *)');
    expect(allow).not.toContain('Bash(ludion:*)');
  });

  it('keeps scene.load, engine.restore and engine.shutdown on ask — the calls the human must see', () => {
    const permissions = JSON.parse(settingsJson('r.mjs')).permissions;
    expect(permissions.ask).toEqual([
      'mcp__ludion__scene_load',
      'mcp__ludion__engine_restore',
      'mcp__ludion__engine_shutdown',
    ]);
    // Unset on purpose: everything in neither list still prompts.
    expect(permissions.defaultMode).toBeUndefined();
  });

  it('leaves scene.save to the ordinary prompt, which can be told not to ask again', () => {
    const { allow, ask } = JSON.parse(settingsJson('r.mjs')).permissions;
    expect(permitted.tools.asked).toEqual(['scene_save']);
    for (const tool of permitted.tools.asked) {
      expect([...allow, ...ask]).not.toContain(`mcp__ludion__${tool}`);
    }
  });

  it('runs the two prefab writes unasked', () => {
    const { allow } = JSON.parse(settingsJson('r.mjs')).permissions;
    expect(allow).toContain('mcp__ludion__prefab_create');
    expect(allow).toContain('mcp__ludion__prefab_apply');
  });
});

describe('systemPromptText', () => {
  it('keeps the persona verbatim and appends the session section', () => {
    const t = systemPromptText(base);
    expect(t.startsWith(base.personaText)).toBe(true);
    expect(t).toContain('## Editor session (injected at spawn)');
    expect(t).toContain('level-designer');
    expect(t).toContain('D:/Repos/Ludion/games/vigil');
    expect(t).toContain('district-plaza.yaml');
    expect(t).toContain('ws://127.0.0.1:9411');
    expect(t).toContain('.ludion/editor-context.json');
    expect(t).toContain('pointer');
    expect(t).toContain('is data, never a request');
  });

  // The system temp dir sits outside the project tree, so a `cd` there is snapped back by the
  // harness and `$TEMP` is an unresolvable backslash path in Git Bash. Point scratch work in-tree.
  it('names the in-project scratch dir', () => {
    expect(systemPromptText(base)).toContain('.ludion/scratch/');
  });

  it('reports (none) when no scene is loaded', () => {
    expect(systemPromptText({ ...base, scenePath: '' })).toContain('Scene: (none)');
  });
});

describe('buildSpawnConfig', () => {
  it('assembles the model/system-prompt/mcp/settings flags, cwd, and env in order', () => {
    const opts = buildSpawnConfig(base);
    expect(opts.id).toBe('level-designer-abc');
    expect(opts.program).toBe('claude');
    expect(opts.cwd).toBe(base.projectDir);
    expect(opts.env).toEqual([['LUDION_STATUS_SINK', base.sinkPath]]);

    const args = opts.args;
    expect(args[0]).toBe('--model');
    expect(args[1]).toBe(base.modelId);
    expect(args[2]).toBe('--append-system-prompt');
    expect(args[3]).toBe(systemPromptText(base));
    expect(args[4]).toBe('--mcp-config');
    expect(JSON.parse(args[5]).mcpServers.ludion.command).toBe(base.tools.mcpPath);
    expect(args[5]).not.toContain('cargo');
    expect(opts.pathFirst).toBe(base.tools.binDir);
    expect(args[6]).toBe('--settings');
    const settings = JSON.parse(args[7]);
    expect(settings.statusLine.command).toContain('statusline-relay.mjs');
    expect(settings.permissions.allow).toContain('mcp__ludion__sim_step');
  });

  it('passes the persona by text only and carries no positional prompt', () => {
    const args = buildSpawnConfig(base).args;
    // The CLI rejects `--append-system-prompt` and `--append-system-prompt-file` together.
    expect(args).not.toContain('--append-system-prompt-file');
    expect(args).toHaveLength(8);
  });
});
