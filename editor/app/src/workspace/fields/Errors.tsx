import { useContext } from 'react'
import { ErrorsContext } from './context.ts'
import styles from './form.module.css'

export function Errors({ pointer }: { pointer: string }) {
  const errors = useContext(ErrorsContext).get(pointer)
  return errors?.map((error) => (
    <p key={`${error.pointer}:${error.message}`} className={styles.error} role="alert">
      {error.message} {error.help}
    </p>
  ))
}
