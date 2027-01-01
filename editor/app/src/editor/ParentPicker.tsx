// The hierarchy's choice of a parent: a button naming the present one; pressed, a search box over a
// list of the legal parents (`parentOptions`), of which only the first matches are mounted. The
// options are computed while the list is open only.

import { useEffect, useId, useMemo, useRef, useState } from 'react';
import type { EntityId } from '../App';
import { displayName, entityKey, filterParentOptions, parentOptions, type HierarchyRow, type ParentOption } from './hierarchy';

interface ParentPickerProps {
  readonly rows: readonly HierarchyRow[];
  readonly subject: EntityId;
  readonly current: EntityId | null;
  readonly locked: (entity: EntityId) => boolean;
  readonly onPick: (parent: EntityId | null) => void;
}

const keyOf = (parent: EntityId | null): string => (parent === null ? 'none' : entityKey(parent));

export function ParentPicker({ rows, subject, current, locked, onPick }: ParentPickerProps) {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState('');
  // Held by key: a poll may reorder the list under the mark.
  const [marked, setMarked] = useState<string | null>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const id = useId();

  const options = useMemo(() => (open ? parentOptions(rows, subject, locked) : []), [open, rows, subject, locked]);
  const { shown, more } = useMemo(() => filterParentOptions(options, text), [options, text]);

  // Unmarked, it is the first match of a search, and without one the present parent: an Enter that
  // follows nothing changes nothing.
  const fallback = text.trim() === '' ? keyOf(current) : shown.length > 1 ? keyOf(shown[1]!.entity) : null;
  const wanted = shown.some((o) => keyOf(o.entity) === marked) ? marked : fallback;
  const active = shown.findIndex((o) => keyOf(o.entity) === wanted);

  const present = rows.find((r) => current !== null && entityKey(r.entity) === entityKey(current));
  const label = current === null ? '(none)' : present === undefined ? `missing (${entityKey(current)})` : displayName(present);

  useEffect(() => {
    if (open) searchRef.current?.focus();
  }, [open]);
  useEffect(() => {
    listRef.current?.querySelector('[aria-selected="true"]')?.scrollIntoView?.({ block: 'nearest' });
  }, [wanted]);

  const close = (): void => {
    setOpen(false);
    setText('');
    setMarked(null);
  };
  const leave = (): void => {
    close();
    buttonRef.current?.focus();
  };
  const pick = (option: ParentOption): void => {
    leave();
    onPick(option.entity);
  };

  const onKeyDown = (event: React.KeyboardEvent): void => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      const next = Math.min(Math.max(active + (event.key === 'ArrowDown' ? 1 : -1), 0), shown.length - 1);
      setMarked(keyOf(shown[next]!.entity));
    } else if (event.key === 'Enter') {
      event.preventDefault();
      if (active >= 0) pick(shown[active]!);
    } else if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      leave();
    }
  };

  // A press must not take the focus off the search box: WebKit gives it to no button, so the list
  // would close under the click.
  const keepFocus = (event: React.MouseEvent): void => event.preventDefault();

  return (
    <div
      className="parent-picker"
      onBlur={(event) => {
        if (open && !event.currentTarget.contains(event.relatedTarget)) close();
      }}
    >
      <button
        type="button"
        ref={buttonRef}
        aria-haspopup="listbox"
        aria-expanded={open}
        onMouseDown={keepFocus}
        onClick={() => (open ? leave() : setOpen(true))}
      >
        {label}
      </button>
      {open && (
        <>
          <input
            ref={searchRef}
            type="text"
            role="combobox"
            aria-label="Search for a parent"
            aria-expanded="true"
            aria-controls={`${id}-list`}
            aria-activedescendant={active >= 0 ? `${id}-${wanted}` : undefined}
            placeholder="name or id"
            value={text}
            onChange={(event) => {
              setText(event.target.value);
              setMarked(null);
            }}
            onKeyDown={onKeyDown}
          />
          <ul id={`${id}-list`} ref={listRef} role="listbox" onMouseDown={keepFocus}>
            {shown.map((option, index) => (
              <li
                key={keyOf(option.entity)}
                id={`${id}-${keyOf(option.entity)}`}
                role="option"
                aria-selected={index === active}
                onClick={() => pick(option)}
              >
                <span className="name">{option.label}</span>
                {option.entity !== null && <span className="id">{entityKey(option.entity)}</span>}
              </li>
            ))}
          </ul>
          {shown.length === 1 && text.trim() !== '' && <div className="parent-more">No entity matches.</div>}
          {more > 0 && <div className="parent-more">{more} more: type to narrow</div>}
        </>
      )}
    </div>
  );
}
