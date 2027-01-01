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
});
