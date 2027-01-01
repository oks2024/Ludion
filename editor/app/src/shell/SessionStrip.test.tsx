// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import type { ServerHello } from '@ludion/protocol';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import type { EditorMode } from '../App';
import { FieldWidget } from '../viewer/FieldWidgets';
import { SessionStrip } from './SessionStrip';
import type { Settled } from './settleWrites';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const PAUSED = 'Paused during Play. Press Edit to go back to the scene as it was.';
const nothing = (): void => {};

describe('SessionStrip', () => {
  let host: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    host = document.body.appendChild(document.createElement('div'));
    root = createRoot(host);
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
  });

  const presses: string[] = [];
  const show = (
    mode: EditorMode,
    pausedInPlay: boolean,
    history: { historyCut?: boolean; canUndo?: boolean; changing?: boolean } = {},
  ): void => {
    act(() =>
      root.render(
        <SessionStrip
          hello={{ schema_hash: 'abcdef0123' } as ServerHello}
          url="ws://a"
          sceneRoot=""
          onLoadScene={async () => {}}
          onDisconnect={nothing}
          onLeaveScene={async () => true}
          mode={mode}
          pausedInPlay={pausedInPlay}
          changing={history.changing ?? false}
          onPlay={() => presses.push('play')}
          onEdit={() => presses.push('edit')}
          dirty={false}
          savePath="level.yaml"
          canSave
          saveTitle={undefined}
          conflict={false}
          onSave={nothing}
          onSettle={async () => 'settled' as const}
          onReload={nothing}
          canUndo={history.canUndo ?? false}
          historyCut={history.historyCut ?? false}
          canRedo={false}
          onUndo={nothing}
          onRedo={nothing}
          onError={nothing}
        />,
      ),
    );
  };
  const edit = (): HTMLButtonElement =>
    [...host.querySelectorAll('button')].find((button) => button.textContent === 'Edit')!;

  it('marks Play and Edit while a change between them is under way, and takes no press', () => {
    show('play', false, { changing: true });
    const buttons = [...host.querySelectorAll<HTMLButtonElement>('.segmented button')];
    expect(buttons.map((b) => b.getAttribute('aria-disabled'))).toEqual(['true', 'true']);
    // Not `disabled`: that would drop the focus, which the question of Edit gives back to its button.
    expect(buttons.map((b) => b.disabled)).toEqual([false, false]);
    act(() => buttons[0]!.focus());
    for (const button of buttons) act(() => button.click());
    expect(presses).toEqual([]);
    expect(document.activeElement).toBe(buttons[0]);

    show('play', false);
    expect(buttons.map((b) => b.getAttribute('aria-disabled'))).toEqual([null, null]);
    for (const button of buttons) act(() => button.click());
    expect(presses).toEqual(['edit', 'play']);
  });

  it('says that a paused game is still in Play, and does not show Edit pressed', () => {
    show('edit', true);
    expect(host.textContent).toContain(PAUSED);
    expect(edit().className).not.toContain('active');
  });

  it('shows Edit pressed and says nothing otherwise', () => {
    show('edit', false);
    expect(host.textContent).not.toContain(PAUSED);
    expect(edit().className).toContain('active');
    show('play', false);
    expect(host.textContent).not.toContain(PAUSED);
  });

  it('says on the disabled Undo that older steps are gone', () => {
    const undo = (): HTMLButtonElement => host.querySelector<HTMLButtonElement>('.btn-group button')!;
    show('edit', false, { historyCut: true });
    expect(undo().disabled).toBe(true);
    expect(undo().title).toBe('Older steps are no longer available.');
    show('edit', false, { historyCut: true, canUndo: true });
    expect(undo().title).toBe('Undo');
    show('edit', false);
    expect(undo().title).toBe('Undo');
  });
});

const NOT_VALID = 'Not saved: `x` holds something that is not valid. Correct it, or press Escape in it.';

