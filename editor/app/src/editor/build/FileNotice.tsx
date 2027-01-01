import type { ReactNode } from 'react';
import './FileNotice.css';

interface FileNoticeProps {
  readonly title: string;
  readonly advice?: string;
  /** The system's or the host's own words. */
  readonly reason?: string;
  /** The buttons. */
  readonly children?: ReactNode;
}

/** What went wrong with a file, and what to do about it. */
export function FileNotice({ title, advice, reason, children }: FileNoticeProps) {
  return (
    <div className="ws file-notice" role="alert">
      <div className="file-notice-words">
        <p>{title}</p>
        {advice !== undefined && <p className="file-notice-advice">{advice}</p>}
        {reason !== undefined && <p className="file-notice-reason">{reason}</p>}
      </div>
      {children}
    </div>
  );
}
