import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type MouseEvent, type RefObject } from 'react'
import { classifyMarkdownHref } from './workspace'

export function useTimedFlag(durationMs: number): [boolean, (active: boolean) => void] {
  const [active, setActive] = useState(false)
  useEffect(() => {
    if (!active) return
    const timer = window.setTimeout(() => setActive(false), durationMs)
    return () => window.clearTimeout(timer)
  }, [active, durationMs])
  return [active, setActive]
}

export function resolveSvgLinkHref(rawHref: string): string | null {
  const target = classifyMarkdownHref(rawHref)
  return target.kind === 'external' && /^https?:\/\//i.test(target.href) ? target.href : null
}

export function interceptSvgLinkClick(event: MouseEvent<HTMLElement>, suppressOpen = false): void {
  const link = event.target instanceof Element ? event.target.closest('a[href], a[xlink\\:href]') : null
  if (!link) return
  event.preventDefault()
  event.stopPropagation()
  if (suppressOpen) return
  const href = resolveSvgLinkHref(link.getAttribute('href') ?? link.getAttribute('xlink:href') ?? '')
  if (href !== null) window.open(href, '_blank', 'noopener')
}

export function isPlainEnter(event: ReactKeyboardEvent): boolean {
  return event.key === 'Enter'
    && !event.shiftKey
    && !event.nativeEvent.isComposing
    && event.nativeEvent.keyCode !== 229
}

function hasTextSelection(): boolean {
  const selection = window.getSelection()
  return selection !== null && !selection.isCollapsed && selection.toString() !== ''
}

export function useSelectionGuard(beforeActivate?: (element: HTMLElement) => void) {
  const selectedAtPointerDown = useRef(false)
  return (activate?: (event: MouseEvent<HTMLElement>) => void) => ({
    onPointerDown: () => {
      selectedAtPointerDown.current = hasTextSelection()
    },
    onClick: (event: MouseEvent<HTMLElement>) => {
      if (hasTextSelection() || selectedAtPointerDown.current) {
        event.preventDefault()
        event.stopPropagation()
        selectedAtPointerDown.current = false
        return
      }
      selectedAtPointerDown.current = false
      if (activate) {
        beforeActivate?.(event.currentTarget)
        activate(event)
      }
    },
  })
}

export function useBodyCollapse(collapse: (() => void) | undefined, beforeCollapse?: (element: HTMLElement) => void) {
  const guard = useSelectionGuard(beforeCollapse)(collapse)
  return {
    onPointerDown: guard.onPointerDown,
    onClick: (event: MouseEvent<HTMLElement>) => {
      const control = event.target instanceof Element
        ? event.target.closest('a, button, input, textarea, select, summary, [role="button"], [tabindex], [contenteditable="true"]')
        : null
      if (control && event.currentTarget.contains(control)) return
      guard.onClick(event)
    },
  }
}

export function usePopoverFocus(
  open: boolean,
  container: RefObject<HTMLElement | null>,
  initialFocus: string | readonly string[] = 'button:not(:disabled)',
) {
  useLayoutEffect(() => {
    if (!open || !container.current) return
    const selectors = typeof initialFocus === 'string' ? [initialFocus] : initialFocus
    for (const selector of selectors) {
      const target = container.current.querySelector<HTMLElement>(selector)
      if (target) {
        target.focus({ preventScroll: true })
        return
      }
    }
  }, [open, container, initialFocus])
}

export function focusableElements(root: HTMLElement): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>('button, input, select, textarea, summary, a[href], [tabindex]')]
    .filter(node => !node.matches(':disabled, [tabindex="-1"]') && !node.closest('[inert], [aria-hidden="true"]') && node.getClientRects().length > 0 && getComputedStyle(node).visibility !== 'hidden')
}

export function navigateList(key: string, buttons: HTMLElement[]): boolean {
  if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(key) || buttons.length === 0) return false
  const index = buttons.indexOf(document.activeElement as HTMLElement)
  let next = index
  if (key === 'Home') next = 0
  else if (key === 'End') next = buttons.length - 1
  else if (index < 0) next = key === 'ArrowDown' ? 0 : buttons.length - 1
  else next = (index + (key === 'ArrowDown' ? 1 : -1) + buttons.length) % buttons.length
  buttons[next]?.focus()
  return true
}

interface DismissOnOutsideOptions {
  capture?: boolean
  ignore?: (event: Event) => boolean
  onEscape?: (event: KeyboardEvent) => void
  escapeCapture?: boolean
}

export function useDismissOnOutside(
  container: RefObject<HTMLElement | null>,
  active: boolean,
  onClose: () => void,
  options?: DismissOnOutsideOptions,
) {
  const state = useRef({ onClose, options })
  state.current = { onClose, options }
  const capture = options?.capture ?? false
  const hasEscape = options?.onEscape !== undefined
  const escapeCapture = options?.escapeCapture ?? capture
  useEffect(() => {
    if (!active) return
    const outside = (event: Event) => {
      if (!(event.target instanceof Node) || container.current?.contains(event.target)) return
      if (state.current.options?.ignore?.(event)) return
      state.current.onClose()
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') state.current.options?.onEscape?.(event)
    }
    document.addEventListener('pointerdown', outside, capture)
    if (hasEscape) document.addEventListener('keydown', onKeyDown, escapeCapture)
    return () => {
      document.removeEventListener('pointerdown', outside, capture)
      if (hasEscape) document.removeEventListener('keydown', onKeyDown, escapeCapture)
    }
  }, [container, active, capture, hasEscape, escapeCapture])
}

export function useDismissOnOverlayEscape(active: boolean, onClose: () => void, ignoreSelector?: string) {
  const closeRef = useRef(onClose)
  closeRef.current = onClose
  useEffect(() => {
    if (!active) return
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target instanceof Element ? event.target : null
      if (!target || (ignoreSelector !== undefined && target.closest(ignoreSelector))) return
      closeRef.current()
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || document.querySelector(':modal, :popover-open')) return
      event.preventDefault()
      closeRef.current()
    }
    if (ignoreSelector !== undefined) document.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      if (ignoreSelector !== undefined) document.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [active, ignoreSelector])
}

export function useOverflowFade<T extends HTMLElement>(dep: number) {
  const ref = useRef<T>(null)
  const [fade, setFade] = useState(false)
  useEffect(() => {
    const el = ref.current
    if (!el) {
      setFade(false)
      return
    }
    const update = () => setFade(el.scrollHeight - el.clientHeight - el.scrollTop > 2)
    update()
    const observer = new ResizeObserver(update)
    observer.observe(el)
    return () => observer.disconnect()
  }, [dep])
  const onScroll = () => {
    const el = ref.current
    if (el) setFade(el.scrollHeight - el.clientHeight - el.scrollTop > 2)
  }
  return { ref, fade, onScroll }
}
