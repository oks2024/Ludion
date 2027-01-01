// The renderer for a `docFields.ts` tree: nested groups, keyed maps, ordered lists, optional blocks,
// and — at every leaf — the editor's one field row.
//
// THE LEAVES ARE THE LEVEL DESIGNER'S ROWS, verbatim (`viewer/Inspector.tsx`'s `FieldRow`). A
// `speed` in a pattern document must look and behave like a `speed` anywhere else in the editor, or
// a human learns that two identical-looking things are different. What this file adds is only what
// a document has and a component does not: the containers.
//
// EVERY CONTROL EMITS A `DocChange`, never a file write. This component holds no state beyond the
// text a human is part-way through typing and a removal waiting to be confirmed; the open document, the
// write and the reload all belong to `PatternEditor`. That is what keeps the whole derivation
// testable without rendering anything.

import { useCallback, useState, type ReactNode } from 'react';
import { DraftInput, type FieldCommit } from '../../viewer/FieldWidgets';
import { valueAtPath, type FieldPath } from '../../viewer/inspect-fields';
import { FieldRow } from '../../viewer/Inspector';
import {
  referenceUses,
  schemaDefault,
  type DocChange,
  type DocListNode,
  type DocMapNode,
  type DocNode,
  type DocReference,
} from './docFields';
import './DocForm.css';

export interface DocFormProps {
  /** The derived tree (`deriveDocForm`). */
  readonly nodes: readonly DocNode[];
  /** The document value the tree was derived from — what each row displays. */
  readonly value: unknown;
  /** The schema the tree was derived from: where an omitted field's default comes from. */
  readonly schema: unknown;
  /** Which list fields name which map's keys, so a removal can say what still uses it. */
  readonly references?: readonly DocReference[];
  readonly onEdit: (edit: DocChange) => void;
}

/** A path as a stable React key. */
function pathKey(path: FieldPath): string {
  return path.join('.');
}

export function DocForm({ nodes, value, schema, references = [], onEdit }: DocFormProps) {
  const commit: FieldCommit = useCallback(
    (path, next, cadence) => onEdit({ op: 'set', path, value: next, cadence }),
    [onEdit],
  );

  const render = (node: DocNode): ReactNode => {
    switch (node.kind) {
      case 'field': {
        const written = valueAtPath(value, node.field.path);
        const fallback = written === undefined ? schemaDefault(schema, node.field.path) : undefined;
        const row = (
          <FieldRow
            key={pathKey(node.path)}
            field={node.field}
            current={written ?? fallback}
            commit={commit}
          />
        );
        return fallback === undefined ? (
          row
        ) : (
          <div className="fx-default" key={pathKey(node.path)} title="The default. The file does not set it.">
            {row}
          </div>
        );
      }

      case 'group':
        return (
          <section className="fx-group" key={pathKey(node.path)}>
            <h4 className="fx-group-head" title={node.help ?? undefined}>
              {node.label}
            </h4>
            <div className="component-fields">{node.children.map(render)}</div>
          </section>
        );

      case 'optional':
        return (
          <section className="fx-group fx-optional" key={pathKey(node.path)}>
            <label className="fx-group-head" title={node.help ?? undefined}>
              <input
                className="field-checkbox"
                type="checkbox"
                checked={node.present}
                onChange={(event) =>
                  onEdit(
                    event.target.checked
                      ? { op: 'set', path: node.path, value: node.enabled }
                      : { op: 'remove', path: node.path },
                  )
                }
              />
              {node.label}
            </label>
            {node.present && <div className="component-fields">{render(node.inner)}</div>}
          </section>
        );

      case 'map':
        return (
          <MapBlock
            key={pathKey(node.path)}
            node={node}
            uses={(key) => referenceUses(value, references, [...node.path, key])}
            onEdit={onEdit}
            render={render}
          />
        );

      case 'list':
        return <ListBlock key={pathKey(node.path)} node={node} onEdit={onEdit} render={render} />;
    }
  };

  return <div className="fx-doc-form">{nodes.map(render)}</div>;
}

