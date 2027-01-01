// The clips a model binds, timed as the game plays them.

import type { ProjectFiles } from '../shared/projectFiles.ts'
import { FileError } from '../shared/watchedFile.ts'
import { readNamedYaml, record, refFile } from './refs.ts'
import type { ModelClip } from './types.ts'

/** One `clips:` entry: a file, or a mapping that may change its speed and events. */
export function clipRef(entry: unknown): string | null {
  const ref = typeof entry === 'string' ? entry : record(entry)?.clip
  return typeof ref === 'string' && ref !== '' ? ref : null
}

function eventsOf(value: unknown): { time: number; name: string }[] {
  if (!Array.isArray(value)) return []
  return value.flatMap((event) => {
    const { t, name } = record(event) ?? {}
    return typeof t === 'number' && typeof name === 'string' ? [{ time: t, name }] : []
  })
}

/** `clips` is the `clips:` mapping of the document `file`. */
export async function readClips(
  file: string,
  clips: unknown,
  files: ProjectFiles,
): Promise<ModelClip[]> {
  return Promise.all(
    Object.entries(record(clips) ?? {}).map(async ([name, entry]) => {
      const ref = clipRef(entry)
      const binding = record(entry)
      if (ref === null) {
        throw new FileError(`The clip ${name} names no file. Give it one, then save.`, { file })
      }
      const clipFile = refFile(file, ref)
      const yaml = await readNamedYaml(files, clipFile)
      const { duration, loop, events } = yaml.value
      if (typeof duration !== 'number' || !Number.isFinite(duration) || duration <= 0) {
        throw new FileError(
          'This animation does not say how long it is. Give it a length in seconds above 0, then save.',
          { file: clipFile, line: yaml.lineOf(['duration']), detail: '`duration` must be above 0' },
        )
      }
      const speed = binding?.speed
      const rate = typeof speed === 'number' && Number.isFinite(speed) && speed > 0 ? speed : 1
      return {
        name,
        file: clipFile,
        length: duration / rate,
        loops: loop === true,
        events: eventsOf(binding?.events ?? events).map((event) => ({
          time: event.time / rate,
          name: event.name,
        })),
      }
    }),
  )
}
