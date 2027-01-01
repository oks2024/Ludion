import { fileURLToPath } from 'node:url';

const at = (relative: string): string => fileURLToPath(new URL(relative, import.meta.url)).replace(/[\\/]$/, '');

export const APP_DIR = at('../../');
export const REPO_ROOT = at('../../../../');
export const FIXTURES = at('../fixtures/');
/** Everything the walks write: the built page, the project copies and the screenshots. */
export const OUT = at('../../../../target/walks/');
