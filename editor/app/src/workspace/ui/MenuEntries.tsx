// The popup body shared by Menu and ContextMenu: Base UI's context menu is made of the Menu parts.
import { Menu as Base } from '@base-ui/react/menu'
import { Fragment } from 'react'
import { cx } from './cx.ts'
import { Icon } from './icons.tsx'
import { useLayerClass } from './layer.ts'
import { menuSections, type MenuEntry, type MenuItem, type MenuSubmenu } from './menuModel.ts'
import { formatShortcut } from './shortcut.ts'
import { Tooltip } from './Tooltip.tsx'
import styles from './Menu.module.css'

function Label({ label, hint }: { label: string; hint?: string }) {
  return (
    <span className={styles.label}>
      {label}
      {hint && <small className={styles.hint}>{hint}</small>}
    </span>
  )
}

function Item({ item }: { item: MenuItem }) {
  const props = {
    className: cx(styles.item, item.danger && styles.danger, !!item.hint && styles.two),
    disabled: item.disabledReason !== undefined,
    'aria-description': item.disabledReason,
    label: item.label,
  }
  const body = (
    <>
      {item.checked !== undefined && (
        <span className={styles.check}>{item.checked && <Icon name="check" />}</span>
      )}
      {item.icon && <Icon name={item.icon} />}
      <Label label={item.label} hint={item.hint} />
      {item.shortcut && <span className={styles.key}>{formatShortcut(item.shortcut)}</span>}
    </>
  )
  const element =
    item.checked === undefined ? (
      <Base.Item {...props} onClick={item.run}>
        {body}
      </Base.Item>
    ) : (
      <Base.CheckboxItem {...props} checked={item.checked} onCheckedChange={() => item.run()}>
        {body}
      </Base.CheckboxItem>
    )
  return (
    <Tooltip text={item.disabledReason} side="right">
      {element}
    </Tooltip>
  )
}

function Submenu({ menu }: { menu: MenuSubmenu }) {
  return (
    <Base.SubmenuRoot disabled={menu.disabledReason !== undefined}>
      <Tooltip text={menu.disabledReason} side="right">
        <Base.SubmenuTrigger
          className={styles.item}
          label={menu.label}
          aria-description={menu.disabledReason}
        >
          {menu.icon && <Icon name={menu.icon} />}
          <Label label={menu.label} />
          <span className={styles.key}>
            <Icon name="chevron-right" size={12} />
          </span>
        </Base.SubmenuTrigger>
      </Tooltip>
      <MenuPopup items={menu.items} />
    </Base.SubmenuRoot>
  )
}

function Entries({ items }: { items: readonly MenuEntry[] }) {
  return menuSections(items).map((section, index) => (
    <Fragment key={index}>
      {section.separated && <Base.Separator className={styles.separator} />}
      <Base.Group>
        {section.heading && (
          <Base.GroupLabel className={styles.heading}>{section.heading}</Base.GroupLabel>
        )}
        {section.entries.map((entry, i) =>
          entry.kind === 'item' ? (
            <Item key={i} item={entry} />
          ) : (
            <Submenu key={i} menu={entry} />
          ),
        )}
      </Base.Group>
    </Fragment>
  ))
}

export function MenuPopup({
  items,
  side,
  align,
}: {
  items: readonly MenuEntry[]
  side?: 'top' | 'bottom' | 'left' | 'right'
  align?: 'start' | 'center' | 'end'
}) {
  const layer = useLayerClass()
  return (
    <Base.Portal>
      <Base.Positioner
        className={cx(styles.positioner, layer)}
        side={side}
        align={align}
        sideOffset={4}
        collisionPadding={8}
      >
        <Base.Popup
          className={`ws ${styles.popup}`}
          // Keys pressed in a menu are its own: no shortcut listener behind it may act on them.
          onKeyDown={(event) => {
            if (event.key !== 'Escape' && event.key !== 'Tab') event.stopPropagation()
          }}
        >
          <Entries items={items} />
        </Base.Popup>
      </Base.Positioner>
    </Base.Portal>
  )
}
