// @vitest-environment jsdom
import { describe, expect, it } from 'vitest';
import { keysHeldBack, objectKeyAction } from './object-keys';

const press = (key: string, more: Partial<KeyboardEvent> = {}) => ({
  key,
  ctrlKey: false,
  metaKey: false,
  altKey: false,
  shiftKey: false,
  repeat: false,
  defaultPrevented: false,
  target: document.body,
  ...more,
});

describe('objectKeyAction', () => {
  it('deletes on Delete, and on Backspace only on macOS', () => {
    expect(objectKeyAction(press('Delete'), false)).toBe('delete');
    expect(objectKeyAction(press('Backspace'), false)).toBeNull();
    expect(objectKeyAction(press('Backspace'), true)).toBe('delete');
  });

  it('duplicates on Ctrl+D, or Cmd+D on macOS', () => {
    expect(objectKeyAction(press('d', { ctrlKey: true }), false)).toBe('duplicate');
    expect(objectKeyAction(press('d', { metaKey: true }), true)).toBe('duplicate');
    expect(objectKeyAction(press('d'), false)).toBeNull();
    expect(objectKeyAction(press('d', { ctrlKey: true }), true)).toBeNull();
  });

  it('stays out of typing, held keys and keys already taken', () => {
    expect(objectKeyAction(press('Delete', { target: document.createElement('input') }), false)).toBeNull();
    expect(objectKeyAction(press('Delete', { repeat: true }), false)).toBeNull();
    expect(objectKeyAction(press('Delete', { defaultPrevented: true }), false)).toBeNull();
  });
});

describe('keysHeldBack', () => {
  const pointer = (type: string, buttons = 0) => window.dispatchEvent(new MouseEvent(type, { buttons }));

  it('holds the keys back while a pointer is held, as for a drag', () => {
    expect(keysHeldBack()).toBe(false);
    pointer('pointerdown', 1);
    expect(keysHeldBack()).toBe(true);
    pointer('pointerup');
    expect(keysHeldBack()).toBe(false);
  });

  it('holds them back while the project or scene list is open', () => {
    for (const name of ['project-switcher-popover', 'scene-picker-popover']) {
      const popover = document.body.appendChild(document.createElement('div'));
      popover.className = name;
      expect(keysHeldBack()).toBe(true);
      popover.remove();
    }
  });
});
