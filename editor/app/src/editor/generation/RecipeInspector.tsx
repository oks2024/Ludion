// The recipe inspector: one control per editable value in the open `.gen.yaml`, grouped by the node
// title the override keys on.
//
// IT IS A VIEW OF THE FILE, NOT OF A SCHEMA. The entity inspector renders `FieldDescriptor`s derived
// from a component's JSON Schema and commits over the wire; this renders positions in a text document
// and commits by splicing that text. Nothing is shared but the look, so it reuses those stylesheet
// classes and none of the code.
//
// ONLY A CHANGE WRITES. A slider runs on `SliderDrag`, so a press and release, or a focus and blur,
// leave the file alone. A typed box writes each complete number and nothing while the entry is empty
// or unfinished.
//
// A PROMPT COMMITS ON BLUR, NOT PER KEYSTROKE. A prompt is hundreds of characters and nothing
// watches it change, so the throttled write is pure disk churn; the value is reported live (the
// working document is the textarea's value) and committed when focus leaves.

import { useState, type ChangeEvent, type KeyboardEvent } from 'react';
import { SliderDrag, widen, type SliderInstruction } from '../../viewer/slider';
import { controlFor, parseTyped, quantize, type SliderRange } from './controls';
import { numberFromText, type RecipeDoc, type RecipeNumber, type RecipeText } from './doc';
import { formatRecipeNumber } from './edit';

export interface RecipeInspectorProps {
  /** The working document — the inspector redraws from it after every edit. */
  readonly doc: RecipeDoc;
  readonly onNumber: (pointer: string, value: number | bigint, commit: boolean) => void;
  readonly onText: (pointer: string, value: string, commit: boolean) => void;
  /** No host, or an unresolved conflict: every control greys out. */
  readonly disabled?: boolean;
}

interface NumberRowProps {
  field: RecipeNumber;
  group: string;
  disabled: boolean;
  onNumber: RecipeInspectorProps['onNumber'];
}

function NumberRow(props: NumberRowProps) {
  const { field } = props;
  const control = controlFor(field);
  return (
    <div className="field">
      <span className="field-label" title={field.pointer}>
        {field.key}
      </span>
      {control.kind === 'slider' && typeof field.value === 'number' ? (
        <SliderBox {...props} value={field.value} declared={control.range} />
      ) : (
        <TypedBox {...props} step={control.kind === 'number' ? control.step : 1} />
      )}
    </div>
  );
}

/** An entry the file's number does not spell: half typed, or written and still being typed. */
interface Draft {
  readonly text: string;
  /** The number the file holds while this entry is the box's own. */
  readonly expects: number | bigint;
  /** The number from before the first write of this entry, or `null` when nothing was written. */
  readonly opened: number | bigint | null;
}

function TypedBox({ field, group, disabled, onNumber, step }: NumberRowProps & { step: number }) {
  const [draft, setDraft] = useState<Draft | null>(null);
  // Somebody else changed the number (an agent, a reload, another recipe): the entry is over.
  if (draft !== null && draft.expects !== field.value) {
    setDraft(null);
  }

  const finish = (): void => {
    if (draft === null || draft.expects !== field.value) {
      return;
    }
    setDraft(null);
    if (draft.opened !== null) {
      // A complete entry is already written; only an unfinished one has something left to restore.
      onNumber(field.pointer, parseTyped(draft.text) === null ? draft.opened : field.value, true);
    }
  };

  // A browser number box rounds a wide integer when it steps, and changing the type of a box
  // while somebody types in it moves the caret. Whole numbers are therefore text from the start.
  return (
    <input
      type={field.integer ? 'text' : 'number'}
      inputMode={field.integer ? 'numeric' : undefined}
      className="field-input num"
      value={draft?.text ?? String(field.value)}
      step={field.integer ? undefined : step}
      disabled={disabled}
      aria-label={`${group} ${field.key}`}
      onChange={(event: ChangeEvent<HTMLInputElement>) => {
        const text = event.currentTarget.value;
        const typed = parseTyped(text);
        if (typed === null) {
          setDraft({ text, expects: field.value, opened: draft?.opened ?? null });
          return;
        }
        const expects = numberFromText(formatRecipeNumber(typed, field.integer));
        setDraft({ text, expects, opened: draft?.opened ?? field.value });
        onNumber(field.pointer, typed, false);
      }}
      onBlur={finish}
      onKeyDown={(event: KeyboardEvent<HTMLInputElement>) => {
        if (event.key === 'Enter') {
          finish();
        }
      }}
    />
  );
}

