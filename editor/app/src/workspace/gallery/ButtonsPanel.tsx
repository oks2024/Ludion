import { useState } from 'react'
import {
  Badge,
  Button,
  Chip,
  ChipRow,
  ContextMenu,
  Dialog,
  Icon,
  ICON_NAMES,
  IconButton,
  Menu,
  Pill,
  showToast,
  Tabs,
  Tooltip,
  type MenuEntry,
} from '../ui'
import { Block } from './Block.tsx'
import styles from './Gallery.module.css'

const NO_GAME = 'Start the game first'

export function ButtonsPanel() {
  const [tool, setTool] = useState('move')
  const [colliders, setColliders] = useState(true)
  const [pane, setPane] = useState<'inspector' | 'world'>('inspector')
  const [dock, setDock] = useState('assets')
  const [chip, setChip] = useState('All')
  const [dialog, setDialog] = useState<'none' | 'ask' | 'busy'>('none')

  const say = (message: string) => () => showToast({ message })
  const items: MenuEntry[] = [
    { kind: 'item', label: 'Frame in view', shortcut: 'F', run: say('Framed') },
    { kind: 'item', label: 'Rename', shortcut: 'F2', run: say('Rename') },
    { kind: 'item', label: 'Duplicate', shortcut: 'Mod+D', run: say('Duplicated') },
    {
      kind: 'item',
      label: 'Paste',
      shortcut: 'Mod+V',
      disabledReason: 'Copy an object first',
      run: say('Pasted'),
    },
    { kind: 'separator' },
    { kind: 'heading', label: 'Show' },
    {
      kind: 'item',
      label: 'Colliders',
      checked: colliders,
      run: () => setColliders((on) => !on),
    },
    {
      kind: 'submenu',
      label: 'Add',
      icon: 'plus',
      items: [
        { kind: 'item', label: 'Cube', icon: 'cube', run: say('Cube added') },
        { kind: 'item', label: 'Lamp', icon: 'bulb', hint: 'A light in all directions', run: say('Lamp added') },
      ],
    },
    { kind: 'item', label: 'Ask the agent about this object and everything under it', icon: 'bot', run: say('Asked') },
    { kind: 'separator' },
    { kind: 'item', label: 'Delete', shortcut: 'Delete', danger: true, run: say('Deleted') },
  ]

  return (
    <div className={styles.panel}>
      <Block title="Buttons">
        <div className={styles.line}>
          <Button>Import</Button>
          <Button variant="primary" icon="play">
            Play
          </Button>
          <Button variant="danger" icon="trash">
            Delete
          </Button>
          <Button variant="ghost" icon="step">
            Step
          </Button>
          <Button size="small">Small</Button>
        </div>
        <div className={styles.line}>
          <Button disabledReason={NO_GAME}>Import</Button>
          <Button variant="primary" icon="play" disabledReason={NO_GAME}>
            Play
          </Button>
          <Button variant="danger" disabledReason={NO_GAME}>
            Delete
          </Button>
          <Button variant="ghost" icon="step" disabledReason={NO_GAME}>
            Step
          </Button>
        </div>
        <div className={styles.line}>
          <Button icon="plus">A button with a very long label that says a lot</Button>
        </div>
      </Block>
      <Block title="Icon buttons and the floating group">
        <div className={styles.picture}>
          <Pill>
            {(['move', 'rotate', 'scale'] as const).map((name) => (
              <IconButton
                key={name}
                icon={name}
                label={name[0].toUpperCase() + name.slice(1)}
                shortcut={{ move: 'W', rotate: 'E', scale: 'R' }[name]}
                pressed={tool === name}
                onClick={() => setTool(name)}
              />
            ))}
          </Pill>
          <Pill>
            <Button variant="ghost">World</Button>
            <Button variant="ghost" icon="magnet">
              0.5 m
            </Button>
          </Pill>
          <Pill>
            <IconButton icon="eye" label="Hide" />
            <IconButton icon="lock" label="Lock" disabledReason={NO_GAME} />
            <IconButton icon="settings" label="Settings" size="small" />
          </Pill>
        </div>
      </Block>
      <Block title="Menus and tooltips">
        <div className={styles.line}>
          <Menu items={items} trigger={<Button icon="plus">Open menu</Button>} />
          <ContextMenu items={items}>
            <Button>Right click me</Button>
          </ContextMenu>
          <Tooltip text="Frames the selected object in the view" shortcut="F">
            <Button>Tooltip</Button>
          </Tooltip>
        </div>
      </Block>
      <Block title="Dialog">
        <div className={styles.line}>
          <Button onClick={() => setDialog('ask')}>Open dialog</Button>
          <Button
            onClick={() => {
              setDialog('busy')
              setTimeout(() => setDialog('none'), 4000)
            }}
          >
            Busy dialog
          </Button>
        </div>
        <Dialog
          open={dialog !== 'none'}
          onClose={() => setDialog('none')}
          title="Delete crate-1?"
          busy={dialog === 'busy' ? 'Deleting…' : undefined}
          actions={[
            { label: 'Cancel', run: () => setDialog('none') },
            { label: 'Delete', kind: 'danger', run: () => setDialog('none') },
          ]}
        >
          crate-1 and the two objects under it are removed from the scene. You can undo this.
        </Dialog>
      </Block>
      <Block title="Tabs">
        <Tabs
          label="Right panel"
          variant="segmented"
          tabs={[
            { id: 'inspector', label: 'Inspector' },
            { id: 'world', label: 'World' },
          ]}
          value={pane}
          onChange={setPane}
        />
        <Tabs
          label="Bottom panel"
          tabs={[
            { id: 'assets', label: 'Assets', icon: 'folder' },
            { id: 'problems', label: 'Problems', icon: 'warning', trailing: <Badge>2</Badge> },
            { id: 'code', label: 'Code', icon: 'code' },
            { id: 'agent', label: 'Agent', icon: 'bot' },
          ]}
          value={dock}
          onChange={setDock}
        />
      </Block>
      <Block title="Chips and badges">
        <ChipRow label="Kind of asset">
          {['All', 'Scenes', 'Prefabs', 'Characters', 'Voxel models', 'Sprites'].map((name) => (
            <Chip key={name} selected={chip === name} onClick={() => setChip(name)}>
              {name}
            </Chip>
          ))}
        </ChipRow>
        <div className={styles.line}>
          <Badge>2</Badge>
          <Badge tone="danger">14</Badge>
          <Badge tone="neutral">128</Badge>
        </div>
      </Block>
      <Block title="Icons">
        <div className={styles.line}>
          {ICON_NAMES.map((name) => (
            <Tooltip key={name} text={name}>
              <span>
                <Icon name={name} />
              </span>
            </Tooltip>
          ))}
        </div>
      </Block>
    </div>
  )
}
