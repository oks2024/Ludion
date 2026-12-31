// Every `scene.load` this editor sends on the main session. A load keeps the pause, but a game built
// on an older engine starts again, so in Edit mode the pause is sent once more: left running, the
// strip would lie and every save would ask about a played world. A load by another client is theirs
// to pause.

export interface SceneLoadDeps {
  /** Sends the load; rejects when it is refused. */
  readonly load: () => Promise<unknown>;
  readonly mode: () => 'play' | 'edit';
  readonly pause: () => Promise<unknown>;
  readonly resume: () => Promise<unknown>;
  /** The pause failed: the strip must show Play, with the reason. */
  readonly pauseFailed: (error: unknown) => void;
}

export async function loadScene(deps: SceneLoadDeps): Promise<void> {
  await deps.load();
  // The mode at the reply: the human may have switched while the load was on its way.
  if (deps.mode() !== 'edit') {
    return;
  }
  try {
    await deps.pause();
    // Play was pressed meanwhile; its resume went out ahead of the pause.
    if (deps.mode() !== 'edit') {
      await deps.resume();
    }
  } catch (error) {
    deps.pauseFailed(error);
  }
}
