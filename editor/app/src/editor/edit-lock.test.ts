import { describe, expect, it, vi } from 'vitest';
import { createEditLock } from './edit-lock';

const later = () => {
  let done = (): void => {};
  let fail = (_: unknown): void => {};
  const promise = new Promise<void>((resolve, reject) => {
    done = resolve;
    fail = reject;
  });
  return { promise, done, fail };
};

describe('createEditLock', () => {
  it('runs one edit at a time and drops one asked for meanwhile', async () => {
    const lock = createEditLock();
    const first = later();
    const second = vi.fn(async () => {});
    const running = lock.run(() => first.promise);
    await lock.run(second);
    expect(second).not.toHaveBeenCalled();
    expect(lock.busy()).toBe(true);
    first.done();
    await running;
    expect(lock.busy()).toBe(false);
  });

  it('holds a wait until the edit ends, and tells its subscribers', async () => {
    const lock = createEditLock();
    const told = vi.fn();
    lock.subscribe(told);
    const work = later();
    const running = lock.run(() => work.promise);
    const waited = vi.fn();
    const waiting = lock.idle().then(waited);
    await new Promise((r) => setTimeout(r, 5));
    expect(waited).not.toHaveBeenCalled();
    work.done();
    await Promise.all([running, waiting]);
    expect(told).toHaveBeenCalledTimes(2);
  });

  it('is free again after an edit that failed', async () => {
    const lock = createEditLock();
    const work = later();
    const running = lock.run(() => work.promise);
    work.fail(new Error('the connection is lost'));
    await expect(running).rejects.toThrow('lost');
    expect(lock.busy()).toBe(false);
    await lock.idle();
  });

  it('gives each turn in the order asked for, and its answer', async () => {
    const lock = createEditLock();
    const order: string[] = [];
    const first = later();
    const one = lock.turn(async () => {
      await first.promise;
      order.push('one');
      return 1;
    });
    const two = lock.turn(async () => {
      order.push('two');
      throw new Error('two broke');
    });
    const three = lock.turn(async () => {
      order.push('three');
      return 3;
    });
    const dropped = vi.fn(async () => {});
    await lock.run(dropped);
    expect(dropped).not.toHaveBeenCalled();
    const idle = vi.fn();
    const waiting = lock.idle().then(idle);
    const refused = expect(two).rejects.toThrow('two broke');
    first.done();
    expect(await one).toBe(1);
    await refused;
    expect(idle).not.toHaveBeenCalled();
    expect(await three).toBe(3);
    await waiting;
    expect(order).toEqual(['one', 'two', 'three']);
    expect(lock.busy()).toBe(false);
  });

  it('is busy from the first turn to the last, and says so twice', async () => {
    const lock = createEditLock();
    const told = vi.fn(() => lock.busy());
    lock.subscribe(told);
    await Promise.all([lock.turn(async () => {}), lock.turn(async () => {})]);
    expect(told.mock.results.map((r) => r.value)).toEqual([true, false]);
  });
});
