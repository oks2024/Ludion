// Over the picture: what is wrong, in which file, on which line.

import { Icon } from '../../ui/icons.tsx'
import type { FileProblem } from './watchedFile.ts'
import styles from './FileProblemBar.module.css'
import '../../ui/tokens.css'

/** Goes in a positioned parent, whose picture it covers without moving it. The bar says the line,
 *  so a message never does. */
export function FileProblemBar({
  problem,
  hasPicture,
}: {
  problem: FileProblem | null
  hasPicture: boolean
}) {
  if (!problem) return null
  const { message, file, line, detail } = problem
  return (
    <div className={styles.bar} role="alert">
      <span className={styles.icon}>
        <Icon name="warning" />
      </span>
      <div className={styles.text}>
        <div>{message}</div>
        <div className={styles.where}>
          {file}
          {line !== null && `, line ${line}`}
        </div>
        {detail !== undefined && <div className={styles.where}>{detail}</div>}
        {hasPicture && <div className={styles.where}>The last good picture is shown.</div>}
      </div>
    </div>
  )
}
