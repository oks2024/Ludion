import { createContext, useContext } from 'react'
import styles from './layer.module.css'

export const InDialog = createContext(false)

/** The z-index class for a popup positioner: above the dialog it was opened from. */
export function useLayerClass(): string {
  return useContext(InDialog) ? styles.overDialog : styles.menu
}
