import { describe, expect, it } from 'vitest';
import {
  buildOpencodeSpawnConfig,
  DEFAULT_LLAMACPP,
  opencodeConfigJson,
  opencodePersonaPath,
  opencodeVersionNotices,
  opencodePersonaText,
  resolveLlamaSettings,
  validateLlamaSettings,
} from './opencode';
import permitted from './allowedCommands.json';
import type { EngineTools } from './pty';
import { mcpConfigJson, systemPromptText } from './spawnConfig';

const llama = {
  baseUrl: 'http://127.0.0.1:8080/v1',
  modelId: 'local-model',
  contextTokens: 131072,
};

const base = {
  termId: 'level-designer-abc',
  url: 'ws://127.0.0.1:9411',
  projectDir: 'D:/Repos/Ludion/games/vigil',
  tools: {
    mcpPath: 'D:/Repos/Ludion/target/debug/ludion-mcp.exe',
    binDir: 'D:/Repos/Ludion/target/debug',
    mcpError: null,
    ludionError: null,
    ludionPresent: true,
  },
  personaPath: 'D:/Repos/Ludion/games/vigil/.ludion/opencode-persona-level-designer.md',
  llama,
  windows: false,
  version: '1.19.6',
  cols: 80,
  rows: 24,
};

describe('opencodeConfigJson', () => {
  it('shapes the llama.cpp provider block, with an explicit context/output limit', () => {
    const parsed = JSON.parse(opencodeConfigJson(base));
    const provider = parsed.provider['llama.cpp'];
    expect(provider.npm).toBe('@ai-sdk/openai-compatible');
    expect(provider.options.baseURL).toBe(llama.baseUrl);
    expect(provider.models[llama.modelId].tool_call).toBe(true);
    expect(provider.models[llama.modelId].limit).toEqual({ context: 131072, output: 16384 });
  });

  it('caps output at 16384 for a large context and halves a small one', () => {
    const large = JSON.parse(opencodeConfigJson({ ...base, llama: { ...llama, contextTokens: 131072 } }));
    expect(large.provider['llama.cpp'].models[llama.modelId].limit.output).toBe(16384);

    const small = JSON.parse(opencodeConfigJson({ ...base, llama: { ...llama, contextTokens: 8192 } }));
    expect(small.provider['llama.cpp'].models[llama.modelId].limit).toEqual({ context: 8192, output: 4096 });
  });

  it('pins both model and small_model to the local provider/model id', () => {
    const parsed = JSON.parse(opencodeConfigJson(base));
    expect(parsed.model).toBe(`llama.cpp/${llama.modelId}`);
    expect(parsed.small_model).toBe(`llama.cpp/${llama.modelId}`);
  });

  it('keeps mcp.ludion.command in lockstep with the claude spawn path', () => {
    // Drift guard: both spawn paths run the same built program, spelled differently (argv array
    // here vs {command, args} for claude's --mcp-config).
    const claudeMcp = JSON.parse(mcpConfigJson(base.url, base.tools.mcpPath)).mcpServers.ludion;
    const expected = [claudeMcp.command, ...claudeMcp.args];
    const parsed = JSON.parse(opencodeConfigJson(base));
    expect(parsed.mcp.ludion.command).toEqual(expected);
    expect(expected.join(' ')).not.toContain('cargo');
  });

  it('sets a generous mcp timeout and carries the persona path as the sole instruction', () => {
    const parsed = JSON.parse(opencodeConfigJson(base));
    expect(parsed.mcp.ludion.timeout).toBe(120000);
    expect(parsed.instructions).toEqual([base.personaPath]);
  });

  it('asks by default and allows no shell command at all', () => {
    const { permission } = JSON.parse(opencodeConfigJson(base));
    expect(permission.edit).toBe('ask');
    expect(permission.webfetch).toBe('ask');
    expect(permission.bash).toEqual({ '*': 'ask' });
  });

  /** The rules for single tools that are not `allow`, in the order written. */
  const restricted = (tools: EngineTools): [string, string][] => {
    const { permission } = JSON.parse(opencodeConfigJson({ ...base, tools }));
    const keys = Object.keys(permission);
    expect(permission['ludion_*']).toBe('allow');
    return keys
      .filter((key) => key.startsWith('ludion_') && key !== 'ludion_*')
      .map((key) => {
        expect(keys.indexOf(key)).toBeGreaterThan(keys.indexOf('ludion_*'));
        return [key.slice('ludion_'.length), permission[key] as string];
      });
  };

  // opencode remembers an "always" for the project, so a rule that must hold is `deny`.
  it('refuses the forced save, and asks for the other tools the claude spawn asks for', () => {
    expect(restricted(base.tools)).toEqual([
      ['scene_load', 'ask'],
      ['engine_restore', 'ask'],
      ['engine_shutdown', 'ask'],
      ['scene_save_force', 'deny'],
    ]);
  });

  it('refuses every save when ludion-mcp is an earlier one, whose scene_save takes force', () => {
    for (const mcpError of ['boom', undefined]) {
      const rules = Object.fromEntries(restricted({ ...base.tools, mcpError } as EngineTools));
      expect(rules.scene_save).toBe('deny');
      expect(rules.scene_save_force).toBe('deny');
      expect(rules.scene_load).toBe('ask');
    }
  });
});

