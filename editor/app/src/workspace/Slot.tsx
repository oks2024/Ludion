// Where a part somebody else wrote is put: loaded when first shown, and unable to take the window
// down. `Slot` loads it; `SlotBoundary` alone guards a part that is loaded already.

import { Component, Fragment, useEffect, useState, type ComponentType, type ReactNode } from 'react'
import { Button } from './ui/Button.tsx'
import { Spinner } from './ui/Spinner.tsx'
import styles from './Slot.module.css'

export class SlotBoundary extends Component<
  { name: string; children: ReactNode },
  { failure: { error: unknown } | null; attempt: number }
> {
  override state = { failure: null as { error: unknown } | null, attempt: 0 }

  static getDerivedStateFromError(error: unknown) {
    return { failure: { error } }
  }

  override render() {
    const { failure, attempt } = this.state
    // The key gives a retry fresh state all the way down.
    if (failure === null) return <Fragment key={attempt}>{this.props.children}</Fragment>
    const { error } = failure
    return (
      <div className={styles.failure} role="alert">
        <strong>{this.props.name} stopped working. Your scene is not affected.</strong>
        <p className={styles.message}>{error instanceof Error ? error.message : String(error)}</p>
        <Button onClick={() => this.setState({ failure: null, attempt: attempt + 1 })}>Retry</Button>
      </div>
    )
  }
}

type Load<P> = () => Promise<{ default: ComponentType<P> }>

// Not `React.lazy`, which keeps a failed import for ever.
function Loaded<P extends object>({ name, load, props }: { name: string; load: Load<P>; props: P }) {
  const [result, setResult] = useState<
    { Part: ComponentType<P> } | { error: unknown } | null
  >(null)
  // The first one: `Slot` mounts anew for another name and for a retry, so only a mount loads.
  const [first] = useState(() => load)
  useEffect(() => {
    let cancelled = false
    first().then(
      (module) => !cancelled && setResult({ Part: module.default }),
      (error: unknown) => !cancelled && setResult({ error }),
    )
    return () => {
      cancelled = true
    }
  }, [first])
  if (result === null) return <Spinner label={`Loading ${name}`} />
  if ('error' in result) throw result.error
  return <result.Part {...props} />
}

export function Slot<P extends object>({ name, load, props }: { name: string; load: Load<P>; props: P }) {
  return (
    <SlotBoundary key={name} name={name}>
      <Loaded name={name} load={load} props={props} />
    </SlotBoundary>
  )
}
