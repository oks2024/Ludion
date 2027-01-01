import { useState } from 'react'
import { toDiagnostic } from '../../viewer/diagnostic'
import { services } from '../services.ts'
import { useSession } from '../store/session.ts'
import { Dialog } from '../ui/index.ts'
import { windowServices } from '../windowServices.ts'
import { connectDialogStore, useConnectDialog } from './connectDialog.ts'
import styles from './ConnectDialog.module.css'

const close = () => connectDialogStore.setState({ open: false })

function Form() {
  const url = useSession((s) => s.url)
  const version = useSession((s) => s.hello?.engine_version)
  const [address, setAddress] = useState(url)
  const connect = () => {
    close()
    windowServices()
      .connect(address.trim())
      .catch((error) => services().report(toDiagnostic(error)))
  }
  return (
    <Dialog
      open
      onClose={close}
      title="Connect to another engine"
      actions={[
        { label: 'Cancel', run: close },
        {
          label: 'Connect',
          run: connect,
          kind: 'primary',
          disabledReason: address.trim() === '' ? 'Type an address first.' : undefined,
        },
      ]}
    >
      <form
        className={styles.form}
        onSubmit={(event) => {
          event.preventDefault()
          if (address.trim() !== '') connect()
        }}
      >
        <label className={styles.label}>
          Address
          <input
            className={styles.input}
            value={address}
            spellCheck={false}
            onChange={(event) => setAddress(event.target.value)}
          />
        </label>
        <p className={styles.note}>
          Present address: {url}
          {version !== undefined && `, engine version ${version}`}
        </p>
      </form>
    </Dialog>
  )
}

export function ConnectDialog() {
  return useConnectDialog() ? <Form /> : null
}
