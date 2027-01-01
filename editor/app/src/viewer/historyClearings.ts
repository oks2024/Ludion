// How often the editor's undo history was cleared (`UndoHistory.clearings`), for a viewport to tell
// whether it was during a drag: the world it began in is then gone, and so is what it would record.

import { createContext } from 'react';

export const HistoryClearings = createContext<() => number>(() => 0);
