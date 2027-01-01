// The mockup's other bottom panels as text, so that the strip can be seen full.

import type { PanelDef } from '../panels/contract.ts'
import type { IconName } from '../ui/icons.tsx'

const panel = (id: string, title: string, icon: IconName, lines: readonly string[]): PanelDef => ({
  id,
  title,
  icon,
  load: async () => ({
    default: () => (
      <div style={{ padding: '8px 14px', color: 'var(--text-2)' }}>
        {lines.map((line) => (
          <p key={line} style={{ margin: '4px 0' }}>
            {line}
          </p>
        ))}
      </div>
    ),
  }),
})

export const DEMO_PANELS: readonly PanelDef[] = [
  panel('timeline', 'Timeline', 'clock', ['guard: walk, 1.0 s', 'Events: footstep, footstep']),
  panel('profiler', 'Profiler', 'chart', ['Physics 0.88 ms', 'Perception 0.34 ms', 'Patrol 0.21 ms']),
  panel('code', 'Code', 'code', ['// Walks each guard along its route and waits at every point.']),
  panel('agent', 'Agent', 'bot', ['Ask the agent to change the scene.']),
]
