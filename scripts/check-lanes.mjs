// The order between check.mjs's derived-import sync and the gates that read the trees it replaces.

// Returns the heavy lane followed by one lane per reader. A reader starts once the sync has ended, or
// once none will run; a failed or skipped sync never skips it, so it gives its own verdict.
//
// `heavy` is null when out of scope (the lane is then `idle`), else
// `{ shaderDrift, bins, copyBins, importSync(copied), rest(copied, syncDone) }`, with `bins` null when
// the run needs no binaries. `run` runs one step; `skipped(name, reason)` is the result of one that
// did not run.
export function importLanes({ run, skipped, heavy, idle, readers }) {
  let release;
  const released = new Promise((resolve) => { release = resolve; });
  const sync = async (copied) => {
    try {
      return await run(heavy.importSync(copied));
    } finally {
      release();
    }
  };
  const noSync = (reason) => {
    release();
    return Promise.resolve(skipped('import-sync', reason));
  };
  const lane = async () => {
    if (!heavy) return idle;
    const out = [await run(heavy.shaderDrift)];
    if (!heavy.bins) {
      out.push(skipped('bins', 'out of scope'));
      return [...out, ...await heavy.rest(null, noSync('out of scope'))];
    }
    const bins = await run(heavy.bins);
    out.push(bins);
    const copied = bins.ok ? heavy.copyBins() : null;
    const syncDone = copied ? sync(copied) : noSync('bins failed');
    return [...out, ...await heavy.rest(copied, syncDone)];
  };
  // `finally`: a lane that throws before the sync must not leave a reader waiting.
  return [lane().finally(release), ...readers.map((reader) => released.then(reader))];
}
