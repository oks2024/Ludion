# Walks

A walk drives the built editor page in a headless Chrome or Edge against a real `ludion serve`,
with a stand-in for the desktop host. Every visible change gets one.

## Run

```
LUDION_BIN=<ludion binary> node editor/app/walks/run.mjs          # all, from the checkout's root
LUDION_BIN=<ludion binary> node editor/app/walks/run.mjs edit     # those whose file name matches
```

The page is built once per run, under `target/walks/`. Screenshots land in
`target/walks/shots/<walk>/`: look at them. A failed walk keeps its project copy. With no Chrome or
Edge (`LUDION_BROWSER` names one) or no `LUDION_BIN`, the run says so and passes.

## Add one

`walks/<name>.walk.ts`, with a project folder under `walks/fixtures/`:

```ts
import { walk } from './harness/walk.ts';

walk('rename', { project: 'basic' }, async (w) => {
  await w.openProject();
  // Save stays off until a scene is picked; wait for the load before selecting anything.
  await w.click('Scenes');
  await w.click(w.page.getByText('main.yaml'));
  await w.page.locator('.tree-root', { hasText: 'main.yaml' }).waitFor();
  await w.click(w.page.locator('.hierarchy .tree-row', { hasText: 'crate' }));
  const card = w.page.locator('.inspector .card', { has: w.page.locator('.card-title', { hasText: 'Name' }) });
  await w.type(card.locator('input'), 'box');
  await w.click('Save');
  await w.until('the saved name', () => w.readFile('scenes/main.yaml').includes('name: box'));
  await w.picture();
  await w.shot('done');
});
```

| | |
|---|---|
| `openProject()` | loads the page on the project; waits for the started game |
| `connect(url?)` | attaches through the connect form, to a second engine unless given a url |
| `click(target)`, `drag(from, to)` | a button's name, a text, or a Playwright locator |
| `type(locator, text)` | replaces the text and presses Enter |
| `query(command)` | a second protocol client on the editor's engine |
| `until(what, fn)` | looks until `fn` answers; never sleep a fixed time |
| `readFile(rel)`, `shot(name)`, `picture()` | the project's file, a screenshot, wait for frames |
| `look()` | the picture once it stands still, to compare before and after an action |
| `answerDialog(answer)` | queues the answer to the next native dialog |
| `expectRefusal(pattern)` | expects an error banner or console error that matches |
| `page`, `stageUrl(slot)`, `hasPicture` | Playwright's page, a started stage, whether the engine draws |

Options: `project`, `scene` (overrides `default_scene`), `needsPicture` (skipped where the engine
draws nothing: no GPU, or `LUDION_FORBID_GPU=1`). The other walks run there with a frame stream
that opens and stays empty, so guard what only a picture can show with `w.hasPicture`.

The page is told to ask for QOI frames, ten a second: a walk cannot judge the stream's own rate or
the uncompressed path.

## What fails a walk

A thrown error, a page error, a `console.error`, an unhandled rejection, an error banner, a dialog
with no queued answer, a host command the stand-in does not have, a write outside the walk's project,
an `answerDialog` or `expectRefusal` that nothing used, or 90 seconds (past 30 it is reported
as slow, and passes). The message carries the screenshot's path and what the engines printed.

## Add a host command

The stand-in is `host.ts` with one file per concern under `host/`. Add the command to the file that
mirrors its Rust module, with the same refusals and the same result shape, and spread a new file's
commands in `host.ts`. Events reach the page through `ctx.emit(name, payload)`.

The stand-in trusts the walk's project, opens no terminal, builds no game (the game slot serves the
scene) and watches no asset folder.
