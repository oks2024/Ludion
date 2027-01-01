// One description of any of the five kinds of model file.

import type { PaletteEntry } from '../../../editor/voxel/doc.ts'
import { entryRgba, swatchCss, swatchTitle } from '../../../editor/voxel/swatch.ts'
import { liftMesh } from '../../../editor/mesh/lift.ts'
import type { ProjectFiles } from '../shared/projectFiles.ts'
import { FileError } from '../shared/watchedFile.ts'
import { readYaml, type YamlFile } from '../shared/yaml.ts'
import { readClips } from './clips.ts'
import { meshHead } from './meshHead.ts'
import { assemblyParts, indexedParts, prefabEntities, prefabParts } from './parts.ts'
import { prefabFiles } from './prefabFiles.ts'
import { readNamed, readNamedYaml, record, refFile, stampNamed, vec3 } from './refs.ts'
import type { AssetRef, ModelDescription } from './types.ts'

export interface DescribeContext {
  /** The scenes and prefabs that place a mesh, nearest first. */
  placedBy(file: string): Promise<readonly string[]>
  /** The models that bind a clip, best first. */
  bodies(file: string): Promise<readonly string[]>
  /** The model chosen to show a clip on. */
  body: string | null
  toContentPath(file: string): string | null
}

const OUTSIDE_PREFAB =
  "This prefab lies outside the folder of the project's scenes, so it cannot be shown or placed. Move it below that folder."
const NO_PATH = 'No scene can use this file, so it cannot be shown.'
const NO_BODY =
  'No model in this project uses this animation, so there is nothing to show it on.'

const TEXTURE_NAMES: Readonly<Record<string, string>> = {
  base_color_texture: 'colour',
  normal_texture: 'surface detail',
  metallic_roughness_texture: 'roughness',
  emissive_texture: 'glow',
  occlusion_texture: 'shadow',
}

const EMPTY = {
  partsKind: 'none',
  parts: [],
  clips: [],
  cells: null,
  cellSize: null,
  colours: [],
  rows: [],
  emitters: [],
} as const

/** A description before the list of files to read again is known. */
type Body = Omit<ModelDescription, 'reload'>

function assetSubject(asset: AssetRef, key: 'voxel' | 'assembly'): Pick<Body, 'subject' | 'why'> {
  return asset.path === undefined
    ? { subject: null, why: NO_PATH }
    : { subject: { kind: 'mesh', mesh: { shape: { [key]: asset.path } } }, why: null }
}

const NOWHERE = { line: 0, column: 0, offset: 0, length: 0 }

/** A `palette:` mapping in the shape the swatch helpers read. */
function paletteEntries(value: unknown): PaletteEntry[] {
  const field = (n: unknown) => (typeof n === 'number' ? { value: n, span: NOWHERE } : null)
  return Object.entries(record(value) ?? {}).map(([glyph, entry]) => {
    const { color, emissive, metallic, roughness } = record(entry) ?? {}
    return {
      glyph,
      keySpan: NOWHERE,
      color: Array.isArray(color) ? color.flatMap((n) => field(n) ?? []) : [],
      hex: typeof color === 'string' ? { text: color, span: NOWHERE } : null,
      emissive: field(emissive),
      metallic: field(metallic),
      roughness: field(roughness),
    }
  })
}

/** The colours of a document: its own palette, or the file it takes one from. */
async function colours(file: string, yaml: YamlFile, files: ProjectFiles) {
  const own = record(yaml.value.palette)
  let entries = paletteEntries(own)
  if (typeof own?.from === 'string') {
    const shared = await readNamedYaml(files, refFile(file, own.from))
    const byGlyph = new Map(
      paletteEntries(shared.value.palette).map((entry) => [entry.glyph, entry]),
    )
    // An override replaces the whole entry of its glyph, or adds one.
    for (const entry of paletteEntries(own.overrides)) byGlyph.set(entry.glyph, entry)
    entries = [...byGlyph.values()]
  }
  return entries.map((entry) => ({ css: swatchCss(entryRgba(entry)), title: swatchTitle(entry) }))
}

