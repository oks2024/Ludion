// Stand-in for the schema keys the engine's field information adds. The generated types replace
// this file.

export type Unit =
  | 'm' | 'm/s' | 'm/s2' | 'deg/s2' | '1/m' | '1/m3' | '1/s' | 'deg' | 'deg/s' | 'rad' | 'rad/s'
  | 's' | 'ms' | 'ticks' | 'frame' | 'hz' | 'kg' | 'N' | 'N s' | 'px' | 'px/m' | 'canvas' | 'ev'
  | 'ratio' | 'count' | 'color' | 'none'

export type ValueSource =
  | 'clips' | 'masks' | 'frames' | 'physics-layers' | 'render-layers' | 'surfaces' | 'nav-classes'
  | 'joints' | 'parts' | 'poses' | 'fonts' | 'strings' | 'views' | 'looks' | 'bullets' | 'free'

export interface FieldKeys {
  'x-unit'?: Unit
  'x-values'?: ValueSource
  'x-asset-kind'?: readonly string[]
  /** On a component: its group. On a field: a heading. */
  'x-group'?: string
  'x-engine-written'?: boolean
}
