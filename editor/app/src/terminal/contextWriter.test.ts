import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ContextSelection } from './context';
import { createContextWriter, type ContextInputs } from './contextWriter';

const id = (index: number) => ({ index, generation: 0 });
const ELSEWHERE = 'This project is no longer open in the editor.';

/** A writer over an engine that holds `values`, and what it wrote to which folder. */
function rig() {
  const world = {
    values: new Map<number, Record<string, unknown>>([
      [1, { x: 1 }],
      [2, { x: 2 }],
    ]),
    hangs: new Set<number>(),
    /** The answers a hung engine still owes. */
    late: [] as (() => void)[],
    failing: false,
    slow: false,
    visible: true,
  };
  const written: { dir: string; file: Record<string, unknown> }[] = [];
  const told: string[] = [];
  const finish: (() => void)[] = [];
  let reads = 0;
  let writing = 0;
  let mostWriting = 0;
  const writer = createContextWriter({
    read: async (selection): Promise<ContextSelection | null> => {
      if (selection === null) return null;
      reads += 1;
      if (world.hangs.has(selection.index)) {
        await new Promise<void>((answer) => world.late.push(answer));
      }
      return { id: selection, components: world.values.get(selection.index) ?? null };
    },
    write: async (dir, text) => {
      mostWriting = Math.max(mostWriting, ++writing);
      if (world.slow) await new Promise<void>((done) => finish.push(done));
      writing -= 1;
      if (world.failing) throw new Error('disk full');
      written.push({ dir, file: JSON.parse(text) as Record<string, unknown> });
    },
    tell: (message) => told.push(message),
    visible: () => world.visible,
  });
  let inputs: ContextInputs = {
    projectDir: '/a',
    mode: 'edit',
    source: 'client',
    selection: id(1),
    fields: { view: 'level-designer', scenePath: 'level.yaml' },
  };
  const set = (next: Partial<ContextInputs> = {}) => writer.update((inputs = { ...inputs, ...next }));
  const last = () => written.at(-1)!.file;
  const named = () => (last().selection as ContextSelection | null)?.id.index ?? null;
  const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);
  return { writer, world, written, told, finish, set, last, named, pass, reads: () => reads, mostWriting: () => mostWriting };
}

