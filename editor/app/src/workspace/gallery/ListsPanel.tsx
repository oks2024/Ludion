import { useState } from 'react'
import { Icon, Splitter, VirtualGrid, VirtualList } from '../ui'
import { Block } from './Block.tsx'
import styles from './Gallery.module.css'

const name = (i: number) =>
  i === 3 ? 'a-very-long-object-name-that-runs-past-the-edge-of-the-panel' : `crate-${i + 1}`

export function ListsPanel() {
  const [row, setRow] = useState(1)
  const [card, setCard] = useState(0)
  const [width, setWidth] = useState(140)
  const [height, setHeight] = useState(36)
  return (
    <div className={styles.panel}>
      <Block title="List of 2,000 rows">
        <div className={styles.box}>
          <VirtualList
            label="Objects"
            count={2000}
            rowHeight={26}
            active={row}
            onActiveChange={setRow}
            renderRow={(i) => (
              <>
                <Icon name="cube" />
                <span className={styles.cardName} style={{ marginTop: 0 }}>
                  {name(i)}
                </span>
              </>
            )}
          />
        </div>
      </Block>
      <Block title="Cards">
        <div className={styles.box} style={{ height: 250 }}>
          <VirtualGrid
            label="Assets"
            count={500}
            active={card}
            onActiveChange={setCard}
            cardHeight={(w) => (w - 12) * 0.75 + 48}
            renderCard={(i) => (
              <>
                <div className={styles.thumb}>
                  <Icon name={i % 2 ? 'spark' : 'scene'} />
                </div>
                <span className={styles.cardName}>{name(i)}</span>
                <span className={styles.cardKind}>Voxel model</span>
              </>
            )}
          />
        </div>
      </Block>
      <Block title="Splitters">
        <div className={styles.split}>
          <div style={{ width }}>Left, {width} px</div>
          <Splitter
            label="Resize left panel"
            orientation="vertical"
            size={width}
            min={80}
            max={220}
            defaultSize={140}
            onChange={setWidth}
          />
          <div style={{ flex: 1 }}>Rest</div>
        </div>
        <div className={styles.split} style={{ flexDirection: 'column' }}>
          <div style={{ flex: 1 }}>Rest</div>
          <Splitter
            label="Resize bottom panel"
            orientation="horizontal"
            invert
            size={height}
            min={24}
            max={60}
            defaultSize={36}
            onChange={setHeight}
          />
          <div style={{ height }}>Bottom, {height} px</div>
        </div>
      </Block>
    </div>
  )
}
