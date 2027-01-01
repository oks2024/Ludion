// The entity inspector: the component values of the selected entity.
//
// It reads only public protocol commands (the parity gate): `engine.describe` once per client to
// learn the registry's component schemas, then `query.entities` for the selected entity alone, on a
// modest poll and at once when the selection or the client changes, including every component name,
// so the match carries exactly the components it actually has, with their current values. Without a
// selection nothing is sent. The poll is visibility-aware and non-overlapping (see `usePolling`); it
// stops when the tab is hidden and never stacks requests. An entity that the engine no longer has is
// said to be gone; the selection itself is never changed here.
//
// Two faces, chosen by `mode` (Plan/phase-6-editing.md):
//   - **play** — the selected entity's components pretty-print read-only (`stringifyWire`).
//   - **edit** — each component renders as a widget form derived from its JSON Schema (numbers,
//     vectors, colors, strings, booleans; a raw-JSON textarea for anything the schema doesn't cleanly
//     describe). Editing a field draft-and-commits: on commit the *full* component value is written
//     back with `component.set`, and every successful mutation is reported through `onMutation` with
//     the exact command sent and the body it resolved with (the body carries the `previous` value the
//     undo stack needs — reporting it is load-bearing).
// An entity inherited from the scene's `base:` keeps the read-only face in either mode, with a note
// naming its layer file and an Open base button.
//
// Selection is lifted to `App` (props + local `useState`, no context) so the viewport's selection
// overlay reads the same handle. Widget derivation and value assembly live in the pure `inspect-fields` module, the commit
// round trip in `useComponentCommit`, and the inputs themselves in `FieldWidgets.tsx` — all three
// shared with the Art Director's chain rows. This file owns the fetch and the row layout.

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { ProtocolClient } from '../protocol/client';
import { stringifyWire } from '../protocol/wireJson';
import type { EntityMatch } from '@ludion/protocol';
import type { EditorMode, EntityId } from '../App';
import { toDiagnostic, type DiagnosticView } from './diagnostic';
import { DiagnosticBanner } from './DiagnosticBanner';
import { usePolling } from './usePolling';
import { FieldWidget, type FieldCommit } from './FieldWidgets';
import { useComponentCommit, type MutationReport } from './useComponentCommit';
import { baseToOpen, inheritedFrom, type SceneBase } from '../editor/scene-base';
import { deriveFields, valueAtPath, type FieldDescriptor } from './inspect-fields';

interface InspectorProps {
  readonly client: ProtocolClient;
  readonly selection: EntityId | null;
  readonly onMutation: (report: MutationReport) => void;
  /** Play = read-only pretty-print; edit = widget forms wired to `component.set`. */
  readonly mode: EditorMode;
  /** The served scene's `base:` provenance; an inherited selection is read-only here. */
  readonly sceneBase?: SceneBase | null;
  readonly onOpenBase?: (path: string) => void;
}

/** How often the selected entity is read again (~3 Hz) — the low-Hz poll the architecture doc prescribes in
 *  place of change-detection ticks. */
const POLL_INTERVAL_MS = 300;

/** A stable string key for an entity handle (`index:generation`), used for selection and list keys.
 *  Exported so other panels (e.g. the viewport's selection data-attribute) format the same handle
 *  identically without duplicating the rule. */
export function entityKey(entity: { index: number; generation: number }): string {
  return `${entity.index}:${entity.generation}`;
}

