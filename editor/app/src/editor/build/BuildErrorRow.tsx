import { Button } from '../../workspace/ui';
import type { ScreenError } from './model';
import './BuildErrorRow.css';

interface BuildErrorRowProps {
  readonly error: ScreenError;
  readonly onOpenFile: (path: string, line: number) => void;
}

export function BuildErrorRow({ error, onOpenFile }: BuildErrorRowProps) {
  const { open } = error;
  const openIt = open === null ? undefined : () => onOpenFile(open.path, open.line);
  const text = (
    <>
      <span className="build-error-title">{error.title}</span>
      {error.place !== '' && <span className="build-error-place">{error.place}</span>}
    </>
  );
  return (
    <li className="build-error">
      <svg className="build-error-icon" viewBox="0 0 16 16" aria-hidden="true">
        <path d="M8 2.5l6 11H2zM8 6.5v3.2M8 11.6v.1" />
      </svg>
      <div className="build-error-body">
        {openIt === undefined ? (
          <div className="build-error-text">{text}</div>
        ) : (
          // The Open button is the keyboard's way; this one only widens the click.
          <button type="button" className="build-error-text" tabIndex={-1} onClick={openIt}>
            {text}
          </button>
        )}
      </div>
      {openIt !== undefined && (
        <Button className="build-error-open" onClick={openIt}>
          Open
        </Button>
      )}
      {error.rendered !== '' && (
        <details className="build-error-message">
          <summary>Full message</summary>
          <pre>{error.rendered}</pre>
        </details>
      )}
    </li>
  );
}
