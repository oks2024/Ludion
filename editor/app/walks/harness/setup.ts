// Once a run: builds the page as it ships, serves it, and finds out whether the engine draws.

import { createReadStream, mkdirSync, mkdtempSync, rmSync, statSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, normalize, sep } from 'node:path';
import { build } from 'vite';
import type { TestProject } from 'vitest/node';
import { ProtocolClient, ProtocolError } from '../../src/protocol/client';
import { serve } from './engine.ts';
import { APP_DIR, FIXTURES, OUT } from './paths.ts';

declare module 'vitest' {
  interface ProvidedContext {
    baseUrl: string;
    hasPicture: boolean;
  }
}

const TYPES: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript',
  '.css': 'text/css',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.woff2': 'font/woff2',
};

async function draws(): Promise<boolean> {
  if (process.env.LUDION_FORBID_GPU === '1') return false;
  const engine = serve(join(FIXTURES, 'basic', 'scenes', 'main.yaml'), { paused: true });
  const client = new ProtocolClient();
  try {
    await client.connect(await engine.listening);
    await client.call({ method: 'render.screenshot', params: { width: 64, height: 64 } });
    return true;
  } catch (error) {
    // Only a machine without an adapter is a reason to do without; anything else is a fault.
    if (!(error instanceof ProtocolError && error.code === 'L2003')) throw error;
    console.warn(`walks: no picture here (${error.message})`);
    return false;
  } finally {
    client.close();
    await engine.stop();
  }
}

export default async function setup(project: TestProject): Promise<() => Promise<void>> {
  mkdirSync(OUT, { recursive: true });
  const page = mkdtempSync(join(OUT, 'page-'));
  await build({ root: APP_DIR, configFile: join(APP_DIR, 'vite.config.ts'), logLevel: 'error', build: { outDir: page, emptyOutDir: true, chunkSizeWarningLimit: 4000 } });

  const server = createServer((request, response) => {
    const path = decodeURIComponent((request.url ?? '/').split('?')[0]!);
    const file = normalize(join(page, path === '/' ? 'index.html' : path));
    if (!file.startsWith(page + sep) || !statSync(file, { throwIfNoEntry: false })?.isFile()) {
      // The browser asks for an icon the page does not name.
      response.writeHead(path === '/favicon.ico' ? 204 : 404).end();
      return;
    }
    response.writeHead(200, { 'content-type': TYPES[extname(file)] ?? 'application/octet-stream' });
    createReadStream(file).pipe(response);
  });
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));

  project.provide('baseUrl', `http://127.0.0.1:${(server.address() as { port: number }).port}/`);
  project.provide('hasPicture', await draws());

  return async () => {
    server.closeAllConnections();
    await new Promise((done) => server.close(done));
    rmSync(page, { recursive: true, force: true });
  };
}
