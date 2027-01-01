import { describe, expect, it } from 'vitest';
import { stageSubject } from './stageSubject';

describe('stageSubject', () => {
  it('leaves the second model on the stage when the first one was slow', async () => {
    const stood: unknown[] = [];
    const client = {
      call: async (request: unknown) => {
        const { method, params } = request as { method: string; params: { component: string; value?: unknown } };
        if (method === 'component.set' && params.component === 'Mesh') stood.push(params.value);
        return { kind: 'component_value', value: {} };
      },
    } as Parameters<typeof stageSubject>[0];
    let firstIsCurrent = true;
    let arrive = () => {};
    const slow = new Promise<void>((resolve) => (arrive = resolve));

    const first = slow.then(() => stageSubject(client, 1 as never, { shape: 'first' }, 1, () => firstIsCurrent));
    firstIsCurrent = false;
    await stageSubject(client, 1 as never, { shape: 'second' }, 1, () => true);
    arrive();
    await first;

    expect(stood).toEqual([{ shape: 'second' }]);
  });
});
