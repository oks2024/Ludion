// The files of the checkout's gallery, for tests, with some replaced or taken away.

import { readFile, stat } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'
import type { ProjectFiles } from '../shared/projectFiles.ts'

const GALLERY = fileURLToPath(new URL('../../../../../../examples/gallery/', import.meta.url))

export interface TestFiles extends ProjectFiles {
  /** Every file read or stamped. */
  readonly asked: Set<string>
}

/** `changed` puts a text in place of a file; null takes the file away. */
export function galleryFiles(changed: Readonly<Record<string, string | null>> = {}): TestFiles {
  const asked = new Set<string>()
  const read = async (file: string) => {
    asked.add(file)
    const text = changed[file]
    if (text === null) throw new Error(`no ${file}`)
    return text ?? readFile(GALLERY + file, 'utf8')
  }
  return {
    asked,
    readText: read,
    readPicture: read,
    async stamp(file) {
      asked.add(file)
      if (changed[file] === null) throw new Error(`no ${file}`)
      return changed[file] === undefined ? (await stat(GALLERY + file)).mtimeMs : 1
    },
    list: async () => [],
  }
}
