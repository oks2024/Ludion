// A sphere that keeps its identity while it keeps its numbers.
//
// The stage camera re-frames when a sphere it is handed changes. A document read again gives equal
// numbers in a new object, which must not move the camera the human has placed.

import { useRef } from 'react';
import type { Sphere } from './orbit';

/** `previous` when `next` says the same thing, else `next`. */
export function keepSphere(previous: Sphere | null, next: Sphere | null): Sphere | null {
  const same =
    previous !== null &&
    next !== null &&
    previous.radius === next.radius &&
    previous.center.every((c, i) => c === next.center[i]);
  return same ? previous : next;
}

export function useStableSphere(next: Sphere | null): Sphere | null {
  const held = useRef(next);
  held.current = keepSphere(held.current, next);
  return held.current;
}
