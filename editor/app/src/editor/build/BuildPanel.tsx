import { useState } from 'react';
import { BuildErrorRow } from './BuildErrorRow';
import { Button, Progress } from '../../workspace/ui';
import type { DraftLink, Screen } from './model';
import './BuildPanel.css';

interface BuildPanelProps {
  readonly screen: Screen;
  readonly onStop: () => void;
  readonly onAgain: () => void;
  readonly onOpenFile: (path: string, line: number) => void;
  /** Why building again is off, or `null`. */
  readonly blocked: string | null;
  /** The unsaved files that block it. */
  readonly unsaved: readonly DraftLink[];
}

export function BuildPanel({ screen, onStop, onAgain, onOpenFile, blocked, unsaved }: BuildPanelProps) {
  const { tone, title, detail, bar, errors, more, details, actions } = screen;
  const again = actions.includes('again');
  return (
    <section className={`ws build-panel ${tone}`}>
      <div className="build-head">
        <div className="build-words">
          <h2>{title}</h2>
          {detail !== '' && <p className="build-detail">{detail}</p>}
        </div>
        {actions.includes('stop') && (
          <Button onClick={onStop}>Stop</Button>
        )}
        {again && (
          <Button variant="primary" onClick={onAgain} disabledReason={blocked ?? undefined}>
            {screen.againLabel}
          </Button>
        )}
      </div>
      {again && blocked !== null && (
        <div className="build-blocked">
          <span>{blocked}</span>
          {unsaved.map((draft) => (
            <Button key={draft.path} onClick={() => onOpenFile(draft.path, 0)}>
              Open {draft.name}
            </Button>
          ))}
        </div>
      )}
      {bar !== null && (
        <div className="build-progress">
          <Progress label={title} value={bar === 'busy' ? null : Math.round(bar * 100)} />
        </div>
      )}
      {errors.length > 0 && (
        <ul className="build-errors">
          {errors.map((error, i) => (
            <BuildErrorRow key={i} error={error} onOpenFile={onOpenFile} />
          ))}
        </ul>
      )}
      {more !== null && <p className="build-more">{more}</p>}
      {details !== '' && <Details text={details} />}
    </section>
  );
}

function Details({ text }: { readonly text: string }) {
  const [copied, setCopied] = useState<string | null>(null);
  const copy = (): void => {
    void navigator.clipboard.writeText(text).then(
      () => setCopied(text),
      () => setCopied(null),
    );
  };
  return (
    <details className="build-details">
      <summary>Details</summary>
      <Button onClick={copy}>{copied === text ? 'Copied' : 'Copy'}</Button>
      <pre>{text}</pre>
    </details>
  );
}
