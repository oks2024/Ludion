// Where nothing can be drawn, the page's frame stream is answered here, as an engine on a machine
// without an adapter answers it: the subscription is opened and no frame ever comes. Everything else
// goes to the engine, which under `LUDION_FORBID_GPU=1` would panic on a frame subscriber.

import type { Page } from 'playwright-core';

/** Far above the ids the engine hands out for the other channels. */
const FIRST_SUB = 1_000_000;

interface Request {
  readonly id: number;
  readonly method: string;
  readonly params?: { readonly channel?: string; readonly sub?: number };
}

export async function withoutPicture(page: Page): Promise<void> {
  let next = FIRST_SUB;
  await page.routeWebSocket(/.*/, (socket) => {
    const server = socket.connectToServer();
    socket.onMessage((message) => {
      const request = typeof message === 'string' ? (JSON.parse(message) as Request) : null;
      if (request?.method === 'stream.subscribe' && request.params?.channel === 'frames') {
        socket.send(JSON.stringify({ id: request.id, ok: { kind: 'subscribed', sub: next++ }, frame: 0 }));
      } else if (request?.method === 'stream.unsubscribe' && (request.params?.sub ?? 0) >= FIRST_SUB) {
        socket.send(JSON.stringify({ id: request.id, ok: { kind: 'ack' }, frame: 0 }));
      } else {
        server.send(message);
      }
    });
  });
}
