/** `state` itself when `patch` changes nothing, so that no listener hears of it. */
export function patched<S extends object>(state: S, patch: Partial<S>): S | Partial<S> {
  const same = (Object.keys(patch) as (keyof S)[]).every((key) => Object.is(state[key], patch[key]))
  return same ? state : patch
}
