# The control kit

Every control of the editor window comes from here: `import { Button, NumberField } from '../ui'`.
That import also loads the colours and sizes (`tokens.css`). Do not style a new button or build a
second menu; if a control is missing, add it here. Props are documented on each component's type.

## Which control for which need

| Need | Control |
|---|---|
| Do something | `Button` (`plain`, `primary`, `danger`, `ghost`; `small`) |
| Do something, icon only; a toggle | `IconButton` (`label` required; `pressed`) |
| A list of actions | `Menu` (from a button), `ContextMenu` (right click): one `MenuEntry[]` |
| Ask before acting, or show work that must finish | `Dialog` (`actions`, `busy`) |
| Switch between views | `Tabs` (`segmented` or `row`) |
| Filter a list by text | `SearchBox` |
| A labelled property | `FieldRow` around one of the controls below |
| A number / a vector / a number with a useful range | `NumberField` / `VectorField` / `Slider` |
| A colour | `ColorField` (`#rrggbb`) |
| One of a fixed set | `Select` (searches past 12 options) |
| On or off: a setting / one of a checklist | `Switch` / `Checkbox` |
| Filters | `ChipRow` of `Chip` |
| A long list / a long grid of cards | `VirtualList` / `VirtualGrid` |
| Resize a panel | `Splitter` (`invert` when the panel is right of or below the bar) |
| A folding group | `Section` |
| Nothing to show | `EmptyState` (say what to do next) |
| Waiting | `Spinner`, `Progress` (`value={null}` when the length is unknown) |
| Report what happened | `showToast({ message, action, error })` |
| A hint, a count, a floating group over the picture | `Tooltip`, `Badge`, `Pill` |

Shortcuts: `formatShortcut` to show one, `matchesShortcut` to test a key event, `isTyping` to leave
text entry alone. Do not give a symbol a modifier (`Mod+[`): many keyboards cannot type it. Avoid
`Alt` with a letter: a Mac's Option types another character.

A `VirtualList` reports `onActiveChange(index, { toggle, range })`; read those, not raw keys. A
control inside a row takes its own click; mark any other such area `data-no-select`.

## Preview and commit

A value that changes continuously (`NumberField`, `VectorField`, `Slider`, `ColorField`) has two
callbacks. `onPreview(value)` fires all through a drag or a held arrow key: show it, record nothing.
`onCommit(value)` fires once at the end: **one commit is one undo step**. An edit keeps the
callbacks it began with, so it lands where it began. A cancelled drag previews the starting value
again and commits nothing. A number shows four decimals, but unedited text is
never committed, so the stored value is not rounded.
Text that does not read stays in a field that is left, marked invalid, and nothing is sent; a save
or a Play beside it is refused (`viewer/rejectedFields.ts`).

## Key a field by object and field

A field holds half-typed text. Give it a key naming both what is edited and which property, or the
text follows the selection and lands on another object:

```tsx
<NumberField key={`${entityId}.speed`} label="Speed" value={speed} onCommit={setSpeed} />
```

## Disabled controls

There is no `disabled` prop. Pass `disabledReason="Stop the game to change this"`: the control stays
reachable by keyboard and shows the reason. Write what to do, in plain English. Menu items and
dialog actions take the same field.

## Live mode

`document.documentElement.dataset.mode = 'live'` turns the accent amber everywhere, popups
included. Delete the attribute to go back. Use `var(--accent)`, never a fixed accent colour.

## Messages

Mount `<Toaster />` once at the root of the window, then call `showToast` from anywhere. An error
stays until it is closed.

## Popups and styles

A popup renders outside your tree: put the `ws` class on any portal of your own, and on the window's
root. Styles are a CSS module beside the component, using the variables of `tokens.css`.

## Add an icon

In `icons.tsx`, import the glyph from `lucide-react` by name and add one line to `ICONS`. The name
becomes part of `IconName`, and the gallery lists it.

## See every control

In `editor/app`, run `npx vite --port 14400 --strictPort` (any free port but 1420) and open
`/gallery.html`; add `#live` for live mode. The page is not part of `vite build`. A new control
goes into `../gallery/` too.
