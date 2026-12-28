import { useEffect, useRef, type KeyboardEvent } from 'react';
import { trapIndex, type ChoiceRequest } from './choice';

interface ChoiceDialogProps {
  readonly request: ChoiceRequest;
  readonly onAnswer: (id: string) => void;
}

export function ChoiceDialog({ request, onAnswer }: ChoiceDialogProps) {
  const buttonsRef = useRef<HTMLDivElement | null>(null);
  const buttons = (): HTMLButtonElement[] => [...(buttonsRef.current?.querySelectorAll('button') ?? [])];

  useEffect(() => {
    const before = document.activeElement;
    const first = request.initial ?? request.cancel;
    buttons()[request.buttons.findIndex((b) => b.id === first)]?.focus();
    return () => {
      if (before instanceof HTMLElement) {
        before.focus();
      }
    };
  }, [request]);

  // Every key stops here, so no editor shortcut acts behind the question.
  const onKeyDown = (event: KeyboardEvent): void => {
    event.stopPropagation();
    // Only the save-page default is cancelled: the quit shortcuts must keep working.
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 's') {
      event.preventDefault();
    } else if (event.key === 'Escape') {
      event.preventDefault();
      onAnswer(request.cancel);
    } else if (event.key === 'Tab') {
      event.preventDefault();
      const all = buttons();
      const at = all.indexOf(document.activeElement as HTMLButtonElement);
      all[trapIndex(at, all.length, event.shiftKey)]?.focus();
    }
  };

  return (
    // A press on the backdrop must not take focus out of the dialog.
    <div className="choice-backdrop" onMouseDown={(event) => event.preventDefault()}>
      <div
        className="choice-dialog"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="choice-title"
        aria-describedby="choice-message"
        onKeyDown={onKeyDown}
      >
        <h2 id="choice-title">{request.title}</h2>
        <p id="choice-message">{request.message}</p>
        <div className="choice-buttons" ref={buttonsRef}>
          {request.buttons.map((button) => (
            <button key={button.id} type="button" className="btn" onClick={() => onAnswer(button.id)}>
              <span className="label">{button.label}</span>
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}
