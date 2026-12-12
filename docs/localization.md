---
description: Localization: kind strings/locales, active locale, keyed UiText/Text/UiList/UiRadial/UiTooltip, args
---

# Localization (strings, locales, keyed text)

**Scope:** string tables (`kind: strings`), the shipped-locale list (`kind: locales`), the active locale and
keys on `UiText`, `Text`, `UiList`, `UiRadial` and `UiTooltip`. Voiced and queued lines that use the same tables are `ludion docs dialogue`; faces and the
`font` field are `ludion docs fonts`; the UI components are `ludion docs components-ui`.

## The loop

1. `Engine::builder().localization()` opts in (`.dialogue(..)` implies it). It registers both doc kinds, the `LocaleState`
   component and the `localize_text` system, which runs where you called it in the system order.
2. Write the docs under the content root (below).
3. Put `key: hud.start` on a `UiText` or `Text`. Leave `text` as the authored fallback.
4. `localization::set_locale(world, "fr")` switches the language; keyed text re-resolves on the next tick.
5. For a placeholder, `localization::set_text_args(world, entity, &[("count", "12")])` after the system that knows the
   value.

## The docs

```yaml
format: 1
kind: strings
locale: en
strings:
  hud.start: Start game
  hud.ammo: "Ammo {count}"
```

One locale per doc; several docs may share a locale, and a key appears once per locale (`L1711`). `{name}` is a
placeholder; `{{` and `}}` are literal braces. A translation uses the default locale's placeholders (`L1716`, warning).
A doc has a `locale` (`L1718`).

```yaml
format: 1
kind: locales
default: en
locales:
  en:
    name: English
  fr:
    name: Francais
```

At most one `kind: locales` doc, and `default` must be one of the listed `locales` (`L1722`). With the doc, every
`kind: strings` locale must be listed (`L1723`). Without it the default is `en` and any tag is accepted. The default is
the fallback for every other locale and the one a dialogue line's keys must exist in (`L1715`).

## Keyed text

`UiText`, `Text` and `UiTooltip` take `key` (a string-table key) and `args` (placeholder values; usually set through `set_text_args`).
The engine never writes `text`: it resolves into a runtime-only `resolved` field, and every consumer (layout, wrap,
hit test, bounds, draw) reads `shown()`, which is `resolved` when set, else `text`. So:

- A scene saved under `fr` is byte-identical to one saved under `en`, and `text` is what the editor shows.
- `resolved` is never serialized, hashed or snapshotted; `key`, `args` and the locale are. A restore resolves again
  before the first extract. Measurement is sim-visible: `measure_ui_text` over `shown()` is the French width in `fr`.
- Clearing `key` clears `resolved`; the authored `text` draws again.

Lookup is the active locale, then the default locale (`L5132`, once per locale and key), then the key itself (`L5133`,
once per key); a `UiTooltip` shows nothing instead of the key (`ludion docs ui-tooltip`). A missing argument leaves `{name}` and warns `L5134` once. Text re-resolves every tick, so a strings doc
hot reload (`asset.reload`) shows on the next tick.

`UiList` and `UiRadial` resolve the same way, with the same fallbacks and warnings. A list takes `title_key` beside
`title` (a title takes no `args`) and `key`/`args` on each item; a wheel item takes `key` beside `text`, `detail_key`
beside `detail` (which may be absent), and one `args` map that fills both lines.

```yaml
      UiList:
        title: Paused
        title_key: menu.title
        items:
          - text: Resume
            key: menu.resume
          - text: "Ammo {count}"
            key: hud.ammo
            args:
              count: "12"
      UiRadial:
        items:
          - text: AXE
            key: tool.axe
            detail_key: tool.axe.left
            args:
              count: "3"
```

Read the lines through `UiList::title_shown`, `UiListItem::shown`, `UiRadialItem::shown` and `detail_shown`;
`measure_ui_list` and `list_hit` do. Items have no `set_text_args`: build them with their `args`. Item equality
ignores the resolved strings, so "build the items, write them only when they differ" stays quiet on keyed items.

## The active locale

`LocaleState` is one lazily spawned entity, hashed and snapshotted, and skipped by `scene.save`: the locale is not saved into scenes. `localization::locale`
reads it (the default when unset). `set_locale` to a tag with no `kind: strings` doc still applies and warns `L5140`
once per tag. The player's saved language, which sets the locale, is `ludion docs settings`.

## Per-locale faces

`fonts.yaml` may carry `locales: { fr: { body: fonts/other.font.yaml } }` (`ludion docs fonts`). Every site that draws,
measures or hit-tests text asks `FontLibrary::face(name, locale)` with `localization::active_locale(world)`, so the
layout, the atlas and the hit test agree per locale. A world with no `locales:` overrides resolves exactly as before.

A face with a `fallback` chain is checked whole: `validate_localization_docs` warns `L1256` once per (locale, key)
whose string has characters that locale's `default` face chain lacks (skipped without a `default` entry).

## Render hosts

A bare render host (`ludion render`, a `GoldenTest`, a gallery discovery run) has no engine builder, so it loads the
content root's `kind: strings` and `kind: locales` docs itself and resolves keyed text before it extracts. A scene
with no key on a `UiText`, `Text`, `UiList`, `UiRadial` or `UiTooltip` skips this, so a malformed strings file beside it cannot
break its render.

- `ludion render --scene <scene> --locale fr` renders in a locale; absent, the folder's default locale. It is refused
  with `--sweep`, a multi-value `--frames` strip and the model, sprite, atlas, font and paired modes.
- `GoldenTest::with_locale("fr")` is the same for a hand-written golden test.
- Worked example: `examples/gallery/localization.yaml` (keys in `strings/en.yaml` and `strings/fr.yaml`; the gallery's
  `fonts.yaml` swaps the `pixel` face to Inter under `fr`). Its discovered golden is `en`; `localization-fr` is a test
  in `crates/ludion-testkit/tests/gallery.rs`.

## check-scene

`ludion check-scene` loads the content root's `kind: strings` and `kind: locales` docs when the scene has a key on a
`UiText`, `Text`, `UiList`, `UiRadial` or `UiTooltip`. A key the default locale lacks is `L1715` (error, at the key field:
`.../key`, `.../title_key`, `.../items/0/key`, `.../items/0/detail_key`). Each locale's string, with `{placeholders}`
removed, is checked against that locale's face: characters it lacks are `L1256` (warning) naming the locale. A locale
without the key is checked with the default's string. An unkeyed line is checked once, against the base face. A tooltip's face is the first `UiTooltipView`'s.

## Gotchas

- A keyed text on an engine without `.localization()` draws its authored `text` and warns `L5139` once.
- Keyed text on a presentation entity is not re-resolved in play, since `localize_text` is a sim system: spawned in play it
  draws its authored `text`, and one from the scene keeps the locale it loaded with. A `UiTooltip` is the exception:
  `ui_tooltip_step` resolves it.
- `localization::text` and `format_text` resolve a key for game code (a toast, a log line); they use the active locale.
- A system that writes list or wheel items after `localize_text` in the same tick draws the authored text of a changed
  keyed item for that frame, as `set_text_args` does: call `.localization()` after the systems that write items.
- A locale draws with the face the component names, or that locale's override (see Per-locale faces). Fallback chains
  do not exist: a locale whose characters its face lacks draws `.notdef` glyphs.
- Plurals, gender, right-to-left and CJK shaping are not handled.
- Codes: `L1722` bad locales doc, `L1723` unlisted strings locale, `L5139`/`L5140` warnings.
- Run the example: `cargo run -p ludion --example dialogue`.
