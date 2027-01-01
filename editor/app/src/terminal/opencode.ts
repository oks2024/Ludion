// Assembles the `pty_spawn` options for an opencode instance talking to a local llama.cpp
// server — pure, so the exact spawn is unit-tested. opencode reads its whole config from
// `OPENCODE_CONFIG_CONTENT` (model, provider, mcp, permissions); the caller composes the persona
// text (via `systemPromptText`, shared with the claude spawn) and writes it to
// `opencodePersonaPath`, this module only deals in paths/config.

import type { EngineTools, PtySpawnOpts } from './pty';
import { systemPromptText, toolPermissions, type ToolsNotice } from './spawnConfig';

export interface LlamaCppSettings {
  readonly baseUrl: string;
  readonly modelId: string;
  readonly contextTokens: number;
}

export const DEFAULT_LLAMACPP: LlamaCppSettings = {
  baseUrl: 'http://127.0.0.1:8080/v1',
  modelId: 'local-model',
  contextTokens: 65536,
};

/** Fold stored (localStorage) strings into settings; null/invalid fields fall to defaults per-field. */
export function resolveLlamaSettings(stored: {
  baseUrl: string | null;
  modelId: string | null;
  contextTokens: string | null;
}): LlamaCppSettings {
  const baseUrl =
    stored.baseUrl !== null && stored.baseUrl.trim() !== '' ? stored.baseUrl : DEFAULT_LLAMACPP.baseUrl;
  const modelId =
    stored.modelId !== null && stored.modelId.trim() !== '' ? stored.modelId : DEFAULT_LLAMACPP.modelId;
  const parsedContext = stored.contextTokens !== null ? Number(stored.contextTokens) : NaN;
  const contextTokens =
    Number.isInteger(parsedContext) && parsedContext > 0 ? parsedContext : DEFAULT_LLAMACPP.contextTokens;
  return { baseUrl, modelId, contextTokens };
}

/** Model ids opencode's base-system-prompt selector matches on (opencode source:
 *  packages/opencode/src/session/system.ts) — a local model whose id contains one of these would
 *  silently get that provider's tuned base prompt instead of the default one. */
const RESERVED_MODEL_ID_SUBSTRINGS = ['gpt', 'claude', 'gemini', 'codex', 'kimi', 'trinity', 'o1', 'o3'];

/** Human-readable rejection, or null when valid. */
export function validateLlamaSettings(s: LlamaCppSettings): string | null {
  try {
    const url = new URL(s.baseUrl);
    if (url.protocol !== 'http:' && url.protocol !== 'https:') {
      return `Base URL must be http or https, got "${url.protocol}"`;
    }
  } catch {
    return `Base URL "${s.baseUrl}" is not a valid URL`;
  }

  if (s.modelId.trim() === '') {
    return 'Model id must not be empty';
  }

  const lower = s.modelId.toLowerCase();
  const hit = RESERVED_MODEL_ID_SUBSTRINGS.find((needle) => lower.includes(needle));
  if (hit !== undefined) {
    return `Model id "${s.modelId}" contains "${hit}" — opencode picks its base system prompt by model-id substring match, so this would silently swap in another provider's prompt`;
  }

  if (!Number.isInteger(s.contextTokens) || s.contextTokens <= 0) {
    return `Context tokens must be a positive integer, got ${s.contextTokens}`;
  }

  return null;
}

export function opencodePersonaPath(projectDir: string, viewId: string): string {
  return `${projectDir}/.ludion/opencode-persona-${viewId}.md`;
}

/** The `ludion` commands opencode runs unasked: none, unlike claude's `permitted.commands`.
 *  opencode's rules cannot tell reliably that a command only reads; claude checks a redirect's
 *  target itself. Also with --scratch: `ludion render --scratch ... > file` is a combined command. */
const OPENCODE_UNASKED: readonly string[] = [];

/** The persona file opencode reads: what both agents are told, then what holds for opencode alone. */
export function opencodePersonaText(
  input: Parameters<typeof systemPromptText>[0] & { readonly tools: EngineTools },
): string {
  const saving =
    input.tools.mcpError === null
      ? 'A forced save is refused in this terminal: tell the human why the save was refused, and they can save from the editor.'
      : 'Saving a scene is refused in this terminal because `ludion-mcp` did not build: tell the human to build it and open a new terminal; until then they save from the editor.';
  return `${systemPromptText(input)}

## Tools before the shell

Every shell command asks the human here, \`ludion\` ones included, so reach for your \`ludion\` tools first: \`ludion_scene_check\` validates a scene file and \`ludion_render_dump_graph\` gives the render graph. What has no tool, such as \`ludion docs\` and \`ludion explain\`, is a shell command.

## Saving

${saving}`;
}

/** The opencode config, injected inline via `OPENCODE_CONFIG_CONTENT`.
 *
 *  `small_model` is pinned to the same local model: unset, opencode routes title/summary/
 *  compaction generation to some other configured provider. `limit` is explicit because a
 *  config-defined provider has no models.dev catalog entry, so without it opencode's context
 *  accounting reads 0. The mcp `timeout` is generous because opencode's default is a few seconds,
 *  and an engine call such as a first screenshot can take longer.
 *
 *  `mcp.ludion.command` must stay in lockstep with `mcpConfigJson` in spawnConfig.ts (the same
 *  program and arguments, reassembled into an argv array instead of a `{command, args}` pair) —
 *  opencode.test.ts enforces this by reconstructing one from the other.
 *
 *  Permission block: opencode's default agent allows everything (`"*": "allow"`) and user config
 *  merges on top of that, so ask-by-default has to be spelled out here. opencode names MCP tools
 *  `<server>_<tool>` (ludion-mcp emits dot-free names, so `scene.load` → `ludion_scene_load`). The
 *  tools that ask are those of the claude spawn (`toolPermissions`); `scene.save` runs unasked like
 *  the two prefab writes. A save that can force is `deny`, not `ask`: opencode remembers an
 *  "always" for the project. That is the forced save, and with an earlier `ludion-mcp` also
 *  `scene_save`, which takes `force` there. Key order is load-bearing — last matching key wins —
 *  so they sit after `ludion_*`. */
