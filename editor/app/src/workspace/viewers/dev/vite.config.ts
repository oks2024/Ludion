// The app's dev server, which may also serve any file of the checkout to the viewers' dev pages.

import { defineConfig, mergeConfig } from 'vite'
import app from '../../../../vite.config.ts'

/** A folder relative to this file, as a plain path: a Windows url path has a slash before the drive. */
const folder = (relative: string) =>
  decodeURIComponent(new URL(relative, import.meta.url).pathname).replace(/^\/([A-Za-z]:)/, '$1')

export default mergeConfig(
  app,
  defineConfig({
    root: folder('../../../../'),
    server: { fs: { allow: [folder('../../../../../../')] } },
  }),
)