describe('the writer of the context file', () => {
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());

  it('writes the selection 200 ms after its inputs changed', async () => {
    const r = rig();
    r.set();
    await r.pass(199);
    expect(r.written).toEqual([]);

    await r.pass(1);

    expect(r.written).toHaveLength(1);
    expect(r.last()).toMatchObject({ selection: { id: id(1), components: { x: 1 } }, error: null });
    r.writer.dispose();
  });

  it('no longer names the older selection when the new one cannot be read', async () => {
    const r = rig();
    r.world.hangs.add(2);
    r.set();
    await r.pass(300);

    r.set({ selection: id(2) });
    await r.pass(1200);

    expect(r.last()).toMatchObject({
      selection: null,
      error: 'The selection could not be read: the engine has not answered.',
    });
    r.writer.dispose();
  });

  it('looks again each second and writes only what has changed', async () => {
    const r = rig();
    r.set();
    await r.pass(3500);
    expect(r.reads()).toBeGreaterThan(2);
    expect(r.written).toHaveLength(1);

    r.world.values.set(1, { x: 5 });
    await r.pass(1000);
    r.world.values.delete(1);
    await r.pass(1000);

    expect(r.written).toHaveLength(3);
    expect(r.last()).toMatchObject({ selection: { id: id(1), components: null } });
    r.writer.dispose();
  });

  it('does not look while the page is hidden, or without a selection', async () => {
    const r = rig();
    r.set();
    await r.pass(300);
    r.world.visible = false;
    await r.pass(3000);
    expect(r.reads()).toBe(1);

    r.world.visible = true;
    r.set({ selection: null });
    await r.pass(3000);

    expect(r.reads()).toBe(1);
    r.writer.dispose();
  });

  it('asks a hung engine once, and brings the file up to date after its answer', async () => {
    const r = rig();
    r.world.hangs.add(1);
    r.set();

    await r.pass(10_000);

    expect(r.reads()).toBe(1);
    expect(r.written).toHaveLength(1);
    expect(r.last()).toMatchObject({ selection: null, error: 'The selection could not be read: the engine has not answered.' });
    r.world.hangs.clear();
    r.world.late.shift()!();
    await r.pass(0);
    expect(r.written).toHaveLength(1);
    await r.pass(1000);
    expect(r.last()).toMatchObject({ selection: { components: { x: 1 } }, error: null });
    r.writer.dispose();
  });

  it('asks at once for a changed input, and a new source starts afresh', async () => {
    const r = rig();
    r.world.hangs.add(1);
    r.set();
    await r.pass(1500);

    r.set({ selection: id(2) });
    await r.pass(300);
    expect(r.named()).toBe(2);
    r.world.values.set(2, { x: 9 });
    r.set({ source: 'another client' });
    await r.pass(1300);

    expect(r.last()).toMatchObject({ selection: { components: { x: 9 } } });
    const reads = r.reads();
    await r.pass(2000);
    expect(r.reads()).toBeGreaterThan(reads);
    r.writer.dispose();
  });

  it('writes during Play only when the entity goes or comes back', async () => {
    const r = rig();
    r.set();
    await r.pass(300);
    r.set({ mode: 'play' });
    await r.pass(300);
    expect(r.written).toHaveLength(2);

    for (let x = 0; x < 10; x += 1) {
      r.world.values.set(1, { x: 10 + x });
      await r.pass(1000);
    }
    expect(r.written).toHaveLength(2);
    r.world.values.delete(1);
    await r.pass(1000);
    expect(r.written).toHaveLength(3);
    r.world.values.set(1, { x: 3 });
    await r.pass(1000);
    expect(r.written).toHaveLength(4);

    r.set({ mode: 'edit' });
    await r.pass(300);
    expect(r.written).toHaveLength(5);
    r.writer.dispose();
  });

  it('writes one at a time, and of the texts that wait only the newest', async () => {
    const r = rig();
    r.world.slow = true;
    r.set();
    await r.pass(300);
    r.set({ selection: id(2) });
    await r.pass(300);
    r.set({ selection: id(1) });
    await r.pass(300);
    r.set({ selection: id(2) });
    await r.pass(300);

    while (r.finish.length > 0) {
      r.finish.shift()!();
      await r.pass(0);
    }

    expect(r.mostWriting()).toBe(1);
    expect(r.written.map((w) => (w.file.selection as ContextSelection).id.index)).toEqual([1, 2]);
    r.writer.dispose();
  });

  it('tells a failed write once, and again after a good one in between', async () => {
    const r = rig();
    r.world.failing = true;
    r.set();
    await r.pass(300);
    await r.pass(2000);
    expect(r.told).toEqual(["The terminals' context file could not be written: disk full"]);

    r.world.failing = false;
    await r.pass(1000);
    // The same text as the one that failed.
    expect(r.named()).toBe(1);
    r.world.failing = true;
    r.set({ selection: id(2) });
    await r.pass(300);

    expect(r.told).toHaveLength(2);
    r.writer.dispose();
  });

  it('leaves the old project a last word, and writes it before that project is chosen again', async () => {
    const r = rig();
    r.set();
    await r.pass(300);
    r.world.slow = true;
    r.set({ selection: id(2) });
    await r.pass(300);

    r.set({ projectDir: '/b' });
    await r.pass(300);
    r.set({ projectDir: '/a' });
    await r.pass(300);
    while (r.finish.length > 0) {
      r.finish.shift()!();
      await r.pass(0);
    }

    const toA = r.written.filter((w) => w.dir === '/a').map((w) => w.file);
    expect(toA.at(-1)).toMatchObject({ selection: { id: id(2) }, error: null });
    expect(r.written.filter((w) => w.dir === '/b').at(-1)!.file).toEqual({
      view: 'level-designer',
      scenePath: null,
      selection: null,
      pointer: null,
      voxel: null,
      artDirector: null,
      lighter: null,
      camera: null,
      error: ELSEWHERE,
    });
    r.writer.dispose();
  });

  it('says nothing when the last word cannot be written', async () => {
    const r = rig();
    r.set();
    await r.pass(300);
    r.world.failing = true;

    r.set({ projectDir: '' });
    await r.pass(300);

    expect(r.told).toEqual([]);
    r.writer.dispose();
  });

  it('is quiet once disposed of', async () => {
    const r = rig();
    r.set();
    r.writer.dispose();

    await r.pass(5000);

    expect(r.written).toEqual([]);
    expect(vi.getTimerCount()).toBe(0);
  });
});
