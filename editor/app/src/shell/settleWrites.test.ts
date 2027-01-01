import type { Command } from '@ludion/protocol';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { gateClient, gateFor } from '../editor/editGate';
import { ProtocolError, type FullResponse, type ProtocolClient } from '../protocol/client';
import { SETTLE_MS, settleWrites, type Settled } from './settleWrites';

/** A gated client whose one write is answered, refused or lost when the test says so. */
function client() {
  let epoch = 0;
  let connected = true;
  const closing = new Set<() => void>();
  const replies: { resolve: (r: FullResponse) => void; reject: (e: unknown) => void }[] = [];
  const raw = {
    get isConnected() {
      return connected;
    },
    onClose(handler: () => void) {
      closing.add(handler);
      return () => void closing.delete(handler);
    },
    callFull: (_: Command) => new Promise<FullResponse>((resolve, reject) => void replies.push({ resolve, reject })),
  };
  const gated = gateClient(raw, () => epoch, () => {}) as unknown as ProtocolClient;
  const write = () => void gated.callFull({ method: 'component.set', params: {} } as Command).catch(() => {});
  const answer = () => replies.shift()!.resolve({ body: { kind: 'ok' } } as unknown as FullResponse);
  const refuse = () => replies.shift()!.reject(new ProtocolError({ code: 'L0001', message: 'no', related: [] }));
  const close = () => {
    connected = false;
    for (const reply of replies.splice(0)) reply.reject(new Error('closed'));
    for (const handler of closing) handler();
  };
  const replace = () => (epoch += 1);
  return { client: gated, write, answer, refuse, close, replace, closing };
}

describe('the wait before a save', () => {
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());

  /** The wait, and what it has said so far. */
  function waiting(c: ReturnType<typeof client>, current: () => unknown = () => c.client) {
    const said: Settled[] = [];
    void settleWrites(c.client, current).then((settled) => said.push(settled));
    return said;
  }

  it('ends well once the write is answered and one task has passed', async () => {
    const c = client();
    c.write();
    const said = waiting(c);
    await vi.advanceTimersByTimeAsync(100);
    expect(said).toEqual([]);

    c.answer();
    await vi.advanceTimersByTimeAsync(10);

    expect(said).toEqual(['settled']);
    expect(c.closing.size).toBe(0);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('ends at once when there is nothing to wait for', async () => {
    const said = waiting(client());
    await vi.advanceTimersByTimeAsync(10);
    expect(said).toEqual(['settled']);
  });

  it('fails when the connection is lost', async () => {
    const c = client();
    c.write();
    const said = waiting(c);

    c.close();
    await vi.advanceTimersByTimeAsync(10);

    expect(said).toEqual(['unanswered']);
  });

  it('fails after 5 seconds without an answer, and a late one changes nothing', async () => {
    const c = client();
    c.write();
    const said = waiting(c);
    await vi.advanceTimersByTimeAsync(SETTLE_MS - 1);
    expect(said).toEqual([]);

    await vi.advanceTimersByTimeAsync(1);
    expect(said).toEqual(['unanswered']);
    c.answer();
    await vi.advanceTimersByTimeAsync(10);

    expect(said).toEqual(['unanswered']);
  });

  it('fails when another client has taken over meanwhile', async () => {
    const c = client();
    c.write();
    let current: unknown = c.client;
    const said = waiting(c, () => current);

    current = {};
    c.answer();
    await vi.advanceTimersByTimeAsync(10);

    expect(said).toEqual(['unanswered']);
  });

  it('fails when the world was replaced meanwhile', async () => {
    const c = client();
    c.write();
    const said = waiting(c);

    c.replace();
    c.answer();
    await vi.advanceTimersByTimeAsync(10);

    expect(said).toEqual(['replaced']);
  });

  it('says that a write sent before it was refused', async () => {
    const c = client();
    c.write();
    const said = waiting(c);

    c.refuse();
    await vi.advanceTimersByTimeAsync(10);

    expect(said).toEqual(['refused']);
  });

  it('is not troubled by a refusal from before the wait', async () => {
    const c = client();
    c.write();
    c.refuse();
    await vi.advanceTimersByTimeAsync(10);

    const said = waiting(c);
    await vi.advanceTimersByTimeAsync(10);

    expect(said).toEqual(['settled']);
  });

  it('says that the world was replaced before it says that a write was refused', async () => {
    const c = client();
    c.write();
    const said = waiting(c);

    c.replace();
    c.refuse();
    await vi.advanceTimersByTimeAsync(10);

    expect(said).toEqual(['replaced']);
  });

  it('does not wait when the connection is lost already', async () => {
    const c = client();
    c.close();
    const said = waiting(c);

    await vi.advanceTimersByTimeAsync(0);

    expect(said).toEqual(['unanswered']);
  });

  it('does not wait for a step that hangs on a connection lost already', async () => {
    const c = client();
    void gateFor(c.client).step(() => new Promise<never>(() => {}));
    c.close();
    const said = waiting(c);

    await vi.advanceTimersByTimeAsync(0);

    expect(said).toEqual(['unanswered']);
  });
});
