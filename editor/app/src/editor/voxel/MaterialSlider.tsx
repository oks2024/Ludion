// One material scalar's track, driven as a `SliderDrag` gesture.

import { useEffect, useRef, useState } from 'react';
import { SliderDrag, type SliderInstruction } from '../../viewer/slider';
import { formatVoxelFloat } from './edit';
import type { MaterialRange } from './palette';

interface MaterialSliderProps {
  readonly label: string;
  readonly value: number;
  readonly range: MaterialRange;
  readonly disabled: boolean;
  readonly send: (value: number, commit: boolean) => void;
}

export function MaterialSlider({ label, value, range, disabled, send }: MaterialSliderProps) {
  // Non-null only during a gesture: the throttled writes must not pull the handle back.
  const [handle, setHandle] = useState<number | null>(null);
  const drag = useRef(new SliderDrag()).current;
  const shown = handle ?? value;

  // Another writer's value, or controls that went off, end the gesture: its release writes nothing.
  useEffect(() => {
    if (drag.follow(value)) {
      setHandle(null);
    }
  }, [drag, value]);
  useEffect(() => {
    if (disabled) {
      drag.reset();
      setHandle(null);
    }
  }, [drag, disabled]);

  const begin = (): void =>
    drag.begin(value, { min: range.min, max: range.max, hardMin: null, hardMax: null }, false);

  const apply = (instruction: SliderInstruction): void => {
    if (instruction.done === true) {
      setHandle(null);
    } else if (instruction.handle !== undefined) {
      setHandle(instruction.handle);
    }
    if (instruction.preview !== undefined) {
      send(instruction.preview, false);
    }
    if (instruction.commit !== undefined) {
      send(instruction.commit, true);
    }
  };
  const end = (raw: string): void => apply(drag.end(Number(raw)));

  return (
    <>
      <input
        type="range"
        className="vx-range"
        min={range.min}
        max={range.max}
        step={range.step}
        value={shown}
        disabled={disabled}
        aria-label={label}
        onPointerDown={begin}
        onChange={(event) => {
          begin();
          apply(drag.move(Number(event.target.value), performance.now()));
        }}
        onPointerUp={(event) => end(event.currentTarget.value)}
        onPointerCancel={(event) => end(event.currentTarget.value)}
        onBlur={(event) => end(event.currentTarget.value)}
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            apply(drag.escape());
          }
        }}
        onKeyUp={(event) => end(event.currentTarget.value)}
      />
      <span className="vx-ctl-value num">{formatVoxelFloat(shown)}</span>
    </>
  );
}
