// The stand-in for the desktop host: one file a concern under `host/`, each adding its commands.

import type { Commands, HostContext } from './host/context.ts';
import { dialogHost, type DialogAnswer } from './host/dialog.ts';
import { fileCommands } from './host/files.ts';
import { generationCommands } from './host/generation.ts';
import { projectCommands } from './host/project.ts';
import { stageHost } from './host/stage.ts';
import { terminalCommands } from './host/terminal.ts';
import { trustCommands } from './host/trust.ts';

export interface Host {
  invoke(command: string, args: Record<string, unknown>): Promise<unknown>;
  stageUrl(slot: 'model' | 'effects' | 'game'): string | null;
  readonly dialogs: DialogAnswer[];
}

export function createHost(ctx: HostContext): Host {
  const stage = stageHost(ctx);
  const dialog = dialogHost(ctx);
  const commands: Commands = {
    ...projectCommands(ctx),
    ...fileCommands(ctx),
    ...generationCommands(ctx),
    ...stage.commands,
    ...trustCommands(ctx),
    ...terminalCommands(ctx),
    ...dialog.commands,
  };
  return {
    stageUrl: stage.url,
    dialogs: dialog.queue,
    invoke: async (command, args) => {
      const run = commands[command];
      if (run === undefined) {
        ctx.fail(`the stand-in host has no command \`${command}\`: add it under editor/app/walks/host/`);
        throw `unknown command \`${command}\``;
      }
      return (await run(args)) ?? null;
    },
  };
}