describe('opencodePersonaText', () => {
  const input = {
    personaText: '# Persona',
    view: 'v',
    projectDir: '/p',
    scenePath: '',
    url: 'ws://h:1',
    tools: base.tools,
  };

  it('adds to the shared prompt that the tools come before the shell', () => {
    const text = opencodePersonaText(input);
    expect(text.startsWith(systemPromptText(input))).toBe(true);
    expect(text).toContain('Every shell command asks');
    expect(systemPromptText(input)).not.toContain('Every shell command asks');
  });

  it('says that a forced save is refused, and that the human can save', () => {
    const text = opencodePersonaText(input);
    expect(text).toContain('A forced save is refused');
    expect(text).toContain('save from the editor');
    expect(text).not.toContain('did not build');
  });

  it('says that every save is refused when ludion-mcp did not build', () => {
    for (const mcpError of ['boom', undefined]) {
      const tools = { ...base.tools, mcpError } as EngineTools;
      const text = opencodePersonaText({ ...input, tools });
      expect(text).toContain('Saving a scene is refused in this terminal because `ludion-mcp` did not build');
      expect(text).toContain('open a new terminal');
    }
  });

  it('names only tools that run unasked', () => {
    const named = [...opencodePersonaText(input).matchAll(/`ludion_(\w+)`/g)].map((m) => m[1]);
    expect(named).toEqual(['scene_check', 'render_dump_graph']);
    for (const tool of named) {
      expect(permitted.tools.allowed).toContain(tool);
    }
  });
});

describe('buildOpencodeSpawnConfig', () => {
  it('spawns opencode 1 with no argv and the config riding in env', () => {
    const opts = buildOpencodeSpawnConfig(base);
    expect(opts.id).toBe('level-designer-abc');
    expect(opts.program).toBe('opencode');
    expect(opts.args).toEqual([]);
    expect(opts.cwd).toBe(base.projectDir);
    expect(opts.cols).toBe(80);
    expect(opts.rows).toBe(24);

    const env = Object.fromEntries(opts.env);
    expect(() => JSON.parse(env.OPENCODE_CONFIG_CONTENT)).not.toThrow();
    expect(env.OPENCODE_DISABLE_AUTOUPDATE).toBe('1');
    expect(env.LUDION_STATUS_SINK).toBeUndefined();
    expect(opts.pathFirst).toBe(base.tools.binDir);
  });

  it('routes through cmd.exe on Windows, where the npm shim is a batch file', () => {
    const opts = buildOpencodeSpawnConfig({ ...base, windows: true });
    expect(opts.program).toBe('cmd.exe');
    expect(opts.args).toEqual(['/c', 'opencode']);
  });

  it.each([
    ['1.19.6', []],
    ['opencode v2.0.24', ['--standalone']],
    ['opencode v2.7.0', ['--standalone']],
    ['3.0.0', ['--standalone']],
    ['0.15.31', ['--standalone']],
    [null, ['--standalone']],
    ['garbage', ['--standalone']],
    ['  v1.19.6-beta.2\n', []],
    ['npm warn config 9.0.0 is deprecated\n1.19.6', ['--standalone']],
    ['1.19.6\nsomething else', ['--standalone']],
  ])('gives opencode %s the flags %j, on both systems', (version, flags) => {
    expect(buildOpencodeSpawnConfig({ ...base, version }).args).toEqual(flags);
    expect(buildOpencodeSpawnConfig({ ...base, version, windows: true }).args).toEqual(['/c', 'opencode', ...flags]);
  });
});

