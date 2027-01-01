import type { PanelDef } from './contract.ts'
import { useProblemCount } from './problems/useProblemCount.ts'

/** In tab order. */
export const PANELS: readonly PanelDef[] = [
  {
    id: 'assets',
    title: 'Assets',
    icon: 'folder',
    load: () => import('./assets/AssetsPanel.tsx'),
  },
  {
    id: 'problems',
    title: 'Problems',
    icon: 'warning',
    load: () => import('./problems/ProblemsPanel.tsx'),
    useBadge: useProblemCount,
  },
]
