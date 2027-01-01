// A schema description, which is written for a programmer, as one or two plain sentences.

const MAX = 200

/** A sentence about files, code or the renderer's insides tells a designer nothing. */
const PROGRAMMER =
  /render[- ](identical|only)|\binert\b|\blerp|by construction|n·l|\bentit(y|ies)\b|\bcomponents?\b|[=^×]|\bmax\(|\.\.|\bwith on\b|omitted|saved text|\bhash|\bextract\b|extract\(|Engine-written|serializ|snapshot(ted)?\b|DocStore|canonical|backward compat|shader|UV rect|OneMinusSrcAlpha|premultiplied|instance flag|per-instance/i

/** A form is derived again on each value, from the same few hundred descriptions. */
const known = new Map<string, string | null>()

export function helpFor(description: unknown): string | null {
  if (typeof description !== 'string') return null
  let help = known.get(description)
  if (help === undefined) known.set(description, (help = rewrite(description)))
  return help
}

function rewrite(description: string): string | null {
  const paragraph = description
    .replace(/```[\s\S]*?```/g, '')
    .split(/\n\s*\n/)
    .map((p) => p.trim())
    .find((p) => p !== '' && !p.startsWith('#'))
  if (paragraph === undefined) return null
  const text = paragraph
    .replace(/\s+/g, ' ')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .replace(/\[`([^`]+)`\]/g, '`$1`')
    .replace(/\[([A-Z]\w*(?:::\w+)*)\]/g, '$1')
    // Asides that only a programmer reads: defaults, codes, code spans.
    .replace(/\s*\((?:[^()]|\([^()]*\))*?(?:\bdefault\b|\bL\d{4}\b|::|`ludion |\bserde\b|Plan\/|\.yaml|content root|\bfinite\b|\bvalidated\b)(?:[^()]|\([^()]*\))*\)/gi, '')
    .replace(/[,;:]?\s*\(?`?L\d{4}`?\)?/g, '')
    .replace(/,?\s*(?:and )?(?<!-)\b(?:validated|finite)\b[^.;]*/gi, '')
    .replace(/[:;,]\s*see `?[A-Z]\w+`?/g, '')
    .replace(/,? relative to the content root/g, '')
    .replace(/^(?:Grade step \w+ —|(?:Fog|Film emulation|Ambient occlusion|Screen-space reflections|Metered exposure|The medium|Anamorphic lens streaks):)\s*/, '')
    .replace(/\{\s*(\w+)\s*:[^}]*\}/g, '$1')
    .replace(/`?kind: ([\w-]+)`? (?:document|file)/g, '$1 file')
    .replace(/\b(?:[A-Za-z_]+::)+([A-Za-z_]+)/g, '$1')
    .replace(/\*\*/g, '')
    .replace(/`([^`]*)`/g, (_, code: string) => code.replace(/^[A-Z][A-Za-z]+\./, '').replace(/_/g, ' '))
    .replace(/[[(]?(-?\d+(?:\.\d+)?)\s*\.\.=?\s*(-?\d+(?:\.\d+)?)[\])]?/g, '$1 to $2')
    .replace(/[[(](-?\d+(?:\.\d+)?), (-?\d+(?:\.\d+)?)[\])]/g, '$1 to $2')
    .replace(/\bcolor(s?)\b/g, 'colour$1')
    .replace(/\s+([.,;:])(?=\s|$)/g, '$1')
    .trim()
  const sentences = text
    .split(/(?<=[.!?])\s+(?=[A-Z])/)
    .filter((s) => !/^(See|Validated|Default|Serialized)\b/.test(s))
    .filter((s) => !/\bdefaults? (to|is)\b|^\(?default/i.test(s))
    // A range's dots leave a doubled stop; a sentence cut to one word says nothing.
    .map((s) => s.replace(/(?<!\.)\.\.$/, '.'))
    .filter((s) => !PROGRAMMER.test(s) && s.includes(' '))
  let out = ''
  for (const sentence of sentences.slice(0, 2)) {
    if (out !== '' && out.length + sentence.length > MAX) break
    out = out === '' ? sentence : `${out} ${sentence}`
  }
  if (out.length > MAX) {
    const cut = out.slice(0, MAX)
    const clause = Math.max(cut.lastIndexOf('; '), cut.lastIndexOf(': '), cut.lastIndexOf(' — '))
    out = clause > 60 ? cut.slice(0, clause) : `${cut.slice(0, cut.lastIndexOf(' '))}…`
  }
  if (out === '') return null
  out = out.charAt(0).toUpperCase() + out.slice(1)
  return /[.!?…]$/.test(out) ? out : `${out}.`
}