describe('saving and playing beside a field', () => {
  let host: HTMLDivElement;
  let root: Root;
  const log: string[] = [];
  const answers: ((settled: Settled) => void)[] = [];

  beforeEach(() => {
    host = document.body.appendChild(document.createElement('div'));
    root = createRoot(host);
    log.length = 0;
    answers.length = 0;
    const field = { kind: 'number', path: ['x'], label: 'x', integer: false, wide: false, range: null } as const;
    act(() =>
      root.render(
        <>
          <SessionStrip
            hello={{ schema_hash: 'abcdef0123' } as ServerHello}
            url="ws://a"
            sceneRoot=""
            onLoadScene={async () => {}}
            onDisconnect={nothing}
            onLeaveScene={async () => true}
            mode="edit"
            pausedInPlay={false}
            changing={false}
            onEdit={nothing}
            dirty={false}
            savePath="level.yaml"
            canSave
            saveTitle={undefined}
            conflict
            onPlay={() => log.push('play')}
            onSave={(force) => log.push(force ? 'overwrite' : 'save')}
            onSettle={() => {
              log.push('wait');
              return new Promise<Settled>((resolve) => answers.push(resolve));
            }}
            onReload={nothing}
            canUndo={false}
            canRedo={false}
            historyCut={false}
            onUndo={nothing}
            onRedo={nothing}
            onError={(d) => log.push(d === null ? 'clear' : d.message)}
          />
          <FieldWidget field={field} value={4} commit={(_, v) => log.push(`set ${String(v)}`)} />
          <textarea />
          <div data-own-engine>
            <FieldWidget field={{ ...field, label: 'own', path: ['own'] }} value={1} commit={(_, v) => log.push(`own ${String(v)}`)} />
          </div>
        </>,
      ),
    );
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
  });

  const box = (): HTMLInputElement => host.querySelector<HTMLInputElement>('input.field-input')!;
  const type = (text: string): void =>
    act(() => {
      box().focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(box(), text);
      box().dispatchEvent(new Event('input', { bubbles: true }));
    });
  /** Presses Ctrl+S on `target` and says whether the browser's own save was stopped. */
  const ctrlS = async (target: Element = document.activeElement!): Promise<boolean> => {
    const event = new KeyboardEvent('keydown', { key: 's', ctrlKey: true, bubbles: true, cancelable: true });
    await act(async () => void target.dispatchEvent(event));
    return event.defaultPrevented;
  };
  const answer = (settled: Settled = 'settled') => act(async () => answers.shift()!(settled));

  it('commits the field, waits for the answer, then saves', async () => {
    type('2.5');

    expect(await ctrlS()).toBe(true);
    expect(log).toEqual(['set 2.5', 'wait']);
    await answer();

    expect(log).toEqual(['set 2.5', 'wait', 'save']);
  });

  it.each([
    ['unanswered', 'Not saved: the engine has not answered the last edit.'],
    ['refused', 'Not saved: the engine refused the last edit.'],
    ['replaced', 'Not saved: the scene was replaced meanwhile.'],
  ] as const)('saves nothing when the wait says %s, and says why', async (settled, words) => {
    type('2.5');
    await ctrlS();

    await answer(settled);

    expect(log).toEqual(['set 2.5', 'wait', words]);
  });

  it('saves nothing from a rejected field, and gives it the focus back', async () => {
    type('1,5');

    expect(await ctrlS()).toBe(true);

    expect(log).toEqual([NOT_VALID]);
    expect(document.activeElement).toBe(box());
    expect(box().value).toBe('1,5');
  });

  it('saves once for a second press during the wait', async () => {
    type('2.5');
    await ctrlS();

    await ctrlS(document.body);
    await answer();

    expect(log).toEqual(['set 2.5', 'wait', 'save']);
  });

  it('does not save after a later press found the field invalid', async () => {
    type('2.5');
    await ctrlS();
    type('1,5');

    await ctrlS();
    await answer();

    expect(log).toEqual(['set 2.5', 'wait', NOT_VALID]);
  });

  it('leaves a text field without the mark alone', async () => {
    const other = host.querySelector('textarea')!;

    expect(await ctrlS(other)).toBe(false);

    expect(log).toEqual([]);
  });

  const control = (label: string): HTMLButtonElement =>
    [...host.querySelectorAll('button')].find((b) => (b.querySelector('.label') ?? b).textContent === label)!;
  /** A press of the mouse: it moves the focus unless the button says no, and then clicks. */
  const press = async (label: string): Promise<void> => {
    const button = control(label);
    await act(async () => {
      const down = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
      if (button.dispatchEvent(down)) (document.activeElement as HTMLElement).blur();
    });
    await act(async () => button.click());
  };

  it.each([
    ['Save', 'save'],
    ['Keep mine', 'overwrite'],
  ])('commits the field and waits before %s', async (label, sent) => {
    type('2.5');

    await press(label);
    expect(log).toEqual(['set 2.5', 'wait']);
    await answer();

    expect(log).toEqual(['set 2.5', 'wait', sent]);
  });

  it.each(['Save', 'Keep mine'])('sends nothing on %s beside a text that is not valid, and goes to it', async (label) => {
    type('1,5');
    act(() => box().blur());

    await press(label);

    expect(log).toEqual([NOT_VALID]);
    expect(document.activeElement).toBe(box());
    expect(box().value).toBe('1,5');
  });

  it('does not save from elsewhere on the page either', async () => {
    type('1,5');
    act(() => box().blur());

    await ctrlS(document.body);

    expect(log).toEqual([NOT_VALID]);
    expect(document.activeElement).toBe(box());
  });

  it('does not play beside a text that is not valid, and keeps it', async () => {
    type('1,5');

    await press('Play');

    expect(log).toEqual([NOT_VALID.replace('Not saved', 'Not played')]);
    expect(document.activeElement).toBe(box());
    expect(box().value).toBe('1,5');
  });

  it('plays otherwise', async () => {
    await press('Play');

    expect(log).toEqual(['play']);
  });

  it('applies a field of a view with an engine of its own, and saves nothing', async () => {
    const own = host.querySelector<HTMLInputElement>('[data-own-engine] input')!;
    act(() => {
      own.focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(own, '3');
      own.dispatchEvent(new Event('input', { bubbles: true }));
    });

    expect(await ctrlS(own)).toBe(true);

    expect(log).toEqual(['own 3']);
  });
});