export function Inspector({ client, selection, onMutation, mode, sceneBase = null, onOpenBase }: InspectorProps) {
  // The registry's component schemas (name → JSON Schema), fetched once per client. Their keys are
  // the component names the poll asks `query.entities` to include.
  const [loaded, setLoaded] = useState<{ client: ProtocolClient; schemas: Record<string, unknown> } | null>(null);
  const componentSchemas = loaded?.client === client ? loaded.schemas : null;
  const clientRef = useRef(client);
  clientRef.current = client;
  const describingRef = useRef<{ client: ProtocolClient; schemas: Promise<Record<string, unknown> | null> } | null>(null);
  // The last answer and what it was asked for: one for another entity or client is never shown.
  const [answer, setAnswer] = useState<{ client: ProtocolClient; key: string; match: EntityMatch | null } | null>(null);
  // Apart, so that a good read does not take away what an edit was refused for.
  const [pollError, setPollError] = useState<DiagnosticView | null>(null);
  const [editError, setEditError] = useState<DiagnosticView | null>(null);
  const selectedKey = selection === null ? null : entityKey(selection);
  const selectionRef = useRef(selection);
  selectionRef.current = selection;
  const inheritedFile = inheritedFrom(sceneBase, selection);
  // Kept as a ref so field handlers report through the latest `onMutation` without threading it into
  // the commit callback's dependency chain.
  const onMutationRef = useRef(onMutation);
  onMutationRef.current = onMutation;
  const report = useCallback((r: MutationReport) => {
    setEditError(null);
    onMutationRef.current(r);
  }, []);

  // Null when another client took over while this one was answering. Reads that overlap share one
  // `engine.describe`.
  const ensureSchemas = useCallback((): Promise<Record<string, unknown> | null> => {
    if (componentSchemas !== null) {
      return Promise.resolve(componentSchemas);
    }
    if (describingRef.current?.client === client) {
      return describingRef.current.schemas;
    }
    const schemas = client.call({ method: 'engine.describe' }).then((body) => {
      const found =
        body.kind === 'engine_description' && typeof body.description === 'object'
          ? ((body.description as { components?: Record<string, unknown> }).components ?? {})
          : {};
      if (clientRef.current !== client) return null;
      setLoaded({ client, schemas: found });
      return found;
    });
    describingRef.current = { client, schemas };
    schemas.catch(() => (describingRef.current = null));
    return schemas;
  }, [client, componentSchemas]);

  const poll = useCallback(async (): Promise<void> => {
    const asked = selectionRef.current;
    if (asked === null) return;
    const key = entityKey(asked);
    const stale = (): boolean =>
      clientRef.current !== client || selectionRef.current === null || entityKey(selectionRef.current) !== key;
    try {
      const schemas = await ensureSchemas();
      if (schemas === null || stale()) return;
      const body = await client.call({
        method: 'query.entities',
        params: { filter: [], include: Object.keys(schemas), entities: [{ ...asked }] },
      });
      if (body.kind === 'query_result' && !stale()) {
        setAnswer({ client, key, match: body.entities.find((e) => entityKey(e.entity) === key) ?? null });
        setPollError(null);
      }
    } catch (err) {
      if (!stale()) setPollError(toDiagnostic(err));
    }
  }, [client, ensureSchemas]);

  usePolling(true, POLL_INTERVAL_MS, poll);

  // `usePolling` asks when it mounts, then on its interval, and skips a tick while a read is still
  // out: a new selection or client asks at once.
  const askedRef = useRef({ client, key: selectedKey });
  useEffect(() => {
    if (askedRef.current.client === client && askedRef.current.key === selectedKey) return;
    askedRef.current = { client, key: selectedKey };
    void poll();
  }, [client, selectedKey, poll]);

  useEffect(() => setEditError(null), [client, selectedKey]);

  // Undefined until the engine has answered; null when it has no such entity.
  const match = answer !== null && answer.client === client && answer.key === selectedKey ? answer.match : undefined;

  return (
    <section className="inspector">
      <div className="panel-head">
        Inspector
        <span className="count">{selectedKey === null ? 'no selection' : `#${selectedKey}`}</span>
      </div>

      <DiagnosticBanner
        diagnostic={editError ?? pollError}
        onDismiss={() => {
          setEditError(null);
          setPollError(null);
        }}
      />

      <div className="insp-scroll">
        {selectedKey === null ? (
          <p className="insp-hint">Select an object to see its properties.</p>
        ) : match === null ? (
          <p className="insp-hint">The selected object no longer exists. Pick another one.</p>
        ) : match === undefined ? null : (
          <div className="insp-body">
            {inheritedFile !== null && sceneBase !== null && (
              <>
                <p className="insp-inherited">
                  Inherited from <code>{inheritedFile}</code> — read-only here; edit it in the base.
                </p>
                {onOpenBase !== undefined && (
                  <button type="button" className="insp-open-base" onClick={() => onOpenBase(baseToOpen(sceneBase, selection))}>
                    Open base
                  </button>
                )}
              </>
            )}
            {mode === 'edit' && inheritedFile === null ? (
              <EditableComponents
                client={client}
                entity={match.entity}
                components={match.components ?? {}}
                schemas={componentSchemas}
                onReport={report}
                onError={setEditError}
              />
            ) : (
              <ComponentValues match={match} />
            )}
          </div>
        )}
      </div>
    </section>
  );
}

