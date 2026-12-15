import { useLayoutEffect, useRef, type ReactNode, type RefObject } from 'react'
import { createPortal } from 'react-dom'
import { focusableElements, navigateList } from '../interactions'

interface MenuEntry {
  id: string
  label: string
  icon?: ReactNode
  danger?: boolean
  onSelect: () => void
}

export interface MenuPoint {
  x: number
  y: number
}

export function Menu({ anchor, point, entries, onClose, label }: {
  anchor: RefObject<HTMLElement | null>
  point?: MenuPoint | null
  entries: MenuEntry[]
  onClose: () => void
  label: string
}) {
  const container = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const menu = container.current
    if (!menu) return
    if (point) {
      menu.style.positionAnchor = 'none'
      menu.style.margin = '0'
      menu.showPopover()
      const rect = menu.getBoundingClientRect()
      const pad = 8
      const left = Math.min(Math.max(pad, point.x + 4), window.innerWidth - rect.width - pad)
      const top = Math.min(Math.max(pad, point.y + 2), window.innerHeight - rect.height - pad)
      menu.style.left = `${left}px`
      menu.style.top = `${top}px`
    } else {
      menu.showPopover({ source: anchor.current ?? undefined })
    }
    menu.querySelector('button')?.focus({ preventScroll: true })
    return () => {
      if (menu.matches(':popover-open')) menu.hidePopover()
    }
  }, [anchor, point])

  return createPortal(
    <div
      ref={container}
      popover="auto"
      className="context-menu"
      role="menu"
      aria-label={label}
      onToggle={event => { if (event.newState === 'closed') onClose() }}
      onKeyDown={event => {
        if (navigateList(event.key, focusableElements(event.currentTarget))) event.preventDefault()
      }}
    >
      {entries.map(entry => (
        <button
          key={entry.id}
          type="button"
          role="menuitem"
          className={entry.danger ? 'is-danger' : undefined}
          onClick={() => { container.current?.hidePopover(); onClose(); entry.onSelect() }}
        >
          {entry.icon && <span className="context-menu-icon" aria-hidden="true">{entry.icon}</span>}
          <span>{entry.label}</span>
        </button>
      ))}
    </div>,
    document.body,
  )
}