export function opencodeConfigJson(input: {
  url: string;
  tools: EngineTools;
  personaPath: string;
  llama: LlamaCppSettings;
}): string {
  const { url, tools, personaPath, llama } = input;
  const model = `llama.cpp/${llama.modelId}`;
  const output = Math.min(16384, Math.floor(llama.contextTokens / 2));
  const { asked } = toolPermissions(tools);
  const saves = ['scene_save_force', 'scene_save'];
  return JSON.stringify({
    $schema: 'https://opencode.ai/config.json',
    model,
    small_model: model,
    provider: {
      'llama.cpp': {
        npm: '@ai-sdk/openai-compatible',
        name: 'llama-server (local)',
        options: { baseURL: llama.baseUrl },
        models: {
          [llama.modelId]: {
            name: `${llama.modelId} (local)`,
            tool_call: true,
            limit: { context: llama.contextTokens, output },
          },
        },
      },
    },
    mcp: {
      ludion: {
        type: 'local',
        command: [tools.mcpPath, '--url', url],
        enabled: true,
        timeout: 120000,
      },
    },
    instructions: [personaPath],
    permission: {
      edit: 'ask',
      webfetch: 'ask',
      bash: Object.fromEntries([['*', 'ask'], ...OPENCODE_UNASKED.map((command) => [`ludion ${command} *`, 'allow'])]),
      'ludion_*': 'allow',
      ...Object.fromEntries(asked.filter((tool) => !saves.includes(tool)).map((tool) => [`ludion_${tool}`, 'ask'])),
      ludion_scene_save_force: 'deny',
      ...(asked.includes('scene_save') ? { ludion_scene_save: 'deny' } : {}),
    },
  });
}

/** The major version in what `opencode --version` said (`1.19.6`, `opencode v2.0.24`), or null. Only
 *  a text that is a version as a whole is believed: a warning may name another program's. */
function opencodeMajor(version: string | null): number | null {
  const found = /^(?:opencode\s+)?v?(\d+)\.\d+\.\d+(?:[-+]\S+)?$/.exec((version ?? '').trim());
  return found === null ? null : Number(found[1]);
}

/** opencode 2 shares one background service between its terminals, which keeps the config of the
 *  terminal that started it: `--standalone` gives this one a private server, with its own rules.
 *  opencode 1 runs its server inside itself and refuses the flag. An unreadable version gets it: an
 *  opencode that does not know it does not start, and says why. */
function opencodeFlags(version: string | null): readonly string[] {
  return opencodeMajor(version) === 1 ? [] : ['--standalone'];
}

/** What a terminal says when the version of its opencode could not be read. */
export function opencodeVersionNotices(version: string | null): ToolsNotice[] {
  if (opencodeMajor(version) !== null) return [];
  return [
    {
      line: 'The version of `opencode` could not be read. It is started with a private server, which opencode 1 refuses; if it does not start, install opencode 2.',
      report: `\`opencode --version\` said: ${version ?? 'no answer'}`,
    },
  ];
}

export interface OpencodeSpawnInput {
  readonly termId: string;
  readonly url: string;
  readonly projectDir: string;
  readonly tools: EngineTools;
  readonly personaPath: string;
  readonly llama: LlamaCppSettings;
  /** npm installs opencode as shims only (`opencode` sh + `opencode.cmd`, no .exe), and Windows'
   *  CreateProcessW can neither exec a shell script (error 193) nor a batch file directly — batch
   *  files must go through `cmd.exe /c`, which then resolves `opencode.cmd` via PATHEXT itself. */
  readonly windows: boolean;
  /** What `opencode --version` said, or null. */
  readonly version: string | null;
  readonly cols: number;
  readonly rows: number;
}

/** Model/mcp/permissions all ride in `OPENCODE_CONFIG_CONTENT` — opencode's top-priority config
 *  tier, so nothing is written to the human's own opencode config on disk. opencode itself gets no
 *  positional prompt, which leaves the first user turn to the designer, and no flag but
 *  [`opencodeFlags`], which keeps the spawn clear of Windows's command-line length limit.
 *  `OPENCODE_DISABLE_MODELS_FETCH` is deliberately not set:
 *  a config-defined provider doesn't need the models.dev catalog, and the fetch degrades
 *  gracefully offline. */
export function buildOpencodeSpawnConfig(input: OpencodeSpawnInput): PtySpawnOpts {
  const flags = opencodeFlags(input.version);
  return {
    id: input.termId,
    program: input.windows ? 'cmd.exe' : 'opencode',
    args: input.windows ? ['/c', 'opencode', ...flags] : [...flags],
    cwd: input.projectDir,
    env: [
      ['OPENCODE_CONFIG_CONTENT', opencodeConfigJson(input)],
      ['OPENCODE_DISABLE_AUTOUPDATE', '1'],
    ],
    pathFirst: input.tools.binDir,
    cols: input.cols,
    rows: input.rows,
  };
}
