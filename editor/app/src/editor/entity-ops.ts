// Entity-palette operations: spawn an archetype, duplicate the selection, destroy an entity and its
// parenting. All three are *transport-free* — they take an injected `CallFn`, so the
// whole flow is unit-testable against object literals with no socket (see entity-ops.test.ts), exactly
// like the undo executors and the picking geometry.
//
// Each op returns a plain {@link EntityOpResult}: the successful `{command, body}` records IN APPLIED
// ORDER (so the caller can feed them to `mutationToEntry` and record undo), the fresh entity id when a
// spawn happened, and the error when the flow stopped early. On a mid-flow failure the records already
// applied are still returned alongside the error — the caller pushes them as one undoable group so a
// partial cascade stays reversible (never-wedge > all-or-nothing, matching the undo executor's stance).
//
// The generated response bodies carry `[k: string]: unknown` index signatures that defeat TS's
// discriminant narrowing; the same cast-and-read pattern used across the client (protocol/client.ts,
// editor/undo.ts, viewer/picking.ts) applies here.

import type { Command, ResponseBody } from '@ludion/protocol';
import { componentSet } from '../protocol/commands';
import { entityRefIndex, remapRefsAt } from './entityRefs';
import type { MutationRecord } from './mutations';
import { freeViewName, sceneCameras } from './palette';
import { freeInstanceName, placePrefab, spawnEntries } from './prefab-place';
import { type CallFn, type EntityId, respawnCommand } from './undo';

/**
 * The outcome of one entity op.
 *
 * - `records` — every successful mutation (`{command, body}`), in the order it was applied. One
 *   `entity.spawn` per new entity for spawn/duplicate; a cascade of `component.remove`s then an
 *   `entity.destroy` for destroy. Empty when the very first call failed.
 * - `newEntity` — the fresh id a spawn/duplicate handed back (absent for destroy or on failure).
 * - `error` — set when the flow stopped early; `records` still holds whatever landed before it.
 */
export interface EntityOpResult {
  readonly records: MutationRecord[];
  readonly newEntity?: EntityId;
  readonly error?: unknown;
}

/** A stable `index:generation` key for an entity handle — the same rule the inspector's list uses. */
function entityKey(entity: EntityId): string {
  return `${entity.index}:${entity.generation}`;
}

/** Reads a wire entity handle `{index, generation}` out of an unknown value, or `null`. */
function asEntityId(value: unknown): EntityId | null {
  if (typeof value !== 'object' || value === null) {
    return null;
  }
  const o = value as { index?: unknown; generation?: unknown };
  if (typeof o.index !== 'number' || typeof o.generation !== 'number') {
    return null;
  }
  return { index: o.index, generation: o.generation };
}

/** Reads the fresh id off a `spawned` response body, or `null` for any other shape. */
function spawnedEntity(body: ResponseBody): EntityId | null {
  const b = body as { kind?: unknown; entity?: unknown };
  return b.kind === 'spawned' ? asEntityId(b.entity) : null;
}

/** The registry's component names (`engine.describe` → `description.components` keys), or `[]`. This
 *  is the include-list a full-component sweep needs, since there's no include-everything wildcard. */
export async function componentNames(call: CallFn): Promise<string[]> {
  const body = await call({ method: 'engine.describe' });
  const b = body as { kind?: unknown; description?: unknown };
  if (b.kind !== 'engine_description' || typeof b.description !== 'object' || b.description === null) {
    return [];
  }
  const components = (b.description as { components?: unknown }).components;
  return typeof components === 'object' && components !== null ? Object.keys(components) : [];
}

/** Finds `target`'s component map in a `query_result` body, or `null` if it isn't present. */
export function findComponents(body: ResponseBody, target: EntityId): Record<string, unknown> | null {
  const b = body as { kind?: unknown; entities?: unknown };
  if (b.kind !== 'query_result' || !Array.isArray(b.entities)) {
    return null;
  }
  const key = entityKey(target);
  for (const raw of b.entities) {
    if (typeof raw !== 'object' || raw === null) {
      continue;
    }
    const match = raw as { entity?: unknown; components?: unknown };
    const id = asEntityId(match.entity);
    if (id !== null && entityKey(id) === key) {
      return typeof match.components === 'object' && match.components !== null
        ? (match.components as Record<string, unknown>)
        : {};
    }
  }
  return null;
}

