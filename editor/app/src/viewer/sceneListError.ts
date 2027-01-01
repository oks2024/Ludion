// What the scene picker says when the scenes cannot be listed.

/** The host's listing error ends in the operating system's own: 2 is a missing file and 3, on
 *  Windows, a missing path. */
const MISSING_FOLDER = /\(os error [23]\)/;

/** "No scenes folder" only for a folder that is not there; anything else is shown as the host said
 *  it, which already says what to do. */
export function sceneListError(err: unknown): string {
  const text = String(err);
  return MISSING_FOLDER.test(text) ? 'No scenes folder in this project' : text;
}
