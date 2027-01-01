// One control for what a mesh draws, in place of the choice of a variant and then of its file.

import { useEffect, useRef } from 'react'
import type { FieldNode, OverrideProps } from '../fields/index.ts'
import { FieldView } from '../fields/FieldView.tsx'
import { AssetPicker } from '../pickers/AssetPicker.tsx'
import { assetCache } from '../pickers/assetCache.ts'
import type { AssetSource } from '../pickers/source.ts'
import { useResource } from '../pickers/useResource.ts'
import { Button, showToast } from '../ui/index.ts'
import { BUILT_IN, chosenModel, MODEL_KINDS, shapeFor } from './meshShape.ts'
import styles from './ModelField.module.css'

/** The settings of a part, when every object holds a part of the same model. */
function partOf(node: FieldNode): { settings: readonly FieldNode[]; assembly: string } | null {
  if (node.kind !== 'variant' || node.chosen !== 'assembly_part') return null
  const file = node.fields.find((field) => field.pointer.endsWith('/assembly'))
  if (file === undefined || file.mixed || typeof file.value !== 'string') return null
  return { settings: node.fields.filter((field) => field !== file), assembly: file.value }
}

export function ModelField({ node, commit, assets }: OverrideProps & { readonly assets: AssetSource }) {
  const { value: list } = useResource(assetCache(assets).list(MODEL_KINDS))
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    return () => void (mounted.current = false)
  }, [])
  const part = partOf(node)
  const choose = async (choice: string) => {
    let shape = shapeFor(choice, list?.assets ?? [])
    // A file dropped before the list arrived: its kind is not to be guessed.
    if (shape === undefined) {
      const fresh = await assets.list(MODEL_KINDS).catch(() => null)
      if (!mounted.current) return
      shape = shapeFor(choice, fresh?.assets ?? [])
    }
    if (shape === undefined) {
      showToast({ message: 'That file is not in the list yet. Choose it again in a moment.', error: true })
    } else commit(shape)
  }
  return (
    <div className={styles.model}>
      <AssetPicker
        source={assets}
        label={node.label}
        kinds={MODEL_KINDS}
        value={part?.assembly ?? chosenModel(node.value)}
        mixed={node.mixed && part === null}
        extras={BUILT_IN}
        onChange={(choice) => {
          if (choice !== null) void choose(choice)
        }}
      />
      {part && (
        <>
          {part.settings.map((field) => (
            <FieldView key={field.pointer} node={field} />
          ))}
          <Button size="small" onClick={() => commit({ assembly: part.assembly })}>
            Whole model
          </Button>
        </>
      )}
    </div>
  )
}