/**
 * Spawns a prebuilt `entity.spawn` command (a palette archetype) and reports the record + fresh id.
 * Any rejection is captured into `error` so the UI surfaces it through the shared banner rather than
 * an unhandled promise.
 */
export async function spawnArchetype(command: Command, call: CallFn): Promise<EntityOpResult> {
  try {
    const body = await call(command);
    const newEntity = spawnedEntity(body);
    if (newEntity === null) {
      return { records: [], error: new Error('entity.spawn did not return a new entity') };
    }
    return { records: [{ command, body }], newEntity };
  } catch (error) {
    return { records: [], error };
  }
}

/** What {@link duplicateEntity} reports beyond any entity op. */
export interface DuplicateResult extends EntityOpResult {
  /** Plain-English lines about what the copy could not take over. */
  readonly notes: string[];
}

type Components = Record<string, unknown>;

/** How far the copy lands from the original: metres in the world, pixels on the screen. */
const OFFSET = [0.5, 0, 0] as const;
const SCREEN_OFFSET = 16;

/** The components placed on the screen by an `offset`. */
const SCREEN = ['UiRect', 'UiList', 'UiText', 'UiShape', 'UiGroup', 'UiRadial', 'SubtitleView'] as const;

/** What a scene uses only one of: a second is ignored, takes over from the first, or is refused. */
const ONE_PER_SCENE: Readonly<Record<string, string>> = {
  CameraRig: 'camera rig',
  CameraOffset: 'camera offset',
  AudioListener: 'audio listener',
  DirectionalLight: 'sun',
  Environment: 'sky settings',
  PostProcess: 'picture settings',
  GiVolume: 'bounce-light volume',
};

interface PrefabLinkValue {
  readonly source: string;
  readonly part: string;
  readonly root: EntityId;
}

function linkOf(components: Components | undefined): PrefabLinkValue | null {
  const link = components?.PrefabInstance as { source?: unknown; part?: unknown; root?: unknown } | undefined;
  const root = asEntityId(link?.root);
  return root !== null && typeof link?.source === 'string' && typeof link.part === 'string'
    ? { source: link.source, part: link.part, root }
    : null;
}

/** The screen groups `components` sit in. */
function groupsOf(components: Components): EntityId[] {
  return SCREEN.flatMap((name) => asEntityId((components[name] as { group?: unknown } | undefined)?.group) ?? []);
}

/** `selection`, everything parented under it or grouped in it, and the other parts of any prefab
 *  instance whose first part is among them. */
function subtree(world: ReadonlyMap<string, { entity: EntityId; components: Components }>, selection: EntityId): EntityId[] {
  const out = [selection];
  const seen = new Set([entityKey(selection)]);
  for (let i = 0; i < out.length; i += 1) {
    const member = entityKey(out[i]!);
    for (const [key, { entity, components }] of world) {
      const parent = asEntityId(components.Parent);
      const root = linkOf(components)?.root;
      const joins = [parent, root, ...groupsOf(components)].some((ref) => ref != null && entityKey(ref) === member);
      if (joins && !seen.has(key)) {
        seen.add(key);
        out.push(entity);
      }
    }
  }
  return out;
}

/** `components` moved by the copy's offset; what has no place of its own is left alone. */
function offset(components: Components): Components {
  const out = { ...components };
  const transform = out.Transform as { translation?: number[] } | undefined;
  if (transform !== undefined) {
    const at = transform.translation ?? [0, 0, 0];
    out.Transform = { ...transform, translation: OFFSET.map((d, i) => (at[i] ?? 0) + d) };
  }
  for (const name of SCREEN) {
    const screen = out[name] as { offset?: number[] } | undefined;
    if (screen !== undefined) {
      const at = screen.offset ?? [0, 0];
      out[name] = { ...screen, offset: [(at[0] ?? 0) + SCREEN_OFFSET, (at[1] ?? 0) + SCREEN_OFFSET] };
    }
  }
  return out;
}

