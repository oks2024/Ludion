import { useEffect, useState } from 'react'
import { useStore } from 'zustand'
import { toDiagnostic } from '../../../viewer/diagnostic'
import { kindLabel, type AssetRef } from '../../assets.ts'
import { DOCUMENT_KINDS, kindFor } from '../../documents/kinds.ts'
import { useDocuments } from '../../store/documents.ts'
import { useProject } from '../../store/project.ts'
import { useScene } from '../../store/scene.ts'
import {
  Chip,
  ChipRow,
  EmptyState,
  Icon,
  SearchBox,
  showToast,
  Spinner,
  VirtualGrid,
  type IconName,
} from '../../ui/index.ts'
import { windowServices } from '../../windowServices.ts'
import { revealStore } from './reveal.ts'
import styles from './AssetsPanel.module.css'

const ICONS: Record<string, IconName> = {
  scene: 'scene',
  character: 'person',
  voxel: 'cube',
  sprite: 'image',
  texture: 'image',
  image: 'image',
  sound: 'sound',
  prefab: 'prefab',
  pattern: 'spark',
}

/** The viewer's icon where there is one, else one for the kind. */
const iconOf = (asset: AssetRef): IconName =>
  ICONS[asset.kind] ?? kindFor(asset, DOCUMENT_KINDS)?.icon ?? 'cube'

const NONE: readonly AssetRef[] = []

function Assets({ project }: { project: string }) {
  const openAsset = useDocuments((s) => s.openAsset)
  /** Null until the list arrives. */
  const [list, setList] = useState<readonly AssetRef[] | null>(null)
  const [failure, setFailure] = useState<string | null>(null)
  const [attempt, setAttempt] = useState(0)
  const assets = list ?? NONE
  const [query, setQuery] = useState('')
  const [kind, setKind] = useState<string | null>(null)
  const [active, setActive] = useState(-1)
  const wanted = useStore(revealStore, (s) => s.file)
  const scene = useScene((s) => s.work.savePath)
  const epoch = useScene((s) => s.epoch)

  // Files are made outside the window, so coming back to it asks again.
  useEffect(() => {
    const again = () => setAttempt((n) => n + 1)
    window.addEventListener('focus', again)
    return () => window.removeEventListener('focus', again)
  }, [])

  useEffect(() => {
    let cancelled = false
    windowServices()
      .listAssets()
      .then(
        (found) => {
          if (cancelled) return
          setList(found)
          setFailure(null)
        },
        (error) => !cancelled && setFailure(toDiagnostic(error).message),
      )
    return () => {
      cancelled = true
    }
  }, [project, attempt, scene, epoch])

  const needle = query.trim().toLowerCase()
  const shown = assets.filter(
    (asset) => (kind === null || asset.kind === kind) && asset.name.toLowerCase().includes(needle),
  )
  const kinds = [...new Set(assets.map((asset) => asset.kind))]

  useEffect(() => {
    if (wanted === null) return
    const at = assets.findIndex((asset) => asset.file === wanted)
    if (at < 0) return
    setQuery('')
    setKind(null)
    setActive(at)
    revealStore.setState({ file: null })
  }, [wanted, assets])

  const retry = () => {
    setFailure(null)
    setAttempt((n) => n + 1)
  }

  const activate = async (index: number) => {
    const asset = shown[index]
    if (asset === undefined) return
    if ((await openAsset(asset)) === 'noViewer') {
      showToast({ message: 'There is no viewer for this kind of file yet.' })
    }
  }

  const choose = (next: string | null) => {
    setKind(next)
    setActive(-1)
  }

  return (
    <div className={styles.panel}>
      <div className={styles.filters}>
        <SearchBox
          label="Find an asset"
          value={query}
          onChange={(next) => {
            setQuery(next)
            setActive(-1)
          }}
          className={styles.search}
        />
        <ChipRow label="Kind">
          <Chip selected={kind === null} onClick={() => choose(null)}>
            All
          </Chip>
          {kinds.map((k) => (
            <Chip key={k} selected={kind === k} onClick={() => choose(k)}>
              {kindLabel(k)}
            </Chip>
          ))}
        </ChipRow>
      </div>
      {failure !== null ? (
        <EmptyState
          icon="warning"
          title="The assets could not be listed."
          text={failure}
          action={{ label: 'Retry', run: retry }}
        />
      ) : list === null ? (
        <div className={styles.loading}>
          <Spinner label="Listing the assets" />
        </div>
      ) : list.length === 0 ? (
        <EmptyState icon="folder" title="This project has no assets yet." />
      ) : shown.length === 0 ? (
        <EmptyState icon="search" title="No asset matches." />
      ) : (
        <VirtualGrid
          className={styles.grid}
          label="Assets"
          count={shown.length}
          cardHeight={(width) => Math.round((width - 12) * 0.75) + 49}
          active={active}
          onActiveChange={setActive}
          onActivate={(index) => void activate(index)}
          renderCard={(index) => {
            const asset = shown[index]!
            return (
              <>
                <span className={styles.thumbnail}>
                  <Icon name={iconOf(asset)} />
                </span>
                <span className={styles.name}>{asset.name}</span>
                <span className={styles.kind}>{kindLabel(asset.kind)}</span>
              </>
            )
          }}
        />
      )}
    </div>
  )
}

export default function AssetsPanel() {
  const project = useProject((s) => s.projectDir())
  if (project === '') return <EmptyState icon="folder" title="Open a project to see its assets." />
  return <Assets key={project} project={project} />
}
