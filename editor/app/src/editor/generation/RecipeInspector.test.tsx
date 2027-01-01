// @vitest-environment jsdom
import { act, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it } from 'vitest';
import { parseRecipeDoc } from './doc';
import { setNumber, setText as setText_ } from './edit';
import { RecipeInspector } from './RecipeInspector';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SOURCE = 'seed: 300\ncount: 8\ninputs:\n  Latent:\n    height: 720\n    text: "a cat"\n';

const mounted: (() => void)[] = [];

// Here, so that a test that fails leaves no form behind to draw after the environment is gone.
afterEach(() => {
  for (const unmount of mounted.splice(0)) unmount();
});

function mount() {
  const writes: string[] = [];
  let source = SOURCE;
  let redraw = (_: string): void => {};
  function Form() {
    const [text, setText] = useState(SOURCE);
    redraw = setText;
    return (
      <RecipeInspector
        doc={parseRecipeDoc(text)}
        onNumber={(pointer, value) => {
          const edit = setNumber(parseRecipeDoc(source), pointer, value);
          if (edit.splice !== null) writes.push((source = edit.source));
          setText(source);
        }}
        onText={(pointer, value) => {
          const edit = setText_(parseRecipeDoc(source), pointer, value);
          if (edit.splice !== null) writes.push((source = edit.source));
          setText(source);
        }}
      />
    );
  }
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  mounted.push(() => {
    act(() => root.unmount());
    host.remove();
  });
  act(() => root.render(<Form />));
  const box = (label: string) => host.querySelector<HTMLInputElement>(`[aria-label="${label}"]`)!;
  const prompt = () => host.querySelector('textarea')!;
  // What the session does when it adopts the disk: a poll on a clean file, or Reload.
  const onDisk = (next: string) => act(() => redraw((source = next)));
  return { writes, box, prompt, onDisk, source: () => source };
}

function type(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
  act(() => {
    setter.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

const fire = (input: HTMLInputElement, event: Event) => act(() => void input.dispatchEvent(event));
const leave = (input: HTMLInputElement) => fire(input, new FocusEvent('focusout', { bubbles: true }));

describe('RecipeInspector', () => {
  it('writes nothing for a control that is only looked at', () => {
    const { writes, box } = mount();
    const height = box('Latent height');
    expect(height.type).toBe('text');
    leave(height);
    const count = box('run count');
    expect(count.type).toBe('range');
    fire(count, new MouseEvent('pointerdown', { bubbles: true }));
    fire(count, new MouseEvent('pointerup', { bubbles: true }));
    fire(count, new KeyboardEvent('keyup', { bubbles: true, key: 'Tab' }));
    leave(count);
    expect(writes).toEqual([]);
  });

  it('writes an arrow key on a slider once', () => {
    const { writes, box } = mount();
    const count = box('run count');
    type(count, '9');
    fire(count, new KeyboardEvent('keyup', { bubbles: true, key: 'ArrowRight' }));
    leave(count);
    expect(writes).toHaveLength(1);
    expect(writes[0]).toContain('count: 9');
  });

  it('writes nothing for an emptied number box, and shows the old value again', () => {
    const { writes, box } = mount();
    const seed = box('run seed');
    type(seed, '');
    expect(seed.value).toBe('');
    expect(writes).toEqual([]);
    leave(seed);
    expect(seed.value).toBe('300');
    expect(writes).toEqual([]);
  });

  it('puts the old number back when an entry is left unfinished', () => {
    const { box, source } = mount();
    const seed = box('run seed');
    type(seed, '41');
    type(seed, '');
    leave(seed);
    expect(source()).toBe(SOURCE);
  });

  it('is a text box for a whole number from the start, so typing never changes its type', () => {
    const { box, source } = mount();
    const seed = box('run seed');
    let typed = '';
    for (const digit of '18446744073709551615') {
      expect(seed.type).toBe('text');
      type(seed, (typed += digit));
    }
    expect(source()).toContain('seed: 18446744073709551615\n');
  });

  it('drops a saved entry when the disk changes under it', () => {
    const { box, onDisk, source } = mount();
    const seed = box('run seed');
    type(seed, '41');
    const agent = source().replace('seed: 41', 'seed: 500');
    onDisk(agent);
    expect(seed.value).toBe('500');
    leave(seed);
    expect(source()).toBe(agent);
  });

  it('drops an unfinished entry when a reload replaces the file', () => {
    const { box, onDisk, source } = mount();
    const seed = box('run seed');
    type(seed, '41');
    type(seed, '');
    const disk = SOURCE.replace('seed: 300', 'seed: 500');
    onDisk(disk);
    expect(seed.value).toBe('500');
    leave(seed);
    expect(source()).toBe(disk);
    // A value that comes back later does not revive the entry.
    onDisk(disk.replace('seed: 500', 'seed: 41'));
    expect(seed.value).toBe('41');
  });

  it('keeps the disk text of a prompt that changes under the focus', () => {
    const { prompt, onDisk, source } = mount();
    const disk = SOURCE.replace('a cat', 'a dog');
    onDisk(disk);
    expect(prompt().value).toBe('a dog');
    fire(prompt() as unknown as HTMLInputElement, new FocusEvent('focusout', { bubbles: true }));
    expect(source()).toBe(disk);
  });
});