/** `table-2` is a copy of `table`, so the next copy is `table-3`, not `table-2-2`. */
function stem(name: string): string {
  return name.replace(/-\d+$/, '');
}

interface InstanceReport {
  readonly name: string | null;
  readonly presentation: boolean;
  readonly overrides: Record<string, string[]>;
  readonly removed: readonly string[];
}

async function instanceReport(root: EntityId, call: CallFn): Promise<InstanceReport> {
  const body = await call({ method: 'prefab.overrides', params: { instances: [root] } });
  const raw = (body as { instances?: unknown[] }).instances?.[0] as
    | { name?: string | null; presentation?: boolean; overrides?: Record<string, string[]>; removed?: string[]; diagnostic?: { message?: string } | null }
    | undefined;
  if (raw === undefined || raw.diagnostic) {
    const why = raw?.diagnostic?.message ?? 'the engine reported nothing about it';
    throw new Error(`This prefab instance cannot be duplicated: ${why}. Unpack it, then duplicate.`);
  }
  return { name: raw.name ?? null, presentation: raw.presentation === true, overrides: raw.overrides ?? {}, removed: raw.removed ?? [] };
}

/** A component value to write on a copy once every copy exists, so its references can point at them. */
interface Write {
  readonly target: EntityId;
  readonly component: string;
  readonly value: unknown;
}

/**
 * Duplicates `selection` as the designer sees it: the entity and everything under it, with references
 * inside the set pointing at the copies and a prefab instance copied as a new instance carrying the
 * same pose and changes. The copy gets a free name and a small offset.
 *
 * `records` holds one spawn per new entity, parents first, whatever commands made it, so
 * `handleMutationGroup(records)` is one undo step that removes the whole copy. A call that fails
 * half-way removes what was already spawned and records nothing.
 */
