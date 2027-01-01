// What a `kind: mesh` file holds, found line by line: parsing a large mesh as YAML freezes the
// window for seconds.

export interface MeshHead {
  readonly name: string | null
  readonly vertices: number
  readonly triangles: number
  /** The top-level keys ending in `_texture`. */
  readonly textures: readonly string[]
  /** The picture files those name, as written. */
  readonly textureFiles: readonly string[]
  readonly joints: readonly { readonly name: string; readonly parent: number | null }[]
}

/** A value on its line: a quoted one without its quotes, a bare one without its comment. */
function scalar(text: string): string {
  const value = text.trim()
  const quoted = /^(["'])(.*?)\1/.exec(value)
  return quoted ? quoted[2] : value.replace(/(^|\s)#.*$/, '').trim()
}

export function meshHead(text: string): MeshHead {
  let name: string | null = null
  let positions = 0
  let indices = 0
  let section = ''
  let itemIndent: number | null = null
  const textures: string[] = []
  const textureFiles: string[] = []
  const joints: { name: string; parent: number | null }[] = []

  for (const raw of text.split('\n')) {
    const line = raw.endsWith('\r') ? raw.slice(0, -1) : raw
    const top = /^([A-Za-z_]\w*):(.*)$/.exec(line)
    if (top) {
      section = top[1]
      if (section === 'name') name = scalar(top[2]) || null
      if (section.endsWith('_texture')) textures.push(section)
    } else if (section === 'positions' || section === 'indices') {
      if (!line.trimStart().startsWith('- ')) continue
      if (section === 'positions') positions++
      else indices++
    } else if (section === 'joints') {
      // A joint's rest pose holds deeper lists of its own, so only the items' own indent counts.
      const field = /^( *)(- +)?(name|parent):(.*)$/.exec(line)
      if (!field) continue
      const [, spaces, dash, key, value] = field
      itemIndent ??= dash ? spaces.length : null
      if (itemIndent === null) continue
      if (dash && spaces.length === itemIndent) joints.push({ name: '', parent: null })
      else if (dash || spaces.length !== itemIndent + 2) continue
      const joint = joints[joints.length - 1]
      if (key === 'name') joint.name = scalar(value)
      else joint.parent = Number(scalar(value))
    } else if (section.endsWith('_texture')) {
      const path = /^\s+path:(.+)$/.exec(line)
      if (path) textureFiles.push(scalar(path[1]))
    }
  }

  return { name, vertices: positions / 3, triangles: indices / 3, textures, textureFiles, joints }
}