async function voxel(asset: AssetRef, yaml: YamlFile, files: ProjectFiles): Promise<Body> {
  const { size, scale } = yaml.value
  return {
    ...EMPTY,
    typeLabel: 'Voxel model',
    ...assetSubject(asset, 'voxel'),
    cells: vec3(size),
    cellSize: typeof scale === 'number' ? scale : null,
    colours: await colours(asset.file, yaml, files),
  }
}

async function skeleton(files: ProjectFiles, meshFile: string) {
  const head = meshHead(await readNamed(files, meshFile))
  await Promise.all(head.textureFiles.map((ref) => stampNamed(files, refFile(meshFile, ref))))
  return {
    head,
    joints: indexedParts(head.joints.map((joint) => ({ ...joint, draws: false }))),
  }
}

async function assembly(
  asset: AssetRef,
  yaml: YamlFile,
  files: ProjectFiles,
): Promise<Body> {
  const { mesh, clips } = yaml.value
  const subject = assetSubject(asset, 'assembly')
  if (typeof mesh === 'string') {
    const [{ joints }, read] = await Promise.all([
      skeleton(files, refFile(asset.file, mesh)),
      readClips(asset.file, clips, files),
    ])
    return {
      ...EMPTY,
      typeLabel: 'Skinned character',
      ...subject,
      partsKind: 'joints',
      parts: joints,
      clips: read,
    }
  }
  const [parts, read, swatched] = await Promise.all([
    assemblyParts(asset.file, yaml.value.parts, files),
    readClips(asset.file, clips, files),
    colours(asset.file, yaml, files),
  ])
  return {
    ...EMPTY,
    typeLabel: read.length > 0 ? 'Voxel character' : 'Voxel assembly',
    ...subject,
    partsKind: 'assembly',
    parts,
    clips: read,
    cells: vec3(yaml.value.size),
    colours: swatched,
  }
}

/** The `Mesh` of the first scene or prefab that places `file`: colour and metalness live there. */
async function placedMesh(
  file: string,
  files: ProjectFiles,
  context: DescribeContext,
): Promise<Record<string, unknown> | null> {
  for (const scene of await context.placedBy(file)) {
    // A scene that is gone is not this mesh's problem.
    const text = await files.readText(scene).catch(() => null)
    const lift = text === null ? null : liftMesh(text, scene, file)
    if (lift !== null) return lift.mesh
  }
  return null
}

async function mesh(
  asset: AssetRef,
  text: string,
  files: ProjectFiles,
  scenes: ProjectFiles,
  context: DescribeContext,
): Promise<Body> {
  const head = meshHead(text)
  await Promise.all(head.textureFiles.map((ref) => stampNamed(files, refFile(asset.file, ref))))
  const joints = indexedParts(head.joints.map((joint) => ({ ...joint, draws: false })))
  const { path } = asset
  const textures = head.textures.map((key) => TEXTURE_NAMES[key] ?? key)
  return {
    ...EMPTY,
    typeLabel: 'Mesh',
    subject:
      path === undefined
        ? null
        : {
            kind: 'mesh',
            mesh: {
              ...(await placedMesh(asset.file, scenes, context)),
              shape: { asset: path },
            },
          },
    why: path === undefined ? NO_PATH : null,
    partsKind: joints.length > 0 ? 'joints' : 'none',
    parts: joints,
    rows: [
      { label: 'Triangles', value: String(head.triangles) },
      { label: 'Textures', value: textures.join(', ') || 'none' },
      { label: 'Joints', value: String(joints.length) },
    ],
  }
}

