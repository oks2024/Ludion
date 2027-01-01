// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest';
import { notValid, rejectedField } from './rejectedFields';

const page = (html: string): void => void (document.body.innerHTML = html);

describe('a field that holds text which is not valid', () => {
  afterEach(() => page(''));

  it('is the first one of the page, with its name', () => {
    page(`
      <input data-commits-on-blur data-field="a">
      <input aria-invalid="true">
      <input data-commits-on-blur data-field="b" aria-invalid="true">
      <input data-commits-on-blur data-field="c" aria-invalid="true">
    `);
    expect(rejectedField()?.name).toBe('b');
    expect(rejectedField()?.element).toBe(document.querySelector('[data-field="b"]'));
  });

  it('is not one of a view that edits an engine of its own', () => {
    page(`<div data-own-engine><input data-commits-on-blur data-field="b" aria-invalid="true"></div>`);
    expect(rejectedField()).toBeNull();
  });

  it('is named in the words, when it has a name', () => {
    expect(notValid('Not saved', 'intensity')).toBe(
      'Not saved: `intensity` holds something that is not valid. Correct it, or press Escape in it.',
    );
    expect(notValid('Not played', '')).toBe(
      'Not played: a field holds something that is not valid. Correct it, or press Escape in it.',
    );
  });
});
