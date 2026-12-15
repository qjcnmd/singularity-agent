import { useLayoutEffect, useState, type RefObject } from 'react'

export interface VirtualRange {
  start: number
  end: number
}

export function computeVariableRange(
  offsets: readonly number[],
  scrollTop: number,
  viewportHeight: number,
  overscanPx: number,
): VirtualRange {
  const count = Math.max(0, offsets.length - 1)
  if (count === 0) return { start: 0, end: 0 }
  const minY = Math.max(0, scrollTop - overscanPx)
  const maxY = scrollTop + Math.max(viewportHeight, 400) + overscanPx

  let lo = 0
  let hi = count
  while (lo < hi) {
    const mid = (lo + hi) >> 1
    if ((offsets[mid + 1] ?? 0) <= minY) lo = mid + 1
    else hi = mid
  }
  const start = lo

  lo = start
  hi = count
  while (lo < hi) {
    const mid = (lo + hi) >> 1
    if ((offsets[mid] ?? 0) < maxY) lo = mid + 1
    else hi = mid
  }
  return { start, end: Math.max(start, Math.min(count, lo)) }
}

function computeFixedRange(
  count: number,
  rowHeight: number,
  relativeTop: number,
  viewportHeight: number,
  overscanRows: number,
): VirtualRange {
  if (count === 0) return { start: 0, end: 0 }
  const safeRow = Math.max(1, rowHeight)
  const visibleStart = Math.floor(Math.max(0, -relativeTop) / safeRow)
  const visibleEnd = Math.ceil(Math.max(0, viewportHeight - relativeTop) / safeRow)
  const start = Math.max(0, visibleStart - overscanRows)
  const end = Math.min(count, Math.max(start, visibleEnd + overscanRows))
  return { start, end }
}

function findScrollParent(node: HTMLElement | null): HTMLElement | null {
  let fallback: HTMLElement | null = null
  for (let cur = node?.parentElement ?? null; cur; cur = cur.parentElement) {
    if (cur.matches('.edit-diff.is-bare .edit-diff-scroll')) continue
    const style = getComputedStyle(cur)
    if (style.overflowY !== 'auto' && style.overflowY !== 'scroll') continue
    if (cur.scrollHeight > cur.clientHeight + 1) return cur
    fallback ??= cur
  }
  return fallback
}

export function useFixedVirtualRange(
  containerRef: RefObject<HTMLElement | null>,
  count: number,
  rowHeight: number,
  threshold = 200,
  overscanRows = 30,
): VirtualRange {
  const enabled = count > threshold
  const [range, setRange] = useState<VirtualRange>(() => ({
    start: 0,
    end: enabled ? Math.min(count, overscanRows * 2 + 40) : count,
  }))

  useLayoutEffect(() => {
    if (!enabled) {
      setRange(prev => (prev.start === 0 && prev.end === count ? prev : { start: 0, end: count }))
      return
    }
    const container = containerRef.current
    const scroller = findScrollParent(container)
    if (!container || !scroller) {
      setRange({ start: 0, end: count })
      return
    }
    let raf = 0
    const measure = () => {
      raf = 0
      const cRect = container.getBoundingClientRect()
      const sRect = scroller.getBoundingClientRect()
      const next = computeFixedRange(count, rowHeight, cRect.top - sRect.top, sRect.height, overscanRows)
      setRange(prev => (prev.start === next.start && prev.end === next.end ? prev : next))
    }
    const schedule = () => {
      if (!raf) raf = requestAnimationFrame(measure)
    }
    measure()
    scroller.addEventListener('scroll', schedule, { passive: true })
    let contentRoot: HTMLElement | null = container
    while (contentRoot && contentRoot.parentElement !== scroller) {
      contentRoot = contentRoot.parentElement
    }
    const ro = new ResizeObserver(schedule)
    ro.observe(scroller)
    if (contentRoot) ro.observe(contentRoot)
    return () => {
      cancelAnimationFrame(raf)
      scroller.removeEventListener('scroll', schedule)
      ro.disconnect()
    }
  }, [containerRef, count, rowHeight, enabled, overscanRows])

  return enabled ? range : { start: 0, end: count }
}
