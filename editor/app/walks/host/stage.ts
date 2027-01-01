// `src-tauri/src/stage.rs`: one `ludion serve` per slot, on a port the OS picks, with the status
// events the editor follows. The game slot serves the scene too, without building the game.

import { execFile } from 'node:child_process';
import { statSync } from 'node:fs';
import { dirname } from 'node:path';
import { binary, serve, type Engine } from '../harness/engine.ts';
import type { Commands, HostContext } from './context.ts';
import { check } from './confine.ts';

type Slot = 'model' | 'effects' | 'game';

const HINTS: Record<Slot, string> = {
  model: 'The Voxel Artist view serves `<project>/scenes/model-stage.yaml`',
  effects: 'The Effects view serves `<project>/scenes/effects-stage.yaml`',
  game: "The game starts on `default_scene` from the project's `ludion.toml`",
};

interface Status {
  slot: Slot;
  phase: 'stopped' | 'starting' | 'listening' | 'failed' | 'exited';
  url: string | null;
  scene: string | null;
  message: string | null;
  code: number | null;
  listener: null;
}

const stopped = (slot: Slot): Status => ({ slot, phase: 'stopped', url: null, scene: null, message: null, code: null, listener: null });

export function stageHost(ctx: HostContext): { commands: Commands; url(slot: Slot): string | null } {
  const slots = new Map<Slot, { status: Status; engine: Engine | null; serving: string | null }>();
  const slot = (name: Slot) => {
    let found = slots.get(name);
    if (found === undefined) slots.set(name, (found = { status: stopped(name), engine: null, serving: null }));
    return found;
  };

  const publish = (name: Slot, status: Status): void => {
    slot(name).status = status;
    void ctx.emit('stage://status', status);
  };

  const start = (name: Slot, opts: { scene: string; project?: string }): Status => {
    const held = slot(name);
    // The game keeps its engine while the project is the same, a stage while its content root is.
    const serving = name === 'game' ? (opts.project ?? '') : dirname(opts.scene);
    if (held.engine !== null && held.serving === serving) return held.status;
    if (!statSync(opts.scene, { throwIfNoEntry: false })?.isFile()) {
      throw `no scene at \`${opts.scene}\`. ${HINTS[name]}; create it (or switch project from the title bar) and try again.`;
    }
    void held.engine?.stop();
    // The editor opens a game in Edit mode; a stage runs.
    const engine = ctx.engine(serve(opts.scene, { cwd: opts.project, paused: name === 'game' }));
    held.engine = engine;
    held.serving = serving;
    const base = { ...stopped(name), scene: opts.scene };
    held.status = { ...base, phase: 'starting' };
    let url: string | null = null;
    engine.listening.then(
      (announced) => {
        if (held.engine !== engine) return;
        url = announced;
        publish(name, { ...base, phase: 'listening', url });
      },
      () => {},
    );
    engine.child.on('exit', (code) => {
      if (held.engine !== engine) return;
      held.engine = null;
      publish(name, { ...base, phase: url === null ? 'failed' : 'exited', url, code, message: engine.output().slice(-2000) });
    });
    return held.status;
  };

  const stop = async (name: Slot): Promise<null> => {
    const held = slot(name);
    const engine = held.engine;
    held.engine = null;
    await engine?.stop();
    if (engine !== null) publish(name, stopped(name));
    return null;
  };

  type StageArgs = { slot: Slot; opts: { scene: string; project?: string } };
  return {
    url: (name) => slot(name).status.url,
    commands: {
      stage_start: (args) => {
        const { slot: name, opts } = args as unknown as StageArgs;
        return start(name, opts);
      },
      stage_status: ({ slot: name }) => slot(name as Slot).status,
      stage_restart: async (args) => {
        const { slot: name, opts } = args as unknown as StageArgs;
        await stop(name);
        return start(name, opts);
      },
      stage_stop: ({ slot: name }) => stop(name as Slot),
      run_check_scene: ({ path }) => {
        check(ctx, String(path));
        return new Promise((resolve) => {
          execFile(binary(), ['check-scene', String(path), '--json'], { maxBuffer: 16 << 20, timeout: 20_000 }, (error, stdout, stderr) => {
            const code = error === null ? 0 : typeof error.code === 'number' ? error.code : null;
            resolve({ stdout, stderr, exitCode: code });
          });
        });
      },
    },
  };
}
