// `src-tauri/src/project.rs` and `pty.rs`'s `editor_paths`: the project and the checkout.

import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { Commands, HostContext } from './context.ts';
import { checkWrite } from './confine.ts';

const STAGE_SCENES = ['model-stage.yaml', 'model-stage-night.yaml', 'effects-stage.yaml'];

export function readProject(dir: string): { dir: string; name: string; defaultScene: string } {
  let text: string;
  try {
    text = readFileSync(join(dir, 'ludion.toml'), 'utf8');
  } catch {
    throw `\`${dir}\` has no ludion.toml — a Ludion project is what \`ludion new\` creates; the engine checkout itself is not one.`;
  }
  const value = (key: string): string | undefined => new RegExp(`^${key}\\s*=\\s*"([^"]*)"`, 'm').exec(text)?.[1];
  const name = value('name');
  const defaultScene = value('default_scene');
  if (name === undefined || defaultScene === undefined) {
    throw `\`${join(dir, 'ludion.toml')}\` is not a valid manifest: missing \`name\` or \`default_scene\``;
  }
  return { dir, name, defaultScene };
}

export function projectCommands(ctx: HostContext): Commands {
  return {
    editor_paths: () => ({
      repoRoot: ctx.repoRoot,
      personasDir: join(ctx.repoRoot, 'editor', 'personas'),
      relayScript: join(ctx.repoRoot, 'editor', 'terminal', 'statusline-relay.mjs'),
      launchProject: ctx.projectDir,
    }),
    project_info: ({ dir }) => readProject(String(dir)),
    add_stage_scenes: ({ project }) => {
      const dir = String(project);
      readProject(dir);
      const scenes = join(dir, 'scenes');
      checkWrite(ctx, scenes);
      mkdirSync(scenes, { recursive: true });
      return STAGE_SCENES.filter((file) => !existsSync(join(scenes, file))).map((file) => {
        const template = join(ctx.repoRoot, 'crates', 'ludion-cli', 'templates', 'scenes', file);
        writeFileSync(join(scenes, file), readFileSync(template), { flag: 'wx' });
        return `scenes/${file}`;
      });
    },
  };
}
