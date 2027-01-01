// A crash in one panel empties that panel only. Whatever lives outside it, unsaved work included,
// stays mounted. Errors thrown in event handlers or promises do not reach an error boundary.

import { Component, type ErrorInfo, type ReactNode } from 'react';
import './PanelBoundary.css';

interface Props {
  /** The panel's name as the designer knows it, such as "Inspector". */
  readonly name: string;
  readonly children: ReactNode;
  /** A change tries the panel again. Give what the panel shows, such as the selected object's id,
   *  never a value that changes by itself. */
  readonly resetKey?: string | number | null;
}

interface State {
  /** The technical text of the crash, or `null` while the panel works. */
  readonly details: string | null;
  readonly copyNote: string | null;
  /** The `resetKey` last rendered. */
  readonly seenKey: Props['resetKey'];
}

const WORKING = { details: null, copyNote: null };

export class PanelBoundary extends Component<Props, State> {
  override state: State = { ...WORKING, seenKey: this.props.resetKey };

  // Runs before the children render, so a crash raised by the very update that changed the key
  // stays: retrying it would loop.
  static getDerivedStateFromProps(props: Props, state: State): Partial<State> | null {
    return props.resetKey === state.seenKey ? null : { ...WORKING, seenKey: props.resetKey };
  }

  static getDerivedStateFromError(error: unknown): Partial<State> {
    return { details: error instanceof Error ? (error.stack ?? String(error)) : String(error) };
  }

  override componentDidCatch(error: unknown, info: ErrorInfo): void {
    console.error(`The ${this.props.name} panel crashed:`, error, info.componentStack);
  }

  private copy = async (): Promise<void> => {
    try {
      await navigator.clipboard.writeText(this.state.details ?? '');
      this.setState({ copyNote: 'Copied.' });
    } catch {
      this.setState({ copyNote: 'Could not copy. Select the text and copy it yourself.' });
    }
  };

  override render(): ReactNode {
    const { details, copyNote } = this.state;
    if (details === null) {
      return this.props.children;
    }
    return (
      <div className="panel-boundary" role="alert">
        <p>The {this.props.name} stopped working. Your scene is not affected.</p>
        <button type="button" onClick={() => this.setState(WORKING)}>
          Show it again
        </button>
        <details>
          <summary>Details</summary>
          <pre>{details}</pre>
          <button type="button" onClick={() => void this.copy()}>
            Copy
          </button>
          {copyNote !== null && <span role="status">{copyNote}</span>}
        </details>
      </div>
    );
  }
}
