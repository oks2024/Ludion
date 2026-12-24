// What a picker asks before it closes a document: true when it may go on. App answers with the same
// question as every other way out.

import { createContext, useContext } from 'react';

export const DocumentGate = createContext<() => Promise<boolean>>(() => Promise.resolve(true));

export const useDocumentGate = (): (() => Promise<boolean>) => useContext(DocumentGate);
