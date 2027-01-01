import styles from './Details.module.css'

/** Technical text, closed until asked for. */
export function Details({ text }: { text: readonly string[] }) {
  return (
    <details className={styles.details}>
      <summary>Details</summary>
      {text.map((paragraph) => (
        <p key={paragraph}>{paragraph}</p>
      ))}
    </details>
  )
}
