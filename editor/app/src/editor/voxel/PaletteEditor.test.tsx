// @vitest-environment jsdom
import { act, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it } from 'vitest';
import { paletteEntry, parseVoxelDoc } from './doc';
import { setPaletteColor, setPaletteMaterial } from './edit';
import { PaletteEditor } from './PaletteEditor';

const MODELS = import.meta.glob('../../../fixtures/stage/scenes/voxels/*.voxel.yaml', {
  query: '?raw',
  import: 'default',
  eager: true,
}) as Record<string, string>;

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

/** The editor over a file text, writing through `edit.ts` as the view does. */
function mount(source: string, glyph: string) {
  const file = { text: source, edits: 0 };
  const outside = { replace: (_next: string): void => {}, disable: (_off: boolean): void => {} };
  function Harness() {
    const [text, setText] = useState(source);
    const [disabled, setDisabled] = useState(false);
    outside.replace = (next) => {
      file.text = next;
      setText(next);
    };
    outside.disable = setDisabled;
    const entry = paletteEntry(parseVoxelDoc(text), glyph)!;
    const write = (result: ReturnType<typeof setPaletteColor>): void => {
      if (result.ok && result.edit.splices.length > 0) {
        file.edits += 1;
        file.text = result.edit.source;
        setText(result.edit.source);
      }
    };
    return (
      <PaletteEditor
        entry={entry}
        disabled={disabled}
        onColor={(rgb) => write(setPaletteColor(parseVoxelDoc(file.text), glyph, [...rgb, null]))}
        onMaterial={(field, value) => write(setPaletteMaterial(parseVoxelDoc(file.text), glyph, field, value))}
        onJudgeUnderNight={null}
      />
    );
  }
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  act(() => root.render(<Harness />));
  return {
    file,
    /** Another writer changes the file: the session hands the editor the new text. */
    replace: (next: string) => act(() => outside.replace(next)),
    disable: (off: boolean) => act(() => outside.disable(off)),
    inputs: (type: string) => [...host.querySelectorAll<HTMLInputElement>(`input[type="${type}"]`)],
    unmount: () => {
      act(() => root.unmount());
      host.remove();
    },
  };
}

function fire(element: HTMLElement, type: string, init: object = {}): void {
  const Kind = type.startsWith('key') ? KeyboardEvent : Event;
  act(() => {
    element.dispatchEvent(new Kind(type, { bubbles: true, ...init }));
  });
}

/** Sets a value the way a user does, past React's own value tracking. */
function input(element: HTMLInputElement, value: string): void {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(element, value);
  fire(element, 'input');
}

describe('looking at a palette entry writes nothing', () => {
  it('opens and leaves every colour and slider of every fixture', () => {
    for (const source of Object.values(MODELS)) {
      for (const { glyph } of parseVoxelDoc(source).palette) {
        const view = mount(source, glyph);
        for (const box of view.inputs('color')) {
          fire(box, 'focusin');
          fire(box, 'focusout');
        }
        for (const track of view.inputs('range')) {
          fire(track, 'pointerdown');
          fire(track, 'pointerup');
          fire(track, 'keyup', { key: 'Tab' });
          fire(track, 'focusout');
        }
        expect(view.file.text, glyph).toBe(source);
        expect(view.file.edits).toBe(0);
        view.unmount();
      }
    }
  });
});

const SOURCE = `voxel: 1
name: swatch
size: [1, 1, 1]
palette:
  a:
    color:
      - 0.15
      - 0.2
      - 0.95
      - 1.0
    roughness: 0.725
layers:
  - - a
`;

describe('a colour box gesture', () => {
  it('is one edit of one channel for red moved one step', () => {
    const view = mount(SOURCE, 'a');
    const [box] = view.inputs('color');
    const green = box.value.slice(3);
    const red = (Number.parseInt(box.value.slice(1, 3), 16) + 1).toString(16).padStart(2, '0');
    fire(box, 'focusin');
    input(box, `#${red}${green}`);
    fire(box, 'focusout');
    expect(view.file.edits).toBe(1);
    expect(view.file.text.split('\n').filter((line, i) => line !== SOURCE.split('\n')[i])).toHaveLength(1);
    view.unmount();
  });

  it('leaves the file byte-identical for red moved and moved back, without a focus', () => {
    const view = mount(SOURCE, 'a');
    const [box] = view.inputs('color');
    const opened = box.value;
    input(box, `#ff${opened.slice(3)}`);
    input(box, opened);
    fire(box, 'focusout');
    expect(view.file.text).toBe(SOURCE);
    view.unmount();
  });
});

describe('a material slider', () => {
  it('writes an arrow key once', () => {
    const view = mount(SOURCE, 'a');
    const [track] = view.inputs('range').filter((t) => t.getAttribute('aria-label')!.startsWith('roughness'));
    fire(track, 'keydown', { key: 'ArrowRight' });
    input(track, '0.74');
    fire(track, 'keyup', { key: 'ArrowRight' });
    expect(view.file.edits).toBe(1);
    expect(view.file.text).toContain('roughness: 0.74');
    view.unmount();
  });
});

describe('a gesture over a value another writer changed', () => {
  const theirs = SOURCE.replace('- 0.15', '- 0.5').replace('roughness: 0.725', 'roughness: 0.3');

  it('writes nothing at the blur of a colour box that kept the focus', () => {
    const view = mount(SOURCE, 'a');
    const [box] = view.inputs('color');
    fire(box, 'focusin');
    input(box, `#ff${box.value.slice(3)}`);
    view.replace(theirs);
    fire(box, 'focusout');
    expect(view.file.text).toBe(theirs);
    view.unmount();
  });

  it('forgets a colour discarded by a reload under a conflict', () => {
    const view = mount(SOURCE, 'a');
    const [box] = view.inputs('color');
    fire(box, 'focusin');
    input(box, `#ff${box.value.slice(3)}`);
    view.disable(true);
    view.replace(theirs);
    view.disable(false);
    fire(box, 'focusin');
    fire(box, 'focusout');
    expect(view.file.text).toBe(theirs);
    view.unmount();
  });

  it('drops a live slider gesture', () => {
    const view = mount(SOURCE, 'a');
    const [track] = view.inputs('range').filter((t) => t.getAttribute('aria-label')!.startsWith('roughness'));
    fire(track, 'pointerdown');
    input(track, '0.9');
    view.replace(theirs);
    fire(track, 'pointerup');
    fire(track, 'focusout');
    expect(view.file.text).toBe(theirs);
    expect(track.value).toBe('0.3');
    view.unmount();
  });
});
