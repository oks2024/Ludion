import { useState } from 'react'
import {
  Button,
  Checkbox,
  ColorField,
  FieldRow,
  IconButton,
  NumberField,
  SearchBox,
  Section,
  Select,
  Slider,
  Switch,
  VectorField,
  type SelectOption,
} from '../ui'
import { Block } from './Block.tsx'
import styles from './Gallery.module.css'

const MODELS: SelectOption<string>[] = [
  { value: 'cube', label: 'cube', icon: 'cube' },
  { value: 'guard', label: 'guard', icon: 'person' },
  { value: 'long', label: 'a-model-with-a-very-long-file-name-that-does-not-fit', icon: 'cube' },
]
const MANY: SelectOption<string>[] = [
  'anvil', 'barrel', 'bench', 'bucket', 'chair', 'chest', 'crate', 'forge',
  'hammer', 'lantern', 'ladder', 'table', 'tree', 'well', 'wheel',
].map((name) => ({ value: name, label: name, icon: 'cube' }))
const LATER = 'Stop the game to change this'

export function FieldsPanel() {
  const [position, setPosition] = useState([1.3, 0.45, -4.9])
  const [speed, setSpeed] = useState(1.6)
  const [weight, setWeight] = useState(12.345678)
  const [roughness, setRoughness] = useState(0.85)
  const [colour, setColour] = useState('#754d2b')
  const [model, setModel] = useState('cube')
  const [prop, setProp] = useState('crate')
  const [trigger, setTrigger] = useState(false)
  const [shadows, setShadows] = useState(true)
  const [search, setSearch] = useState('')
  return (
    <div className={styles.panel}>
      <Block title="Search">
        <SearchBox label="Find an object" value={search} onChange={setSearch} />
      </Block>
      <Section
        title="Transform"
        icon="move"
        menu={<IconButton icon="dots" label="Transform options" size="small" />}
      >
        <FieldRow label="Position" description="Where the object is, in metres">
          <VectorField label="Position" value={position} onPreview={setPosition} onCommit={setPosition} />
        </FieldRow>
        <FieldRow label="Weight" description="Drag the name to change it">
          <NumberField label="Weight" value={weight} unit="kg" onPreview={setWeight} onCommit={setWeight} />
        </FieldRow>
        <FieldRow
          label="Speed"
          temporary
          description="Changed while playing"
          trailing={<Button size="small">Keep</Button>}
        >
          <Slider label="Speed" value={speed} min={0} max={5} onPreview={setSpeed} onCommit={setSpeed} />
        </FieldRow>
        <FieldRow label="Wrong">
          <NumberField label="Wrong" value={-1} error="Use a number of 0 or more" onCommit={() => {}} />
        </FieldRow>
        <FieldRow label="Disabled">
          <NumberField label="Disabled" value={3} disabledReason={LATER} onCommit={() => {}} />
        </FieldRow>
      </Section>
      <Section title="Mesh" icon="cube">
        <FieldRow label="Model">
          <Select label="Model" options={MODELS} value={model} onChange={setModel} />
        </FieldRow>
        <FieldRow label="Prop">
          <Select label="Prop" options={MANY} value={prop} onChange={setProp} />
        </FieldRow>
        <FieldRow label="Colour">
          <ColorField label="Colour" value={colour} onPreview={setColour} onCommit={setColour} />
        </FieldRow>
        <FieldRow label="Roughness">
          <Slider label="Roughness" value={roughness} min={0} max={1} onPreview={setRoughness} onCommit={setRoughness} />
        </FieldRow>
        <FieldRow label="Trigger">
          <Switch label="Trigger" checked={trigger} onChange={setTrigger} />
        </FieldRow>
        <FieldRow label="Shadows">
          <Checkbox label="Casts shadows" checked={shadows} onChange={setShadows} />
        </FieldRow>
      </Section>
      <Section title="Disabled controls, each says why" icon="lock">
        <FieldRow label="Model">
          <Select label="Locked model" options={MODELS} value="guard" onChange={() => {}} disabledReason={LATER} />
        </FieldRow>
        <FieldRow label="Colour">
          <ColorField label="Locked colour" value="#ffffff" onCommit={() => {}} disabledReason={LATER} />
        </FieldRow>
        <FieldRow label="Glow">
          <Slider label="Glow" value={0.4} min={0} max={1} onCommit={() => {}} disabledReason={LATER} />
        </FieldRow>
        <FieldRow label="Trigger">
          <Switch label="Locked trigger" checked onChange={() => {}} disabledReason={LATER} />
        </FieldRow>
        <FieldRow label="Shadows">
          <Checkbox label="Casts shadows" mixed checked={false} onChange={() => {}} disabledReason={LATER} />
        </FieldRow>
      </Section>
      <Section title="A closed section with a very long title that cannot fit on one line" defaultOpen={false}>
        Closed
      </Section>
    </div>
  )
}
