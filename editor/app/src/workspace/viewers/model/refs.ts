// Following the files a document names, with one message for one that is not there.

import { besideFile, type ProjectFiles } from '../shared/projectFiles.ts'
import { FileError } from '../shared/watchedFile.ts'
import { readYaml, type YamlFile } from '../shared/yaml.ts'

const missing = (name: string, cause: unknown) =>
  new FileError(
    `The file ${name} is missing. Import or sync the project's models, then open this again.`,
    { file: name, detail: cause instanceof Error ? cause.message : String(cause) },
  )

/** `ref` as written in `file`, as a project file. */
export function refFile(file: string, ref: string): string {
  const name = besideFile(file, ref)
  if (name !== null) return name
  throw new FileError(
    `This file names "${ref}", which is outside the project. Move that file into the project.`,
    { file },
  )
}

export async function readNamed(files: ProjectFiles, name: string): Promise<string> {
  try {
    return await files.readText(name)
  } catch (error) {
    throw missing(name, error)
  }
}

export async function stampNamed(files: ProjectFiles, name: string): Promise<void> {
  try {
    await files.stamp(name)
  } catch (error) {
    throw missing(name, error)
  }
}

export async function readNamedYaml(
  files: ProjectFiles,
  name: string,
): Promise<YamlFile & { readonly text: string }> {
  const text = await readNamed(files, name)
  return { ...readYaml(text, name), text }
}

/** Three numbers, or null. */
export function vec3(value: unknown): [number, number, number] | null {
  return Array.isArray(value) && value.length === 3 && value.every((n) => typeof n === 'number')
    ? (value as [number, number, number])
    : null
}

/** `value` as a set of named settings; null for a list or a single value. */
export function record(value: unknown): Record<string, unknown> | null {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null
}
