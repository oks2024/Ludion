// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FieldWidget } from './FieldWidgets';
import type { FieldDescriptor } from './inspect-fields';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const number = (integer = false, range: { min: number; max: number } | null = null): FieldDescriptor => ({
  kind: 'number',
  path: ['x'],
  label: 'x',
  integer,
  wide: false,
  range: range === null ? null : { ...range, hardMin: null, hardMax: null },
});

const json: FieldDescriptor = { kind: 'json', path: ['x'], label: 'x' };

describe('a field with a text box', () => {
  let host: HTMLDivElement;
  let root: Root;
  const commit = vi.fn();

  beforeEach(() => {
    host = document.body.appendChild(document.createElement('div'));
    root = createRoot(host);
    commit.mockClear();
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
  });

  const show = (field: FieldDescriptor, value: unknown): void =>
    act(() => root.render(<FieldWidget field={field} value={value} commit={commit} />));
  const box = (): HTMLInputElement => host.querySelector<HTMLInputElement>('input[type="text"], textarea')!;
  const type = (text: string): void =>
    act(() => {
      const element = box();
      element.focus();
      const prototype = element instanceof HTMLTextAreaElement ? HTMLTextAreaElement : HTMLInputElement;
      Object.getOwnPropertyDescriptor(prototype.prototype, 'value')!.set!.call(element, text);
      element.dispatchEvent(new Event('input', { bubbles: true }));
    });
  const focus = (): void => act(() => box().focus());
  const blur = (): void => act(() => box().blur());
  const escape = (): void =>
    act(() => void box().dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
  const problem = (): string | undefined => host.querySelector('.field-problem')?.textContent ?? undefined;

  it.each([
    ['a comma', false, '1,5', 'Not a number: "1,5". Use a point, as in 1.5.'],
    ['a word', false, 'ten', 'Not a number: "ten".'],
    ['a fraction in an integer field', true, '1.5', 'A whole number is needed.'],
    ['an empty box', false, '', 'A number is needed.'],
  ])('keeps %s and says what is wrong', (_, integer, draft, message) => {
    show(number(integer), 4);

    type(draft);
    blur();

    expect(box().value).toBe(draft);
    expect(box().getAttribute('aria-invalid')).toBe('true');
    expect(problem()).toBe(message);
    expect(commit).not.toHaveBeenCalled();
    show(number(integer), 4);
    expect(box().value).toBe(draft);
  });

  it('drops the message on typing, and restores the value on Escape', () => {
    show(number(), 4);
    type('1,5');
    blur();

    type('1,55');
    expect(problem()).toBeUndefined();
    expect(box().hasAttribute('aria-invalid')).toBe(false);
    blur();
    focus();
    escape();

    expect(box().value).toBe('4');
    expect(problem()).toBeUndefined();
    expect(commit).not.toHaveBeenCalled();
  });

  it('commits a good draft after a rejected one', () => {
    show(number(), 4);
    type('1,5');
    blur();

    type('1.5');
    blur();

    expect(commit.mock.calls).toEqual([[['x'], 1.5]]);
    expect(problem()).toBeUndefined();
  });

  it('keeps JSON that does not parse, and says why below it', () => {
    show(json, { a: 1 });

    type('{"a": ');
    blur();

    expect(box().value).toBe('{"a": ');
    expect(box().getAttribute('aria-invalid')).toBe('true');
    expect(problem()).toMatch(/^invalid JSON: /);
    expect(commit).not.toHaveBeenCalled();
  });

  it('keeps the slider’s typed box open while its text is rejected', () => {
    show(number(false, { min: 0, max: 10 }), 4);
    act(() => host.querySelector<HTMLButtonElement>('button.field-readout')!.click());

    type('1,5');
    blur();

    expect(box().value).toBe('1,5');
    expect(box().getAttribute('aria-invalid')).toBe('true');
    focus();
    escape();
    expect(host.querySelector('button.field-readout')?.textContent).toBe('4');
  });

  it('sends nothing from a box nobody typed in, and shows the present value', () => {
    show(number(), 4);
    focus();

    show(number(), 7);
    blur();

    expect(commit).not.toHaveBeenCalled();
    expect(box().value).toBe('7');
  });

  it('hands over a corrected text even when it is the one the box began with', () => {
    show(number(), 1);
    type('1,5');
    blur();
    show(number(), 3);

    type('1');
    blur();

    expect(commit.mock.calls).toEqual([[['x'], 1]]);
  });

  it('sends nothing after typing back what the box held', () => {
    show(number(), 4);
    focus();
    show(number(), 7);

    type('40');
    type('4');
    blur();

    expect(commit).not.toHaveBeenCalled();
    expect(box().value).toBe('7');
  });

  it('sends what was typed over a value that changed meanwhile', () => {
    show(number(), 4);
    type('5');

    show(number(), 7);
    blur();

    expect(commit.mock.calls).toEqual([[['x'], 5]]);
  });

  it('marks its box as one that commits when it is left', () => {
    show(number(), 4);
    expect(box().hasAttribute('data-commits-on-blur')).toBe(true);
    show(json, 1);
    expect(box().hasAttribute('data-commits-on-blur')).toBe(true);
  });
});

describe('the name a field carries', () => {
  const named = (field: FieldDescriptor, value: unknown): string[] => {
    const host = document.body.appendChild(document.createElement('div'));
    const root = createRoot(host);
    act(() => root.render(<FieldWidget field={field} value={value} commit={() => {}} />));
    // A slider's box is there only while it is typed in.
    act(() => host.querySelector<HTMLButtonElement>('button.field-readout')?.click());
    const names = [...host.querySelectorAll<HTMLElement>('[data-commits-on-blur]')].map((e) => e.dataset.field!);
    act(() => root.unmount());
    host.remove();
    return names;
  };

  it('is its path, with the index of an entry, and the label of a slider', () => {
    const vector = { kind: 'vector', path: ['size'], label: 'size', integer: false, wide: false, length: 2, color: false, range: null } as const;
    expect(named({ ...number(), path: ['shape', 'radius'] }, 1)).toEqual(['shape.radius']);
    expect(named(vector, [1, 2])).toEqual(['size[0]', 'size[1]']);
    expect(named(number(false, { min: 0, max: 2 }), 1)).toEqual(['x']);
  });
});
