// What the terminal column asks before anyone opens a terminal. No terminal is opened: a walk that
// needs one adds `pty_spawn` and its siblings here.

import { dirname } from 'node:path';
import { binary } from '../harness/engine.ts';
import type { Commands, HostContext } from './context.ts';

export function terminalCommands(_ctx: HostContext): Commands {
  return {
    engine_tools: () => ({
      mcpPath: `${dirname(binary())}/ludion-mcp`,
      binDir: dirname(binary()),
      mcpError: null,
      ludionError: null,
      ludionPresent: true,
    }),
    opencode_version: () => null,
    pty_kill: () => null,
  };
}