function SliderBox({
  field,
  group,
  disabled,
  onNumber,
  value,
  declared,
}: NumberRowProps & { value: number; declared: SliderRange }) {
  const [drag] = useState(() => new SliderDrag());
  // Where the handle is, and what the track was opened on, while a gesture is live.
  const [live, setLive] = useState<{ base: number; handle: number } | null>(null);
  // The travel must hold the value already there, and must not shrink under the pointer.
  const range = widen({ ...declared, hardMin: null, hardMax: null }, live?.base ?? value);
  const snap: SliderRange = { min: range.min, max: range.max, step: declared.step };
  const shown = live?.handle ?? value;

  const apply = (instruction: SliderInstruction): void => {
    const { handle, preview, commit, done } = instruction;
    if (handle !== undefined) {
      setLive((current) => ({ base: current?.base ?? value, handle }));
    }
    if (preview !== undefined) {
      onNumber(field.pointer, preview, false);
    }
    if (commit !== undefined) {
      onNumber(field.pointer, commit, true);
    }
    if (done === true) {
      setLive(null);
    }
  };
  const begin = (): void => drag.begin(value, range, field.integer);
  const end = (event: { currentTarget: { value: string } }): void =>
    apply(drag.end(quantize(Number(event.currentTarget.value), snap)));

  return (
    <div className="field-slider">
      <input
        type="range"
        className="field-range"
        min={range.min}
        max={range.max}
        step={declared.step}
        value={shown}
        disabled={disabled}
        aria-label={`${group} ${field.key}`}
        onPointerDown={begin}
        onChange={(event: ChangeEvent<HTMLInputElement>) => {
          begin();
          apply(drag.move(quantize(Number(event.currentTarget.value), snap), performance.now()));
        }}
        onPointerUp={end}
        onPointerCancel={end}
        onBlur={end}
        onKeyDown={(event: KeyboardEvent<HTMLInputElement>) => {
          if (event.key === 'Escape') {
            apply(drag.escape());
          }
        }}
        onKeyUp={end}
      />
      <span className="field-input field-readout num">{String(shown)}</span>
    </div>
  );
}

function TextRow({
  field,
  group,
  disabled,
  onText,
}: {
  field: RecipeText;
  group: string;
  disabled: boolean;
  onText: RecipeInspectorProps['onText'];
}) {
  return (
    <div className="field-block gen-prompt">
      <span className="field-label" title={field.pointer}>
        {field.key}
        <span className="count">
          <span className="num">{field.value.length}</span> chars
        </span>
      </span>
      <textarea
        className="field-input gen-prompt-input"
        value={field.value}
        rows={6}
        spellCheck={false}
        disabled={disabled}
        readOnly={field.locked !== null}
        aria-label={`${group} ${field.key}`}
        onChange={(event: ChangeEvent<HTMLTextAreaElement>) =>
          onText(field.pointer, event.currentTarget.value, false)
        }
        // The document's own text, not the textarea's: a textarea rewrites line endings, and
        // leaving it is not an edit.
        onBlur={() => onText(field.pointer, field.value, true)}
      />
      {field.locked !== null && <div className="vx-note">{field.locked}</div>}
    </div>
  );
}

export function RecipeInspector({ doc, onNumber, onText, disabled = false }: RecipeInspectorProps) {
  return (
    <div className="component-fields">
      {(doc.seed !== null || doc.count !== null) && (
        <div className="fx-group">
          <div className="fx-group-head">run</div>
          {[doc.seed, doc.count]
            .filter((field): field is RecipeNumber => field !== null)
            .map((field) => (
              <NumberRow
                key={field.pointer}
                field={field}
                group="run"
                disabled={disabled}
                onNumber={onNumber}
              />
            ))}
        </div>
      )}

      {doc.images.length > 0 && (
        <div className="fx-group">
          <div className="fx-group-head">images</div>
          {doc.images.map((image) => (
            <div key={image.name} className="field">
              <span className="field-label">{image.name}</span>
              <span className="field-input gen-readonly" title={image.path}>
                {image.path}
              </span>
            </div>
          ))}
        </div>
      )}

      {doc.nodes.map((node) => (
        <div key={node.title} className="fx-group">
          <div className="fx-group-head">{node.title}</div>
          {node.numbers.map((field) => (
            <NumberRow
              key={field.pointer}
              field={field}
              group={node.title}
              disabled={disabled}
              onNumber={onNumber}
            />
          ))}
          {node.texts.map((field) => (
            <TextRow
              key={field.pointer}
              field={field}
              group={node.title}
              disabled={disabled}
              onText={onText}
            />
          ))}
          {node.refs.map((ref) => (
            <div key={ref.key} className="field">
              <span className="field-label">{ref.key}</span>
              <span className="field-input gen-readonly">images.{ref.image}</span>
            </div>
          ))}
        </div>
      ))}
    </div>
  );
}
