# Pickers

`demo.html` here (dev server only) shows every state.

## AssetPicker: choose a file for a component field

```tsx
<AssetPicker
  key={`${entityKey(id)}.mesh`}
  source={assets}                    // an AssetSource (source.ts)
  label="Model"
  kinds={['voxel', 'mesh']}          // x-asset-kind
  value={mesh}                       // AssetRef.path, an extra's value, or null
  extras={[{ value: 'cube', label: 'Cube' }]}
  mayBeEmpty
  onChange={(path) => commit(path)}  // once per choice
/>
```

`open` with `onOpenChange` lets a command open it.

## Asset drag: pointer events, no HTML drag and drop

```tsx
<div onPointerDown={(event) => beginAssetDrag(asset, event)} />

<DropTarget refusal={(a) => refusalFor(a, ['voxel'])} onDrop={(a, point) => place(a, point)}>
  …
</DropTarget>
```

Code that is not React uses `registerDropTarget(element, { refusal, drop })`.

## Eyedropper: click an object in the view

```tsx
<ObjectPicker key={key} objects={objects} label="Target" needs={['Camera']}
  value={target} onChange={setTarget} />
```

The view, while `eyedropperStore.getState().request` is set, sends its clicks to it:

```ts
void eyedropperStore.getState().offer(hitEntity ?? null)
```

A `ref` on `ObjectPicker` has `arm()`; `open` with `onOpenChange` works as above.
`ObjectSource.list` is `query.entities` with that `include`; `objectsFrom(reply)` reads the answer.
