// The right-click menu of one object row.

import { useEffect } from 'react';
import './ObjectMenu.css';

interface ObjectMenuProps {
  /** Where the pointer was, in viewport pixels. */
  readonly at: { readonly x: number; readonly y: number };
  /** Why the object cannot be changed here, or `null`. */
  readonly locked: string | null;
  readonly onDuplicate: () => void;
  readonly onDelete: () => void;
  readonly onClose: () => void;
}

export function ObjectMenu({ at, locked, onDuplicate, onDelete, onClose }: ObjectMenuProps) {
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('blur', onClose);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('blur', onClose);
    };
  }, [onClose]);
  const item = (label: string, act: () => void) => (
    <button
      type="button"
      role="menuitem"
      disabled={locked !== null}
      title={locked ?? undefined}
      onClick={() => {
        onClose();
        act();
      }}
    >
      {label}
    </button>
  );
  return (
    <div
      className="object-menu-cover"
      onPointerDown={(e) => e.target === e.currentTarget && onClose()}
      onContextMenu={(e) => {
        e.preventDefault();
        onClose();
      }}
    >
      <div className="object-menu" role="menu" style={{ left: at.x, top: at.y }}>
        {item('Duplicate', onDuplicate)}
        {item('Delete', onDelete)}
      </div>
    </div>
  );
}
