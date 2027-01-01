import { useId, useMemo, useState, type KeyboardEvent, type RefObject } from 'react'
import { kindLabel } from '../assets.ts'
import { Button, Chip, ChipRow, EmptyState, SearchBox, Spinner, VirtualGrid } from '../ui/index.ts'
import { nextCard } from '../ui/listKeys.ts'
import { AssetCard } from './AssetCard.tsx'
import { assetCache } from './assetCache.ts'
import { kindsPhrase, NO_PATH } from './assetFilter.ts'
import styles from './AssetPopup.module.css'
import { choiceKey, choices, choiceValue, type Choice, type ExtraChoice } from './choices.ts'
import { readRecents } from './recents.ts'
import type { AssetSource } from './source.ts'
import { useCursor } from './useCursor.ts'
import { useResource } from './useResource.ts'

export interface AssetPopupProps {
  source: AssetSource
  label: string
  kinds: readonly string[]
  value: string | null
  mixed: boolean
  extras: readonly ExtraChoice[]
  mayBeEmpty: boolean
  search: RefObject<HTMLInputElement | null>
  onChoose: (choice: Choice) => void
}

const PAGE_ROWS = 3

export function AssetPopup(props: AssetPopupProps) {
  const { source, value, mixed, extras, mayBeEmpty, onChoose } = props
  // By content: an inline array must not sort the files again.
  const kindsKey = props.kinds.join(',')
  const kinds = useMemo(() => (kindsKey ? kindsKey.split(',') : []), [kindsKey])
  const resource = assetCache(source).list(kinds)
  const { value: list, error } = useResource(resource)
  const [query, setQuery] = useState('')
  const [chip, setChip] = useState<string | null>(null)
  const [recent] = useState(() => readRecents(kinds))
  const id = useId()
  const shown = useMemo(
    () => choices({ assets: list?.assets ?? [], kinds, chip, query, recent, extras, mayBeEmpty }),
    [list, kinds, chip, query, recent, extras, mayBeEmpty],
  )
  const isCurrent = (choice: Choice) => !mixed && choiceValue(choice) === value
  const keys = useMemo(() => shown.map(choiceKey), [shown])
  const opening = query ? Math.min(0, shown.length - 1) : shown.findIndex(isCurrent)
  const { active, move, reset } = useCursor(keys, opening)
  const empty = list && list.complete && shown.length === 0
  const listShown = !(error && !list) && !empty && shown.length > 0

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Enter') {
      event.preventDefault()
      if (listShown && shown[active]) onChoose(shown[active])
      return
    }
    // While there is text, the sideways keys belong to it.
    if (query && ['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return
    const grid = event.currentTarget.closest('[data-asset-popup]')?.querySelector('[role="grid"]')
    const columns = Number(grid?.getAttribute('aria-colcount') ?? 1)
    const next = nextCard(event.key, active, shown.length, columns, PAGE_ROWS)
    if (next === null) return
    event.preventDefault()
    move(next)
  }

  const activeChoice = shown[active]
  return (
    <div className={styles.popup} data-asset-popup="">
      <SearchBox
        ref={props.search}
        label={`Search ${props.label.toLowerCase()}`}
        placeholder="Search"
        value={query}
        onChange={(next) => {
          setQuery(next)
          reset()
        }}
        onKeyDown={onKeyDown}
        aria-activedescendant={listShown && activeChoice ? `${id}-${active}` : undefined}
      />
      {kinds.length > 1 && (
        <ChipRow label="Kind of file">
          {[null, ...kinds].map((kind) => (
            <Chip
              key={kind ?? ''}
              selected={chip === kind}
              onClick={() => {
                setChip(kind)
                reset()
              }}
            >
              {kind === null ? 'All' : kindLabel(kind)}
            </Chip>
          ))}
        </ChipRow>
      )}
      <div className={styles.body}>
        {error && !list ? (
          <div className={styles.message} role="alert">
            <p>The list of files could not be read: {error}</p>
            <Button onClick={resource.reload}>Try again</Button>
          </div>
        ) : empty ? (
          query ? (
            <EmptyState
              icon="search"
              title="Nothing matches"
              text="Try a shorter word, or clear the search."
            />
          ) : (
            <EmptyState
              icon="folder"
              title="No files to choose yet"
              text={`Put a ${kindsPhrase(kinds)} file in the project folder. It appears here by itself.`}
            />
          )
        ) : shown.length === 0 ? (
          <div className={styles.message}>
            <Spinner />
            <p>Reading the project’s files…</p>
          </div>
        ) : (
          <VirtualGrid
            label={props.label}
            count={shown.length}
            minCardWidth={80}
            cardHeight={(width) => ((width - 10) * 3) / 4 + (kinds.length > 1 ? 46 : 32)}
            active={active}
            onActiveChange={move}
            onActivate={(index) => onChoose(shown[index])}
            renderCard={(index) => (
              <AssetCard
                id={`${id}-${index}`}
                choice={shown[index]}
                source={source}
                current={isCurrent(shown[index])}
                showKind={kinds.length > 1}
                onChoose={() => {
                  move(index)
                  onChoose(shown[index])
                }}
              />
            )}
          />
        )}
      </div>
      {error && list && (
        <div className={styles.notice} role="alert">
          <span>Not all files could be read: {error}</span>
          <Button size="small" onClick={resource.reload}>
            Try again
          </Button>
        </div>
      )}
      <div className={styles.footer} aria-live="polite">
        {activeChoice?.type === 'asset'
          ? choiceValue(activeChoice) === undefined
            ? NO_PATH
            : activeChoice.asset.file
          : list && !list.complete
            ? 'Still reading the project’s files…'
            : ''}
      </div>
    </div>
  )
}