async function prefab(asset: AssetRef, yaml: YamlFile, files: ProjectFiles): Promise<Body> {
  await prefabFiles(asset.file, yaml.value, files)

  const entities = prefabEntities(yaml.value)
  const root = record(record(entities[0]?.components.Mesh)?.shape)?.assembly
  let clips: ModelDescription['clips'] = []
  if (!entities.some(({ components }) => components.SkinBone !== undefined)) {
    if (typeof root === 'string') {
      const file = refFile(asset.file, root)
      clips = await readClips(file, (await readNamedYaml(files, file)).value.clips, files)
    } else clips = await readClips(asset.file, yaml.value.clips, files)
  }

  const { path } = asset
  const outside = path?.startsWith('../') === true
  return {
    ...EMPTY,
    typeLabel: 'Prefab',
    subject: path === undefined || outside ? null : { kind: 'prefab', path },
    why: path === undefined ? NO_PATH : outside ? OUTSIDE_PREFAB : null,
    partsKind: 'entities',
    parts: prefabParts(yaml.value),
    clips,
    emitters: entities
      .filter(({ components }) => components.ParticleEmitter !== undefined)
      .map(({ name }) => name),
  }
}

async function animation(
  asset: AssetRef,
  yaml: YamlFile,
  files: ProjectFiles,
  context: DescribeContext,
): Promise<Body> {
  const file = context.body ?? (await context.bodies(asset.file))[0]
  if (file === undefined) {
    const { duration, loop } = yaml.value
    return {
      ...EMPTY,
      typeLabel: 'Animation',
      subject: null,
      why: NO_BODY,
      rows: [
        {
          label: 'Length',
          value: typeof duration === 'number' ? `${Number(duration.toFixed(2))} s` : 'not set',
        },
        { label: 'Repeats', value: loop === true ? 'Yes' : 'No' },
      ],
    }
  }
  const body = await readNamedYaml(files, file)
  const kind = String(body.value.kind)
  if (kind !== 'assembly' && kind !== 'prefab') {
    throw new FileError('This file is not a model an animation can be shown on.', { file })
  }
  const ref: AssetRef = {
    file,
    path: context.toContentPath(file) ?? undefined,
    kind,
    name: String(body.value.name ?? file),
  }
  const described =
    kind === 'assembly'
      ? await assembly(ref, body, files)
      : await prefab(ref, body, files)
  return {
    ...described,
    typeLabel: 'Animation',
    clips: described.clips.filter((clip) => clip.file === asset.file),
  }
}

/** `files`, noting in `named` every file that is read or stamped. */
function noting(files: ProjectFiles, named: Set<string>): ProjectFiles {
  const note = (name: string) => {
    named.add(name)
    return name
  }
  return {
    readText: async (name) => files.readText(note(name)),
    readPicture: async (name) => files.readPicture(note(name)),
    stamp: async (name) => files.stamp(note(name)),
    list: async (folder, ending) => files.list(folder, ending),
  }
}

/** Throws a `FileError` when the document, or a file it names, is broken or missing. */
export async function describeModel(
  asset: AssetRef,
  text: string,
  files: ProjectFiles,
  context: DescribeContext,
): Promise<ModelDescription> {
  const named = new Set([asset.file])
  const own = noting(files, named)
  // Mesh files are never parsed whole: see `meshHead`.
  const yaml = () => readYaml(text, asset.file)
  let body: Body
  switch (asset.kind) {
    case 'voxel':
      body = await voxel(asset, yaml(), own)
      break
    case 'assembly':
      body = await assembly(asset, yaml(), own)
      break
    case 'mesh':
      // The placing scenes are read through `files`: the engine need not read them again.
      body = await mesh(asset, text, own, files, context)
      break
    case 'prefab':
      body = await prefab(asset, yaml(), own)
      break
    case 'animation':
      body = await animation(asset, yaml(), own, context)
      break
    default:
      throw new FileError('This kind of file cannot be shown as a model.', { file: asset.file })
  }
  const reload = [...named].flatMap((name) => context.toContentPath(name) ?? [])
  return { ...body, reload }
}
