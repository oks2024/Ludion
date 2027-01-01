// @vitest-environment jsdom
// A control left focused or held while the value changes elsewhere must not write the old one back.

import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { describe, expect, it } from 'vitest';
import { DraftInput, RangeInput } from './FieldWidgets';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function mount<P>(draw: (props: P) => React.ReactNode, first: P) {
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const show = (props: P) => act(() => root.render(draw(props)));
  show(first);
  return {
    show,
    input: () => host.querySelector('input')!,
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

function input(element: HTMLInputElement, value: string): void {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(element, value);
  fire(element, 'input');
}

describe('a text box', () => {
  const box = () => {
    const sent: string[] = [];
    const view = mount<string>(
      (text: string) => <DraftInput name="x" className="field-input" text={text} onCommit={(draft) => void sent.push(draft)} />,
      '1',
    );
    return { sent, view };
  };

  it('writes nothing when it was only focused while the value changed', () => {
    const { sent, view } = box();
    fire(view.input(), 'focusin');
    view.show('2');
    fire(view.input(), 'focusout');
    expect(sent).toEqual([]);
    view.unmount();
  });

  it('writes nothing for text typed and typed back while the value changed', () => {
    const { sent, view } = box();
    fire(view.input(), 'focusin');
    input(view.input(), '15');
    view.show('2');
    input(view.input(), '1');
    fire(view.input(), 'focusout');
    expect(sent).toEqual([]);
    view.unmount();
  });

  it('keeps and writes what is being typed', () => {
    const { sent, view } = box();
    fire(view.input(), 'focusin');
    input(view.input(), '15');
    view.show('2');
    expect(view.input().value).toBe('15');
    fire(view.input(), 'focusout');
    expect(sent).toEqual(['15']);
    view.unmount();
  });
});

describe('a held slider', () => {
  const slider = () => {
    const sent: number[] = [];
    const view = mount<number>(
      (value: number) => (
        <RangeInput
          range={{ min: 0, max: 1, hardMin: 0, hardMax: 1 }}
          integer={false}
          label="x"
          value={value}
          send={(next) => sent.push(next)}
        />
      ),
      0.1,
    );
    return { sent, view };
  };

  it('writes nothing at release over a value changed elsewhere', () => {
    const { sent, view } = slider();
    fire(view.input(), 'pointerdown');
    input(view.input(), '0.9');
    view.show(0.5);
    fire(view.input(), 'pointerup');
    fire(view.input(), 'focusout');
    expect(sent).toEqual([0.9]);
    expect(view.input().value).toBe('0.5');
    view.unmount();
  });

  it('goes on through its own value coming back from the engine', () => {
    const { sent, view } = slider();
    fire(view.input(), 'pointerdown');
    input(view.input(), '0.9');
    view.show(Math.fround(0.9));
    fire(view.input(), 'pointerup');
    expect(sent).toEqual([0.9, 0.9]);
    view.unmount();
  });
});
