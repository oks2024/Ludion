// `ludion serve` on a port the OS picks, with everything it printed kept for a failure's message.

import { spawn, type ChildProcess } from 'node:child_process';

export interface Engine {
  readonly child: ChildProcess;
  /** Resolves with the `ws://` url; rejects when the engine ends before it listens. */
  readonly listening: Promise<string>;
  output(): string;
  /** Kills this child and no other, and resolves when it is gone. */
  stop(): Promise<void>;
}

const live = new Set<ChildProcess>();
process.on('exit', () => {
  for (const child of live) child.kill('SIGKILL');
});

export function binary(): string {
  const path = process.env.LUDION_BIN;
  if (!path) throw new Error('LUDION_BIN is not set: it names the built `ludion` the walks drive.');
  return path;
}

export function serve(scene: string, opts: { cwd?: string; paused?: boolean } = {}): Engine {
  const args = ['serve', '--scene', scene, '--addr', '127.0.0.1:0', ...(opts.paused ? ['--paused'] : [])];
  const child = spawn(binary(), args, { cwd: opts.cwd });
  live.add(child);
  let out = '';
  const ended = new Promise<void>((resolve) => {
    const done = (): void => {
      live.delete(child);
      resolve();
    };
    child.on('exit', done);
    child.on('error', done);
  });
  const listening = new Promise<string>((resolve, reject) => {
    const take = (chunk: unknown): void => {
      out = (out + String(chunk)).slice(-20_000);
      const url = /^listening on (ws:\/\/\S+)/m.exec(out)?.[1];
      if (url !== undefined) resolve(url);
    };
    child.stdout?.on('data', take);
    child.stderr?.on('data', take);
    child.on('error', (error) => reject(new Error(`ludion serve did not start: ${error.message}`)));
    child.on('exit', (code) => reject(new Error(`ludion serve exited with ${code}:\n${out}`)));
  });
  // A caller that only stops the engine never awaits this.
  listening.catch(() => {});
  return {
    child,
    listening,
    output: () => out,
    stop: () => {
      child.kill('SIGKILL');
      return ended;
    },
  };
}
