---
description: Rendering many frames from host code: raw RGBA pixels, and PNGs with fast compression
---

# Offline frames

**Scope:** a tool of yours that steps an `Engine` and renders frames for a film, a trailer or a
thumbnail sheet. Turning a recorded session into numbered PNGs needs no code:
`--replay-frames` in `ludion docs running`.

## The loop

`Engine::render_rgba` returns the image `render_png` would encode, as pixels. At 1920x1080 the
default PNG encoding can take longer than the render itself, so pick what the next tool reads:

```rust
use std::io::Write;

use ludion::PngCompression;
use ludion::prelude::*;

fn film(engine: &mut Engine, encoder: &mut impl Write) -> Result<(), Box<dyn std::error::Error>> {
    // RenderedImage { width, height, rgba }
    let frame = engine.render_rgba(1920, 1080).map_err(|d| d.to_string())?;
    // Either a pipe to a video encoder, with no PNG at all:
    encoder.write_all(&frame.rgba)?;
    // or a numbered file:
    let png = frame.encode_png_with(PngCompression::Fast).map_err(|d| d.to_string())?;
    std::fs::write("frame-00000.png", png)?;
    Ok(())
}
```

A pipe into `ffmpeg` reads the raw pixels with
`-f rawvideo -pix_fmt rgba -s 1920x1080 -framerate 60 -i -`.

## Rules

- `rgba` is 8-bit sRGB, four bytes a pixel, tightly packed, top row first.
- The same tick gives the same pixels every time on one adapter, and so the same PNG bytes for one
  compression. `render_rgba` steps nothing.
- `PngCompression::Balanced` is what `render_png` and `encode_png` use; keep it for images you store
  or commit. `Fast` holds the same pixels, encodes about ten times
  faster at 1080p, and makes a file two to four times larger.
- `--frames-out` writes `Fast` PNGs.

## Gotchas

- `Fast` and `Balanced` bytes differ: compare images by pixels, never by file bytes, unless both used
  the same compression.
- No GPU adapter is `L2003`, as for `render_png`.

## Next

- `ludion docs running` — `--replay-frames`, `--render-out`.
- `ludion docs replays` — recording a run to film.
- `ludion docs verify-loop` — golden images in `cargo test`.
