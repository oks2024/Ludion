// A field or variant name as a designer reads it.

const NAMES: Readonly<Record<string, string>> = {
  aabb: 'Flat box',
  circle: 'Flat circle',
  color: 'Colour',
  colors: 'Colours',
  emissive: 'Glow',
  half_extents: 'Half size',
  lut: 'Colour grading file',
  fov_y_deg: 'Field of view',
  translation: 'Position',
  extent: 'Size',
  ibl_intensity: 'Sky light strength',
  ssao: 'Corner shading',
  ssao_bias: 'Corner shading bias',
  ssao_direct: 'Corner shading on direct light',
  ssao_radius: 'Corner shading reach',
  ssr: 'Reflections',
  ssr_fade: 'Reflection fade',
  ssr_max_distance: 'Reflection reach',
  ssr_thickness: 'Reflection depth',
  dof: 'Depth of field',
  uv_rect: 'Picture region',
  uv_repeat: 'Picture repeat',
  uv_scroll: 'Picture scroll',
  ortho_height: 'View height',
  pixels_per_unit: 'Pixels per metre',
  aabb_half_extents: 'Half size',
  albedo: 'Base colour',
  fog_albedo: 'Fog brightness',
  anisotropy: 'Direction bias',
  fog_anisotropy: 'Fog direction bias',
  porosity: 'Wetness soak',
  medium: 'See-through depth',
  b: 'Second value',
  a: 'First value',
  x: 'Left and right',
  y: 'Up and down',
  sfx: 'Sound effect',
  id: 'ID',
  px: 'Pixels',
  rate_deg_s: 'Turn speed',
  lod_bias: 'Detail bias',
  params: 'Blend settings',
  prev: 'Previous phase',
  want: 'Wanted spot',
  due: 'Appears at',
  hid: 'Hidden since',
  bins: 'Rays',
  ccw: 'Anticlockwise',
  cw: 'Clockwise',
  agx: 'AgX',
  aces: 'ACES',
  crt: 'CRT',
  pan_xy: 'Pan (side view)',
  rect: 'Box',
}

/** Words that mean something else on one component. */
const ON_COMPONENT: Readonly<Record<string, string>> = {
  'Joint.a': 'First body',
  'Joint.b': 'Second body',
  'Joint.zero': 'Rest rotation',
  'LaneConstraint.s': 'Distance along path',
  'IgnoreCollisions.with': 'Passes through',
  'PathFollower.orient': 'Turn to face',
}

const WORDS: Readonly<Record<string, string>> = {
  color: 'colour', colors: 'colours', ik: 'IK', ui: 'UI', ai: 'AI', gi: 'bounced light', ssr: 'reflection',
  ssao: 'corner shading', nav: 'navigation', anim: 'animation', accel: 'acceleration', max: 'max',
  min: 'min', dof: 'depth of field', fov: 'field of view', hdr: 'HDR', lod: 'detail', uv: 'picture',
  sfx: 'sound effect', id: 'ID', behaviour: 'behaviour', emissive: 'glow', occluder: 'blocker',
  occlusion: 'shading', eased: 'eased', px: 'pixel', deg: 'angle', coat: 'coat',
}

/** Endings that only say the unit, which the field shows beside the number. */
const UNIT_ENDINGS = /_(deg|m|ticks|hz|px|s|ms)$/

export function labelFor(key: string, component?: string): string {
  const own = ON_COMPONENT[`${component}.${key}`]
  if (own !== undefined) return own
  const named = NAMES[key] ?? NAMES[key.replace(UNIT_ENDINGS, '')]
  if (named !== undefined) return named
  const words = key.replace(UNIT_ENDINGS, '').split(/[_-]/).map((w) => WORDS[w] ?? w)
  const text = words.join(' ')
  return text.charAt(0).toUpperCase() + text.slice(1)
}
