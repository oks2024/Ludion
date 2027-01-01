// `src-tauri/src/generation.rs` without a server: `gen check` passes, and nothing is ever generated.

import type { Commands, HostContext } from './context.ts';

export function generationCommands(ctx: HostContext): Commands {
  return {
    gen_invoke: ({ verb, args }) => {
      if (verb !== 'check') {
        ctx.fail(`a walk generates nothing: \`gen ${String(verb)}\` has no stand-in`);
        throw `\`gen ${String(verb)}\` is not run in a walk.`;
      }
      const recipe = String((args as readonly unknown[])[0]);
      const json = { ok: true, recipe, kind: 'image', offline: 'ok', live: 'ok', diagnostics: [] };
      return { ok: true, json, stderr: '', exitCode: 0 };
    },
  };
}
