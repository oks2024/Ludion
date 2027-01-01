// A popup may stay in the page once closed, marked `data-closed`. A list that is part of the window
// is a listbox too, so only an open popup's counts.
const OPEN_POPUP = [
  '[role="dialog"]:not([data-closed])',
  '[role="alertdialog"]:not([data-closed])',
  '[role="menu"]:not([data-closed])',
  '[role="listbox"][data-open]',
  '[data-open] [role="listbox"]',
].join()

/** Whether a dialog, menu or list popup is open, which takes the keys. */
export function isPopupOpen(document: Document): boolean {
  return document.querySelector(OPEN_POPUP) !== null
}
