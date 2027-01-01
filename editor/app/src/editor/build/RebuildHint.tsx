import { useState } from 'react';
import { GAME_SLOT } from '../../shell/host';
import { Button, IconButton } from '../../workspace/ui';
import { forProject, rebuildHint } from './model';
import { useBuildState } from './useBuildState';
import './RebuildHint.css';

interface RebuildHintProps {
  readonly projectDir: string;
  readonly onRebuild: () => void;
}

/** Says that the running game is older than its code. Closed, it stays away until the next run. */
export function RebuildHint({ projectDir, onRebuild }: RebuildHintProps) {
  const build = useBuildState(GAME_SLOT);
  const [closed, setClosed] = useState<number | null>(null);
  if (
    build === null ||
    !forProject(build.state, projectDir) ||
    !rebuildHint(build.state) ||
    closed === build.state.run
  ) {
    return null;
  }
  const { run } = build.state;
  return (
    <div className="ws rebuild-hint" role="status">
      <span className="rebuild-hint-text">The game's code changed since it was built.</span>
      <Button onClick={onRebuild}>Rebuild</Button>
      <IconButton icon="close" label="Close" size="small" onClick={() => setClosed(run)} />
    </div>
  );
}
