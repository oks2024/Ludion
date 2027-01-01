// The window's one edit lock. Every change of an object runs under it; undo, redo, Save and Play
// wait for it, and so does leaving the scene.

import { createEditLock } from '../../editor/edit-lock'

export const editLock = createEditLock()