describe('opencodeVersionNotices', () => {
  it.each(['1.19.6', 'opencode v2.0.24', '0.15.31', '3.0.0'])('says nothing for %s', (version) => {
    expect(opencodeVersionNotices(version)).toEqual([]);
  });

  it.each([null, 'garbage', 'warning: old cache\n1.19.6'])('says that the version of %s could not be read', (version) => {
    const [notice, ...more] = opencodeVersionNotices(version);
    expect(more).toEqual([]);
    expect(notice.line).toBe(
      'The version of `opencode` could not be read. It is started with a private server, which opencode 1 refuses; if it does not start, install opencode 2.',
    );
    expect(notice.report).toContain(version ?? 'no answer');
  });
});

describe('opencodePersonaPath', () => {
  it('places the persona file under the project .ludion dir, keyed by view id', () => {
    expect(opencodePersonaPath('/proj', 'level-designer')).toBe('/proj/.ludion/opencode-persona-level-designer.md');
  });
});

describe('resolveLlamaSettings', () => {
  it('falls back to defaults when everything is null', () => {
    expect(resolveLlamaSettings({ baseUrl: null, modelId: null, contextTokens: null })).toEqual(DEFAULT_LLAMACPP);
  });

  it('keeps stored values when present', () => {
    const resolved = resolveLlamaSettings({
      baseUrl: 'http://203.0.113.5:8080/v1',
      modelId: 'qwen3-30b',
      contextTokens: '32768',
    });
    expect(resolved).toEqual({ baseUrl: 'http://203.0.113.5:8080/v1', modelId: 'qwen3-30b', contextTokens: 32768 });
  });

  it('falls back to the default context on a non-integer or non-positive value', () => {
    for (const bad of ['abc', '-5', '1.5']) {
      expect(resolveLlamaSettings({ baseUrl: null, modelId: null, contextTokens: bad }).contextTokens).toBe(
        DEFAULT_LLAMACPP.contextTokens,
      );
    }
  });
});

describe('validateLlamaSettings', () => {
  it('accepts the defaults', () => {
    expect(validateLlamaSettings(DEFAULT_LLAMACPP)).toBeNull();
  });

  it('rejects an unparseable or non-http(s) base URL', () => {
    expect(validateLlamaSettings({ ...DEFAULT_LLAMACPP, baseUrl: 'not a url' })).not.toBeNull();
    expect(validateLlamaSettings({ ...DEFAULT_LLAMACPP, baseUrl: 'ftp://x' })).not.toBeNull();
  });

  it('rejects an empty or whitespace-only model id', () => {
    expect(validateLlamaSettings({ ...DEFAULT_LLAMACPP, modelId: '' })).not.toBeNull();
    expect(validateLlamaSettings({ ...DEFAULT_LLAMACPP, modelId: '   ' })).not.toBeNull();
  });

  it('rejects a model id matching a reserved provider substring, case-insensitively', () => {
    expect(validateLlamaSettings({ ...DEFAULT_LLAMACPP, modelId: 'gpt-oss-20b' })).not.toBeNull();
    expect(validateLlamaSettings({ ...DEFAULT_LLAMACPP, modelId: 'claude-x' })).not.toBeNull();
    expect(validateLlamaSettings({ ...DEFAULT_LLAMACPP, modelId: 'MyGemini' })).not.toBeNull();
  });

  it('rejects a zero, negative, or non-integer context size', () => {
    expect(validateLlamaSettings({ ...DEFAULT_LLAMACPP, contextTokens: 0 })).not.toBeNull();
    expect(validateLlamaSettings({ ...DEFAULT_LLAMACPP, contextTokens: -1 })).not.toBeNull();
    expect(validateLlamaSettings({ ...DEFAULT_LLAMACPP, contextTokens: 1.5 })).not.toBeNull();
  });
});
