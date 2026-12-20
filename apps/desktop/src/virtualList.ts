import { useLayoutEffect, useState, type RefObject } from 'react'

export interface VirtualRange {
  start: number
  end: number
}

export interface RowOffsetCache {
  keys: string[]
  indices: Map<string, number>
  offsets: number[]
  dirtyFrom: number
  version: number
  syncItems: (items: readonly { key: string }[]) => boolean
  markDirty: (index: number) => void
  getOffsets: (items: readonly { key: string }[], heights: ReadonlyMap<string, number>, defaultHeight: number) => readonly number[]
  reset: () => void
}

export function createRowOffsetCache(): RowOffsetCache {
  const cache: RowOffsetCache = {
    keys: [],
    indices: new Map(),
    offsets: [0],
    dirtyFrom: 0,
    version: 0,
    syncItems(items) {
      const len = items.length
      const prevKeys = cache.keys
      const prevLen = prevKeys.length
      const shared = Math.min(len, prevLen)
      let firstDiff = 0
      while (firstDiff < shared && items[firstDiff]?.key === prevKeys[firstDiff]) firstDiff += 1
      if (firstDiff === len && len === prevLen) return false

      const nextKeys = prevKeys
      if (firstDiff === prevLen) {
        for (let i = firstDiff; i < len; i += 1) {
          const key = items[i]?.key ?? ''
          nextKeys.push(key)
          cache.indices.set(key, i)
        }
      } else {
        for (let i = firstDiff; i < prevLen; i += 1) {
          const oldKey = prevKeys[i]
          if (oldKey !== undefined) cache.indices.delete(oldKey)
        }
        nextKeys.length = len
        for (let i = firstDiff; i < len; i += 1) {
          const key = items[i]?.key ?? ''
          nextKeys[i] = key
          cache.indices.set(key, i)
        }
      }
      if (firstDiff < cache.dirtyFrom) cache.dirtyFrom = firstDiff
      if (cache.offsets.length > len + 1) cache.offsets.length = len + 1
      cache.version += 1
      return true
    },
    markDirty(index) {
      if (index >= 0 && index < cache.dirtyFrom) cache.dirtyFrom = index
    },
    getOffsets(items, heights, defaultHeight) {
      const len = items.length
      const offsets = cache.offsets
      if (cache.dirtyFrom >= len && offsets.length === len + 1) return offsets
      const start = Math.max(0, Math.min(cache.dirtyFrom, len, Math.max(0, offsets.length - 1)))
      if (offsets.length < len + 1) offsets.length = len + 1
      if (start === 0) offsets[0] = 0
      let total = offsets[start] ?? 0
      for (let i = start; i < len; i += 1) {
        const key = items[i]?.key ?? ''
        total += heights.get(key) ?? defaultHeight
        offsets[i + 1] = total
      }
      offsets.length = len + 1
      cache.dirtyFrom = len
      return offsets
    },
    reset() {
      cache.keys = []
      cache.indices.clear()
      cache.offsets = [0]
      cache.dirtyFrom = 0
      cache.version += 1
    },
  }
  return cache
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