/** A keyed map: rename, remove, add. Removing an entry that list items name asks first. */
function MapBlock({
  node,
  uses,
  onEdit,
  render,
}: {
  readonly node: DocMapNode;
  /** How many list items name the entry `key`. */
  readonly uses: (key: string) => number;
  readonly onEdit: (edit: DocChange) => void;
  readonly render: (node: DocNode) => ReactNode;
}) {
  const [fresh, setFresh] = useState('');
  const [asking, setAsking] = useState<string | null>(null);

  const add = (): void => {
    const key = fresh.trim();
    if (key === '' || node.entries.some((entry) => entry.key === key)) {
      return;
    }
    setFresh('');
    onEdit({ op: 'set', path: [...node.path, key], value: node.entryDefault ?? {} });
  };

  const rename = (from: string, to: string): void => {
    const next = to.trim();
    if (next !== '' && next !== from) {
      onEdit({ op: 'rename', path: node.path, from, to: next });
    }
  };

  const remove = (key: string): void => {
    setAsking(null);
    onEdit({ op: 'remove', path: [...node.path, key] });
  };

  return (
    <section className="fx-block">
      <div className="fx-block-head" title={node.help ?? undefined}>
        {node.label}
        <span className="count">{node.entries.length}</span>
      </div>
      {node.entries.map((entry) => (
        <div className="fx-entry" key={entry.key}>
          <div className="fx-entry-bar">
            <DraftInput
              name={`name of ${entry.key}`}
              className="field-input fx-entry-name"
              label={`name of ${entry.key}`}
              text={entry.key}
              onCommit={(next) => rename(entry.key, next)}
            />
            <button
              type="button"
              className="icon-btn fx-mini"
              title={`remove ${entry.key}`}
              onClick={() => (uses(entry.key) > 0 ? setAsking(entry.key) : remove(entry.key))}
            >
              ✕
            </button>
          </div>
          {asking === entry.key && (
            <div className="fx-confirm" role="status">
              <span>
                {uses(entry.key) === 1
                  ? `1 timeline entry uses ${entry.key}. Removing it leaves that entry without a bullet.`
                  : `${uses(entry.key)} timeline entries use ${entry.key}. Removing it leaves them without a bullet.`}
              </span>
              <button type="button" className="icon-btn fx-mini" onClick={() => remove(entry.key)}>
                Remove anyway
              </button>
              <button type="button" className="icon-btn fx-mini" onClick={() => setAsking(null)}>
                Keep it
              </button>
            </div>
          )}
          {render(entry.node)}
        </div>
      ))}
      <div className="fx-add">
        <input
          className="field-input"
          placeholder="new name"
          value={fresh}
          onChange={(event) => setFresh(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter') {
              add();
            }
          }}
        />
        <button type="button" className="icon-btn fx-mini" onClick={add}>
          Add
        </button>
      </div>
    </section>
  );
}

/** An ordered list: append, remove, move. */
function ListBlock({
  node,
  onEdit,
  render,
}: {
  readonly node: DocListNode;
  readonly onEdit: (edit: DocChange) => void;
  readonly render: (node: DocNode) => ReactNode;
}) {
  const move = (from: number, to: number): void => onEdit({ op: 'move', path: node.path, from, to });

  return (
    <section className="fx-block">
      <div className="fx-block-head" title={node.help ?? undefined}>
        {node.label}
        <span className="count">{node.items.length}</span>
      </div>
      {node.items.map((item, i) => (
        <div className="fx-entry" key={pathKey(item.path)}>
          <div className="fx-entry-bar">
            <span className="fx-entry-name">{i + 1}</span>
            <button
              type="button"
              className="icon-btn fx-mini"
              title="move up"
              disabled={i === 0}
              onClick={() => move(i, i - 1)}
            >
              ↑
            </button>
            <button
              type="button"
              className="icon-btn fx-mini"
              title="move down"
              disabled={i === node.items.length - 1}
              onClick={() => move(i, i + 1)}
            >
              ↓
            </button>
            <button
              type="button"
              className="icon-btn fx-mini"
              title="remove"
              onClick={() => onEdit({ op: 'remove', path: [...node.path, i] })}
            >
              ✕
            </button>
          </div>
          {render(item)}
        </div>
      ))}
      <div className="fx-add">
        <button
          type="button"
          className="icon-btn fx-mini"
          onClick={() =>
            onEdit({ op: 'set', path: [...node.path, node.items.length], value: node.itemDefault ?? {} })
          }
        >
          Add
        </button>
      </div>
    </section>
  );
}