export async function duplicateEntity(selection: EntityId, call: CallFn): Promise<DuplicateResult> {
  const notes: string[] = [];
  const spawned: EntityId[] = [];
  const tracked: CallFn = async (command) => {
    const body = await call(command);
    const b = body as { entities?: unknown };
    const one = spawnedEntity(body);
    if (one !== null) {
      spawned.push(one);
    } else if (command.method === 'prefab.spawn' && Array.isArray(b.entities)) {
      spawned.push(...b.entities.flatMap((e) => asEntityId(e) ?? []));
    }
    return body;
  };
  try {
    const described = (await call({ method: 'engine.describe' })) as { description?: { components?: object } };
    const names = Object.keys(described.description?.components ?? {});
    const refs = new Map<string, readonly string[]>([['Parent', ['']], ...entityRefIndex(described.description)]);
    const queried = (await call({ method: 'query.entities', params: { filter: [], include: names } })) as {
      entities?: { entity: unknown; components?: Components }[];
    };
    const world = new Map<string, { entity: EntityId; components: Components }>();
    for (const match of queried.entities ?? []) {
      const entity = asEntityId(match.entity);
      if (entity !== null) {
        world.set(entityKey(entity), { entity, components: match.components ?? {} });
      }
    }
    const selected = world.get(entityKey(selection))?.components;
    if (selected === undefined) {
      throw new Error(`entity ${entityKey(selection)} not found`);
    }
    const selectedLink = linkOf(selected);
    if (selectedLink !== null && entityKey(selectedLink.root) !== entityKey(selection)) {
      throw new Error('This is one part of a prefab instance. Duplicate the whole instance, or unpack it to copy single parts.');
    }

    const members = subtree(world, selection);
    const single = Object.keys(ONE_PER_SCENE).filter(
      (c) => selected[c] !== undefined && !(c === 'PostProcess' && selected.PostProfile !== undefined),
    );
    const bare = new Set(['Name', 'Transform', 'Parent', ...single]);
    if (members.length === 1 && single.length > 0 && Object.keys(selected).every((c) => bare.has(c))) {
      const what = single.map((c) => `one ${ONE_PER_SCENE[c]}`).join(' and ');
      throw new Error(`A scene has ${what}, so it cannot be duplicated.`);
    }
    const byKey = new Map(members.map((e) => [entityKey(e), world.get(entityKey(e))!.components]));
    const inSet = new Set(byKey.keys());
    const liveNames = [...world.values()].flatMap(({ components }) => (typeof components.Name === 'string' ? [components.Name] : []));

    const viewNames = [...sceneCameras([...world.values()].map((e) => e.components)).viewNames];
    const profiles = [...world.values()].flatMap(({ components }) => (components.PostProfile as { name?: string } | undefined)?.name ?? []);
    const copies = new Map<string, { from: EntityId; to: EntityId }>();
    const state = new Map<string, Components>();
    const writes: Write[] = [];
    const drop: EntityId[] = [];
    const remap = (component: string, value: unknown): unknown => {
      const suffixes = refs.get(component);
      let out = value;
      if (suffixes !== undefined) {
        for (const { from, to } of copies.values()) out = remapRefsAt(out, suffixes, from, to);
      }
      return out;
    };

    for (const entry of spawnEntries(byKey, members)) {
      const old = entry.entity;
      if (copies.has(entityKey(old))) continue;
      const components = byKey.get(entityKey(old))!;
      const link = linkOf(components);
      if (link === null || !inSet.has(entityKey(link.root))) {
        const copy: Components = {};
        for (const [component, value] of Object.entries(components)) {
          if (component !== 'PrefabInstance') copy[component] = remap(component, value);
        }
        // A named look is a view's own, not the scene's, so it is copied under a new name.
        const profile = copy.PostProfile as { name: string } | undefined;
        if (profile !== undefined) {
          const name = freeViewName(stem(profile.name), profiles);
          profiles.push(name);
          copy.PostProfile = { ...profile, name };
        }
        for (const [component, label] of Object.entries(ONE_PER_SCENE)) {
          if (copy[component] === undefined || (component === 'PostProcess' && profile !== undefined)) continue;
          delete copy[component];
          notes.push(`The copy has no ${label}: a scene uses only one.`);
        }
        const skin = asEntityId((components.SkinBone as { skin?: unknown } | undefined)?.skin);
        if (skin !== null && !inSet.has(entityKey(skin))) {
          delete copy.SkinBone;
          notes.push('The copy is not attached to the skeleton: a bone takes only one part.');
        }
        // A copied camera must neither be a second main one (L2101) nor share a view name (L2371).
        const view = copy.RenderView as { name: string } | undefined;
        if (view !== undefined || copy.Camera !== undefined) {
          const name = freeViewName(view === undefined ? 'camera' : stem(view.name), viewNames);
          viewNames.push(name);
          copy.RenderView = view === undefined ? { name, enabled: false } : { ...view, name };
        }
        const top = entityKey(old) === entityKey(selection);
        if (top && typeof copy.Name === 'string') {
          copy.Name = freeInstanceName(stem(copy.Name), liveNames);
        }
        const sent = top ? offset(copy) : copy;
        const made = await spawnArchetype(respawnCommand(old, sent), tracked);
        if (made.newEntity === undefined) throw made.error;
        copies.set(entityKey(old), { from: old, to: made.newEntity });
        state.set(entityKey(made.newEntity), sent);
        continue;
      }

      // A whole instance, handled once, at whichever of its parts comes first.
      if (!link.source.endsWith('.prefab.yaml')) {
        throw new Error(`${link.source} is not a prefab file, so this instance cannot be duplicated. Unpack it first.`);
      }
      const report = await instanceReport(link.root, call);
      const baseName = report.name === null ? undefined : stem(report.name);
      const placed = await placePrefab(link.source, [0, 0, 0], tracked, undefined, { baseName, presentation: report.presentation });
      const fresh = new Map<string, EntityId>();
      for (const made of placed.entries) {
        if (made.kind !== 'spawn') continue;
        state.set(entityKey(made.entity), made.components);
        const part = linkOf(made.components)?.part;
        if (part === undefined) continue;
        if (report.removed.includes(part)) drop.push(made.entity);
        else fresh.set(part, made.entity);
      }
      const parts = members.filter((e) => {
        const other = linkOf(byKey.get(entityKey(e)))?.root;
        return other !== undefined && entityKey(other) === entityKey(link.root);
      });
      const partKeys = new Set(parts.map(entityKey));
      for (const source of parts) {
        const from = byKey.get(entityKey(source))!;
        const part = linkOf(from)!.part;
        const target = fresh.get(part);
        if (target === undefined) {
          notes.push(`The part "${part}" is not in the prefab any more, so it and its changes were not copied.`);
          copies.set(entityKey(source), { from: source, to: source });
          continue;
        }
        copies.set(entityKey(source), { from: source, to: target });
        const changed = new Set((report.overrides[part] ?? []).map((pointer) => pointer.split('/')[1]!));
        const parent = asEntityId(from.Parent);
        const isRoot = parent === null || !partKeys.has(entityKey(parent));
        let values = from;
        if (isRoot) {
          // A root part's place is the instance's, so the prefab does not give it.
          if (from.Transform !== undefined) changed.add('Transform');
          if (parent !== null) changed.add('Parent');
          if (entityKey(link.root) === entityKey(selection)) {
            values = offset({ Transform: {}, ...from });
            changed.add('Transform');
          }
        }
        for (const component of changed) {
          if (component === 'Name' || component === 'PrefabInstance') continue;
          if (values[component] === undefined) {
            notes.push(`The change to ${component} on the part "${part}" was not copied.`);
          } else {
            writes.push({ target, component, value: values[component] });
          }
        }
      }
    }

    // A part the prefab no longer has must not stand for itself as a copy.
    for (const [key, { from, to }] of copies) {
      if (from === to) copies.delete(key);
    }
    // Plain copies spawned before what they point at was copied.
    for (const { to } of copies.values()) {
      const components = state.get(entityKey(to))!;
      if (linkOf(components) !== null) continue;
      for (const component of Object.keys(components)) {
        if (!refs.has(component)) continue;
        const value = remap(component, components[component]);
        if (value !== components[component]) writes.push({ target: to, component, value });
      }
    }
    for (const { target, component, value } of writes) {
      const next = remap(component, value);
      await tracked(componentSet(target, component, next as object));
      state.get(entityKey(target))![component] = next;
    }
    for (const part of drop) {
      // Destroying an earlier one may have taken this one with it.
      if (!state.has(entityKey(part))) continue;
      const body = (await tracked({ method: 'entity.destroy', params: { entity: part } })) as {
        descendants?: { entity?: unknown }[];
      };
      state.delete(entityKey(part));
      for (const gone of body.descendants ?? []) {
        const id = asEntityId(gone.entity);
        if (id !== null) state.delete(entityKey(id));
      }
    }

    const made = spawned.filter((e) => state.has(entityKey(e)));
    const records = spawnEntries(state, made).map((entry) => {
      const components = state.get(entityKey(entry.entity))!;
      return { command: respawnCommand(entry.entity, components), body: { kind: 'spawned', entity: entry.entity } as unknown as ResponseBody };
    });
    return { records, newEntity: copies.get(entityKey(selection))?.to, notes };
  } catch (error) {
    for (const entity of [...spawned].reverse()) {
      try {
        await call({ method: 'entity.destroy', params: { entity } });
      } catch {
        // Already gone with its parent.
      }
    }
    return { records: [], error, notes };
  }
}

/**
 * Destroys `victim`. `entity.destroy` cascades to the whole subtree, and its response carries the
 * destroyed descendants, so one command is the whole operation; the caller derives the undo group
 * from that single record (`mutationToEntries`). A rejection is returned as `error` with no records.
 */
export async function destroyEntity(victim: EntityId, call: CallFn): Promise<EntityOpResult> {
  const command: Command = { method: 'entity.destroy', params: { entity: victim } };
  try {
    const body = await call(command);
    return { records: [{ command, body }] };
  } catch (error) {
    return { records: [], error };
  }
}
