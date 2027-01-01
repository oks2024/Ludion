# Components

The logic of adding, removing, copying and pasting components (`index.ts` lists it), and its views.
`demo.html` here (dev server only) shows the popup and the card menu over a fake scene.

## The join

```tsx
const run: Run = (plan) => runPlan(plan, { call, record, settings })

<AddComponent
  disabledReason={playing ? 'Stop Play first.' : undefined}
  targets={selectedIds}               // the last one is the primary one
  context={context}                   // () => Promise<PlanContext>
  run={run}
  open={adding} onOpenChange={setAdding}
  onAdded={(component) => unfoldAndScrollTo(component)}
  renderAssetChoice={(props) => <AssetPicker source={assets} {...props} />}
  renderObjectChoice={(props) => <ObjectPicker objects={objects} {...props} />}
/>
```

A `<Toaster />` must be mounted: notes and failures of the menu and the commands go there.

Card menu, built when it opens:

```ts
componentMenu({ ctx, component, targets, clip: await takeClip(), run, context, reset, disabledReason })
```

Commands: `componentCommands({ context, load, run, openAdd, card, added })` gives the list to register.
`card()` names the component card that has the user's attention. They do not look at which tab is in
front: the join adds that to `when`.
