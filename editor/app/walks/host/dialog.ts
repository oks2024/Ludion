// `@tauri-apps/plugin-dialog`: answered from the walk's queue. A dialog nobody queued an answer for
// fails the walk.

import type { Commands, HostContext } from './context.ts';

/** `true`/`false` answers a yes-or-no question; a path or `null` (cancelled) the folder picker. */
export type DialogAnswer = boolean | string | null;

export function dialogHost(ctx: HostContext): { commands: Commands; queue: DialogAnswer[] } {
  const queue: DialogAnswer[] = [];
  const next = (what: string): DialogAnswer => {
    const answer = queue.shift();
    if (answer === undefined) {
      ctx.fail(`a dialog nobody expected: ${what} (queue an answer with \`w.answerDialog\`)`);
      return null;
    }
    return answer;
  };
  return {
    queue,
    commands: {
      'plugin:dialog|open': ({ options }) => next(`open ${JSON.stringify(options)}`),
      'plugin:dialog|message': ({ message, buttons }) => {
        const yes = next(`"${String(message)}"`) === true;
        if (typeof buttons === 'object' && buttons !== null) {
          const labels = Object.values(buttons).flat().map((b) => (typeof b === 'object' && b !== null ? Object.values(b) : b)).flat();
          return String(labels[yes ? 0 : 1] ?? (yes ? 'Yes' : 'No'));
        }
        const name = String(buttons ?? 'YesNo');
        return name.startsWith('Ok') ? (yes ? 'Ok' : 'Cancel') : yes ? 'Yes' : 'No';
      },
    },
  };
}
