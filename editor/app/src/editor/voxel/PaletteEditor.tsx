// The palette entry editor — the swatch strip's second duty.
//
// This is the control that removes that calibration loop directly: drag the color while watching
// the model under the game's own `env-night.yaml`. So the panel carries a one-click shortcut to the night rig
// when you are not on it — the workflow is worth exactly as much as it is short.
//
// Every control is a live drag: changes stream (throttled to the disk by `save.ts`) and the release
// commits. Looking writes nothing: the sliders are `SliderDrag` gestures and the colour box is a
// `colorGesture`. A field the entry does not declare renders DISABLED WITH ITS REASON rather than
// failing when clicked — `edit.ts` refuses to insert a missing material key, and `palette.ts` turns
// that refusal into the same sentence the edit would have used.
//
// Thin: every value it produces comes from `palette.ts` and every write goes through the session's
// `apply`.

import { useEffect, useRef } from 'react';
import { changeColor, openColor, type ColorGesture, type RgbPatch } from '../../viewer/colorGesture';
import { formatVoxelFloat, type MaterialField } from './edit';
import type { PaletteEntry } from './doc';
import { MaterialSlider } from './MaterialSlider';
import { colorControl, hexToLinear, materialControl, MATERIAL_FIELDS } from './palette';
import { entryRgba } from './swatch';

interface PaletteEditorProps {
  readonly entry: PaletteEntry;
  /** No host, no document, or an unresolved conflict — every control greys out. */
  readonly disabled: boolean;
  /** Linear r, g, b, already quantized. `commit` is true on release. */
  readonly onColor: (rgb: readonly [number, number, number], commit: boolean) => void;
  readonly onMaterial: (field: MaterialField, value: number, commit: boolean) => void;
  /** Switches the stage to the night rig, or `null` when it is already there. */
  readonly onJudgeUnderNight: (() => void) | null;
}

export function PaletteEditor({ entry, disabled, onColor, onMaterial, onJudgeUnderNight }: PaletteEditorProps) {
  const color = colorControl(entry);
  // `holds` is what the entry's colour reads while nobody else has written it.
  const live = useRef<{ glyph: string; gesture: ColorGesture; holds: readonly number[] } | null>(null);

  /** The live gesture, unless the entry is another one or holds what this editor did not write. */
  const current = () => {
    const now = entryRgba(entry);
    const held = live.current;
    const ours = held?.glyph === entry.glyph && held.holds.every((c, i) => c === now[i]);
    return ours ? held : null;
  };

  // Controls that went off (a conflict, a lost session) end the gesture.
  useEffect(() => {
    if (disabled) {
      live.current = null;
    }
  }, [disabled]);

  const openGesture = (hex: string): ColorGesture => {
    const held = current();
    const gesture = openColor(held?.gesture ?? null, hex, entryRgba(entry));
    live.current = { glyph: entry.glyph, gesture, holds: held?.holds ?? entryRgba(entry).slice(0, 3) };
    return gesture;
  };

  // A channel the gesture leaves alone is sent as it stands, which the editor splices nothing for.
  const send = (gesture: ColorGesture, patch: RgbPatch): void => {
    const now = entryRgba(entry);
    const rgb = [patch[0] ?? now[0], patch[1] ?? now[1], patch[2] ?? now[2]] as const;
    live.current = { glyph: entry.glyph, gesture, holds: rgb };
    onColor(rgb, false);
  };

  // The release writes no colour of its own: it sends the entry's, which only flushes what the
  // changes left pending.
  const closeGesture = (): void => {
    const wrote = current()?.gesture.patch != null;
    live.current = null;
    if (wrote) {
      const [r, g, b] = entryRgba(entry);
      onColor([r, g, b], true);
    }
  };

  return (
    <div className="vx-editor">
      <div className="vx-editor-head">
        <span className="vx-editor-glyph">{entry.glyph}</span>
        <span className="vx-editor-nums">{entry.hex?.text ?? entry.color.map((c) => formatVoxelFloat(c.value)).join(' ')}</span>
        {onJudgeUnderNight !== null && (
          <button
            type="button"
            className="icon-btn"
            title="Put the stage under the game’s own env-night.yaml — the light these values are actually judged in."
            onClick={onJudgeUnderNight}
          >
            judge at night
          </button>
        )}
      </div>

      <label className="vx-ctl">
        <span className="vx-ctl-name">color</span>
        {color.editable ? (
          <>
            <input
              type="color"
              className="vx-color"
              value={color.hex}
              disabled={disabled}
              aria-label={`Albedo of glyph ${entry.glyph}`}
              onFocus={() => openGesture(color.hex)}
              onChange={(event) => {
                const gesture = changeColor(openGesture(color.hex), event.target.value, hexToLinear);
                if (gesture.patch !== null) {
                  send(gesture, gesture.patch);
                }
              }}
              onBlur={closeGesture}
            />
            <span className="vx-ctl-value">{color.hex}</span>
          </>
        ) : (
          <span className="vx-ctl-why">{color.reason}</span>
        )}
      </label>

      {MATERIAL_FIELDS.map((field) => {
        const control = materialControl(entry, field);
        return (
          <label className="vx-ctl" key={field}>
            <span className="vx-ctl-name">{field}</span>
            {control.editable ? (
              <MaterialSlider
                key={entry.glyph}
                label={`${field} of glyph ${entry.glyph}`}
                value={control.value}
                range={control.range}
                disabled={disabled}
                send={(value, commit) => onMaterial(field, value, commit)}
              />
            ) : (
              <span className="vx-ctl-why">{control.reason}</span>
            )}
          </label>
        );
      })}

      {/* The albedo/night relationship is the whole reason this panel exists — say it once, here. */}
      <p className="vx-note">
        Albedo is linear: the swatch is the sRGB read of it, not the number in the file. Night
        readability comes from <span className="num">emissive</span>, not from a brighter albedo.
      </p>
    </div>
  );
}
