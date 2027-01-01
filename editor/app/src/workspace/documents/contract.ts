// What a viewer brings to open a file in a tab.

import type { ComponentType } from 'react'
import type { AssetRef } from '../assets.ts'
import type { IconName } from '../ui/icons.tsx'

/** Light: always loaded. */
export interface DocumentKind {
  readonly id: string
  readonly label: string
  readonly icon: IconName
  /** The highest priority wins; 0 when left out. */
  readonly opens: { readonly kinds: readonly string[]; readonly priority?: number }
  /** The asset's name when left out. */
  title?(asset: AssetRef): string
  /** At most one tab, without a close button; another asset takes its place. */
  readonly single?: true
  /** Runs before the tab changes; false: nothing opens. */
  beforeOpen?(asset: AssetRef): Promise<boolean>
  load(): Promise<DocumentModule>
}

export interface DocumentModule<M extends DocumentModel = any> {
  createModel(asset: AssetRef, host: DocumentHost): M
  readonly Main: ComponentType<{ model: M }>
  /** Replaces the object list. */
  readonly Side?: ComponentType<{ model: M }>
  readonly Inspector?: ComponentType<{ model: M }>
  readonly Toolbar?: ComponentType<{ model: M }>
}

/** A tab's state, held outside React: a hidden tab is unmounted and its model stays. */
export interface DocumentModel {
  /** Writes the document. Never rejects for an expected failure; `why` is a plain sentence. */
  save?(): Promise<{ saved: true } | { saved: false; why: string }>
  /** One step of the document's own history; `DocumentHost.setHistory` says whether there is one. */
  undo?(): void
  redo?(): void
  /** The tab came to the front or left it: stop polls and clocks. */
  setShown?(shown: boolean): void
  dispose(): void | Promise<void>
}

export interface DocumentHost {
  readonly tabId: string
  /**
   * Sets or clears the mark of `part`, one of several things a tab edits; left out, it is the
   * document itself. The tab is unsaved while any part is.
   */
  setUnsaved(unsaved: false, how?: undefined, part?: string): void
  /** `how`: what throws the edits away, or the key under which `unsavedList` has them already. */
  setUnsaved(unsaved: true, how: (() => void) | { listedAs: string }, part?: string): void
  /** What undo and redo would do now, as in "Undo <label>"; null: nothing. */
  setHistory(history: { readonly undo: string | null; readonly redo: string | null }): void
}
