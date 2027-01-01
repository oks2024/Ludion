// The shared parts with sample data, for the dev server.

import { useState } from 'react'
import { Facts, InspectorPane } from '../shared/Facts.tsx'
import { FileProblemBar } from '../shared/FileProblemBar.tsx'
import { SideList } from '../shared/SideList.tsx'
import '../../ui'
import styles from './parts.module.css'

const swatch = (colour: string) => (
  <span style={{ width: 12, height: 12, borderRadius: 2, background: colour }} />
)

const groups = [
  {
    title: 'Animations',
    items: [
      { id: 'bank', name: 'ship/bank', detail: '8 fps', picture: swatch('#8890a8') },
      { id: 'burst', name: 'explosion/burst', detail: '12 fps', picture: swatch('#e9a23b') },
    ],
  },
  {
    title: 'Frames',
    items: Array.from({ length: 58 }, (_, i) => ({
      id: `frame-${i}`,
      name: `ship/f${i}`,
      picture: swatch('#54a6e8'),
    })),
  },
  { title: 'Parts', items: [], empty: 'This sprite has no parts.' },
]

const problem = {
  message: 'This file has a mistake, so it cannot be read.',
  detail: 'Flow sequence must end with a ]',
  file: 'sprites/gallery.atlas.yaml',
  line: 12,
}

export function Parts() {
  const [selected, setSelected] = useState('bank')
  return (
    <div className={`ws ${styles.page}`}>
      <div className={styles.side}>
        <SideList label="Sprite" groups={groups} selected={selected} onSelect={setSelected} />
      </div>
      <div className={styles.main}>
        {[true, false].map((hasPicture) => (
          <div key={String(hasPicture)} className={styles.stage}>
            <FileProblemBar problem={problem} hasPicture={hasPicture} />
          </div>
        ))}
      </div>
      <div className={styles.inspector}>
        <InspectorPane title="ship/bank">
          <Facts
            rows={[
              { label: 'Speed', value: '8 frames per second' },
              { label: 'Loop', value: 'Yes' },
              { label: 'Frame size', value: '16 by 12 pixels' },
              { label: 'Scale', value: '16 pixels per metre', description: 'Size in the game' },
            ]}
          />
        </InspectorPane>
      </div>
    </div>
  )
}
