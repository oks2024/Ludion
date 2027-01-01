// The wait between committing a field and saving: a save sent before the edit is answered and counted
// would leave the scene marked unsaved, or write it without the edit.

import { gateFor } from '../editor/editGate';
import type { ProtocolClient } from '../protocol/client';

/** How long the engine has to answer before the save is given up. */
export const SETTLE_MS = 5000;

/** `settled`: every write is answered and recorded, and none was refused. */
export type Settled = 'settled' | 'refused' | 'unanswered' | 'replaced';

/**
 * How the writes `client` has sent have ended. `unanswered`: the connection is lost, no answer came in
 * {@link SETTLE_MS}, or `current` is another client by then. Call it before the reply to a write can
 * have arrived, so that a refusal of it is counted.
 */
export async function settleWrites(client: ProtocolClient, current: () => unknown): Promise<Settled> {
  // `onClose` does not fire again for a connection that is lost already.
  if (!client.isConnected) return 'unanswered';
  const gate = gateFor(client);
  const refusals = gate.refusals();
  let stop = (): void => {};
  const givenUp = new Promise<'unanswered'>((resolve) => {
    const timer = setTimeout(() => resolve('unanswered'), SETTLE_MS);
    const off = client.onClose(() => resolve('unanswered'));
    stop = () => {
      clearTimeout(timer);
      off();
    };
  });
  // An empty step runs once the writes sent before it are answered.
  const answered = gate
    .step(async () => ({ remaps: [], refs: new Map() }))
    .then(async (ran) => {
      // One more task, so that the edit is counted before the save notes what it covers.
      await new Promise((done) => setTimeout(done, 0));
      return ran === null ? ('replaced' as const) : ('settled' as const);
    });
  try {
    const ended = await Promise.race([answered, givenUp]);
    // A lost connection rejects the writes, which answers them too.
    if (ended === 'unanswered' || !client.isConnected || current() !== client) return 'unanswered';
    return ended === 'settled' && gate.refusals() !== refusals ? 'refused' : ended;
  } finally {
    stop();
  }
}
