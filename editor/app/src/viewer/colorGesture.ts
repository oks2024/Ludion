// One gesture on a colour box, as a pure reducer.
//
// A colour box holds eight bits a channel, fewer than the numbers behind it. Writing what the box
// shows would rewrite every channel of a colour that was only looked at, so a gesture keeps the hex
// and the numbers it opened on and writes a channel only where the hex differs from them. A channel
// moved back gets its opening number again, not the box's reading of it.
//
// Pure: no React, no DOM.

export type Rgb = readonly [number, number, number];

/** The channels a change writes, `null` where the file keeps what it has. */
export type RgbPatch = readonly [number | null, number | null, number | null];

export interface ColorGesture {
  /** `#rrggbb` as the box showed it when the gesture opened. */
  readonly hex: string;
  /** The numbers behind `hex` at that moment. */
  readonly channels: readonly number[];
  /** Which channels this gesture has written. */
  readonly written: readonly [boolean, boolean, boolean];
  /** The last change, `null` while there was none. */
  readonly patch: RgbPatch | null;
}

/** Opens a gesture at the focus or at the first change, whichever comes first: a live gesture is
 *  returned as it is. */
export function openColor(live: ColorGesture | null, hex: string, channels: readonly number[]): ColorGesture {
  return live ?? { hex: hex.toLowerCase(), channels, written: [false, false, false], patch: null };
}

/** The box reports `hex`. `decode` is the caller's reading of it as channel numbers; a hex it cannot
 *  read changes nothing. */
export function changeColor(
  gesture: ColorGesture,
  hex: string,
  decode: (hex: string) => Rgb | null,
): ColorGesture {
  const decoded = decode(hex);
  if (decoded === null) {
    return gesture;
  }
  const next = hex.toLowerCase();
  const byte = (text: string, i: number): string => text.slice(1 + i * 2, 3 + i * 2);
  const written: [boolean, boolean, boolean] = [...gesture.written];
  const patch = ([0, 1, 2] as const).map((i) => {
    if (byte(next, i) !== byte(gesture.hex, i)) {
      written[i] = true;
      return decoded[i];
    }
    return written[i] ? (gesture.channels[i] ?? null) : null;
  }) as unknown as RgbPatch;
  return { ...gesture, written, patch };
}