/** Pretty-prints one entity's live component values, read-only (play mode), one card per component. */
function ComponentValues({ match }: { readonly match: EntityMatch }) {
  const components = match.components ?? {};
  const names = Object.keys(components);
  if (names.length === 0) {
    return <p className="insp-hint">this entity carries no components</p>;
  }
  return (
    <>
      {names.map((name) => (
        <div key={name} className="card">
          <div className="card-title">{name}</div>
          <div className="card-body">
            <pre className="card-json">{stringifyWire(components[name], 2)}</pre>
          </div>
        </div>
      ))}
    </>
  );
}

// --- Edit mode ----------------------------------------------------------------------------------

/** Renders the selected entity's components as editable widget forms (edit mode). */
function EditableComponents({
  client,
  entity,
  components,
  schemas,
  onReport,
  onError,
}: {
  readonly client: ProtocolClient;
  readonly entity: EntityId;
  readonly components: Readonly<Record<string, unknown>>;
  readonly schemas: Readonly<Record<string, unknown>> | null;
  readonly onReport: (report: MutationReport) => void;
  readonly onError: (diagnostic: DiagnosticView) => void;
}) {
  const names = Object.keys(components);
  if (names.length === 0) {
    return <p className="insp-hint">this entity carries no components</p>;
  }
  return (
    <>
      {names.map((name) => (
        // Keyed by entity AND name: the same-name form must remount (dropping its pending
        // assembly base and any drafts) when the selection moves to a different entity that
        // happens to carry the same component.
        <ComponentForm
          key={`${entityKey(entity)}:${name}`}
          client={client}
          entity={entity}
          name={name}
          schema={schemas?.[name]}
          value={components[name]}
          onReport={onReport}
          onError={onError}
        />
      ))}
    </>
  );
}

/** One component's editable form. The commit path — assemble the full value from a single field edit
 *  and write it back with `component.set` — is `useComponentCommit`. The poll refreshes `value` on its
 *  own cadence: the individual inputs guard their focused draft against that (see the widget comment
 *  below), and the hook guards the *assembly base* against it (`pendingBase.ts`). A selection change
 *  to another entity remounts the form entirely (keyed by entity+name above), dropping both. */
export function ComponentForm({
  client,
  entity,
  name,
  schema,
  value,
  onReport,
  onError,
}: {
  readonly client: ProtocolClient;
  readonly entity: EntityId;
  readonly name: string;
  readonly schema: unknown;
  readonly value: unknown;
  readonly onReport: (report: MutationReport) => void;
  readonly onError: (diagnostic: DiagnosticView) => void;
}) {
  // Every field of this component assembles onto the last polled value, whatever the edited path.
  const initialBase = useCallback(() => value, [value]);
  const { effective, commit } = useComponentCommit<unknown>({
    client,
    entity,
    component: name,
    value,
    initialBase,
    onReport,
    onError,
  });

  const fields = useMemo(() => deriveFields(schema, effective), [schema, effective]);

  return (
    <div className="card">
      <div className="card-title">{name}</div>
      <div className="card-body">
        <div className="component-fields">
          {fields.map((field, i) => (
            <FieldRow
              key={`${field.kind}:${field.label}:${i}`}
              field={field}
              current={valueAtPath(effective, field.path)}
              commit={commit}
            />
          ))}
        </div>
      </div>
    </div>
  );
}

/** One field's row: its label, and the shared widget for its kind (`FieldWidgets.tsx`). Exported
 *  because it is the row EVERY schema-derived field is drawn as — the Effects view's emitter fields
 *  included; a second surface rendering a look-alike would drift from this one. */
export function FieldRow({
  field,
  current,
  commit,
}: {
  readonly field: FieldDescriptor;
  readonly current: unknown;
  readonly commit: FieldCommit;
}) {
  return (
    <div className={field.kind === 'json' ? 'field field-block' : 'field'}>
      {field.label !== '' && <span className="field-label">{field.label}</span>}
      <FieldWidget field={field} value={current} commit={commit} />
    </div>
  );
}
