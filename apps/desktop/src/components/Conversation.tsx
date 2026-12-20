import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { ArrowDown } from 'lucide-react'
import { useReducedMotion } from '../motion'
import { appStore, useAppStore, type AppState } from '../appStore'
import { hasRunningBackgroundTask } from '../sessionState'
import { type TimelineRow } from '../timeline'
import { TimelineItem } from './TimelineItem'
import { useConversationAnnotations } from './Annotations'
import { computeVariableRange, createRowOffsetCache, type RowOffsetCache, type VirtualRange } from '../virtualList'
import { defaultAnchor } from '../viewPersistence'

const VIRTUAL_THRESHOLD = 60
const DEFAULT_ROW_HEIGHT = 110
const OVERSCAN_PX = 900
const TAIL_WINDOW = 40

function collectItemKeys(items: readonly TimelineRow[]): Set<string> {
  const keys = new Set<string>()
  for (let i = 0; i < items.length; i += 1) {
    const item = items[i]
    if (item !== undefined) keys.add(item.key)
  }
  return keys
}

interface MarginCacheEntry { className: string; isFirst: boolean; margin: number }

interface Props {
  state: Pick<AppState, 'selectedSessionId' | 'session' | 'sessionLoad' | 'bootstrap'>
  items: TimelineRow[]
}

export function Conversation({ state, items }: Props) {
  const sessionId = state.selectedSessionId
  const offsetCacheRef = useRef<RowOffsetCache | null>(null)
  offsetCacheRef.current ??= createRowOffsetCache()
  const offsetCache = offsetCacheRef.current
  const marginCacheRef = useRef<WeakMap<HTMLElement, MarginCacheEntry> | null>(null)
  marginCacheRef.current ??= new WeakMap()
  const settledSessionRef = useRef<string | null>(null)
  const heightsRef = useRef<Map<string, number>>(new Map())
  const seenKeysRef = useRef<Set<string>>(new Set())
  const lastScrollHeightRef = useRef<number>(0)
  const lastTailUserKeyRef = useRef<string | null>(null)
  const restoredSession = useRef<string | null>(null)
  if (settledSessionRef.current !== sessionId) {
    settledSessionRef.current = sessionId
    heightsRef.current = new Map()
    offsetCache.reset()
    marginCacheRef.current = new WeakMap()
    seenKeysRef.current = collectItemKeys(items)
    lastScrollHeightRef.current = 0
    lastTailUserKeyRef.current = null
  } else if (seenKeysRef.current.size === 0 && items.length > 0 && restoredSession.current !== sessionId) {
    seenKeysRef.current = collectItemKeys(items)
  }
  offsetCache.syncItems(items)
  const itemKeysVersion = offsetCache.version
  const currentRows = useRef({ items, itemIndices: offsetCache.indices })
  currentRows.current = { items, itemIndices: offsetCache.indices }
  const surface = useRef<HTMLDivElement>(null)
  const viewport = useRef<HTMLDivElement>(null)
  const documentNode = useRef<HTMLDivElement>(null)
  const observedTop = useRef(0)
  const smoothCleanup = useRef<(() => void) | null>(null)
  const clearSmoothScroll = useCallback(() => {
    smoothCleanup.current?.()
    smoothCleanup.current = null
  }, [])
  const anchorFrame = useRef(0)
  const anchorRevision = useRef(0)
  const cancelAnchorScan = useCallback(() => {
    cancelAnimationFrame(anchorFrame.current)
    anchorFrame.current = 0
  }, [])
  const reduced = useReducedMotion()
  const disclosurePause = useRef(0)
  const disclosureTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const [awayFromLatest, setAwayFromLatest] = useState(false)
  const virtualized = items.length > VIRTUAL_THRESHOLD
  const pushAnimRef = useRef<Animation | null>(null)
  const [windowRange, setWindowRange] = useState<VirtualRange>(() => ({
    start: Math.max(0, items.length - TAIL_WINDOW),
    end: items.length,
  }))
  const offsets = virtualized ? offsetCache.getOffsets(items, heightsRef.current, DEFAULT_ROW_HEIGHT) : []
  const effectiveRange: VirtualRange = virtualized
    ? {
        start: Math.max(0, Math.min(windowRange.start, Math.max(0, items.length - 1))),
        end: Math.max(0, Math.min(items.length, Math.max(windowRange.end, Math.min(items.length, windowRange.start + 1)))),
      }
    : { start: 0, end: items.length }
  const visibleItems = virtualized ? items.slice(effectiveRange.start, effectiveRange.end) : items
  const topSpacer = virtualized ? (offsets[effectiveRange.start] ?? 0) : 0
  const bottomSpacer = virtualized ? Math.max(0, (offsets[items.length] ?? 0) - (offsets[effectiveRange.end] ?? 0)) : 0
  const visibleIdentity = virtualized ? `${effectiveRange.start}:${effectiveRange.end}` : ''

  const syncWindow = useCallback((node: HTMLDivElement) => {
    const { items: list } = currentRows.current
    if (list.length <= VIRTUAL_THRESHOLD) return
    const nextOffsets = offsetCache.getOffsets(list, heightsRef.current, DEFAULT_ROW_HEIGHT)
    const latest = appStore.viewportAnchor()
    let next = computeVariableRange(nextOffsets, node.scrollTop, node.clientHeight, OVERSCAN_PX)
    if (latest.mode === 'following') {
      next = { start: Math.min(next.start, Math.max(0, list.length - TAIL_WINDOW)), end: list.length }
    }
    setWindowRange(prev => (prev.start === next.start && prev.end === next.end ? prev : next))
  }, [offsetCache])

  const measureRenderedRows = useCallback(() => {
    const doc = documentNode.current
    const node = viewport.current
    const marginCache = marginCacheRef.current
    if (!doc || !node || !marginCache || currentRows.current.items.length <= VIRTUAL_THRESHOLD) return
    const { itemIndices } = currentRows.current
    const latest = appStore.viewportAnchor()
    const anchorIdx = latest.mode === 'anchored' ? (itemIndices.get(latest.anchorItemId) ?? -1) : -1
    const children = doc.children
    const childCount = children.length
    // Batch DOM geometry reads separately from the single scrollTop write at the end.
    const measurements: Array<{ key: string; measured: number }> = []
    const styleMisses: Array<{ child: HTMLElement; className: string; isFirst: boolean; slot: number }> = []
    for (let i = 0; i < childCount; i += 1) {
      const child = children[i] as HTMLElement
      const key = child.dataset.itemId
      if (!key) continue
      const height = child.getBoundingClientRect().height
      const className = child.className
      const isFirst = i === 0
      const cached = marginCache.get(child)
      if (cached && cached.className === className && cached.isFirst === isFirst) {
        measurements.push({ key, measured: height + cached.margin })
      } else {
        const slot = measurements.length
        measurements.push({ key, measured: height })
        styleMisses.push({ child, className, isFirst, slot })
      }
    }
    for (let i = 0; i < styleMisses.length; i += 1) {
      const miss = styleMisses[i]
      if (!miss) continue
      const style = getComputedStyle(miss.child)
      const margin = (parseFloat(style.marginTop) || 0) + (parseFloat(style.marginBottom) || 0)
      marginCache.set(miss.child, { className: miss.className, isFirst: miss.isFirst, margin })
      const entry = measurements[miss.slot]
      if (entry) entry.measured += margin
    }
    let scrollDelta = 0
    for (let i = 0; i < measurements.length; i += 1) {
      const entry = measurements[i]
      if (!entry || entry.measured <= 0) continue
      const prev = heightsRef.current.get(entry.key)
      if (prev === undefined || Math.abs(prev - entry.measured) > 1) {
        const idx = itemIndices.get(entry.key) ?? -1
        if (anchorIdx >= 0 && idx >= 0 && idx < anchorIdx) {
          scrollDelta += entry.measured - (prev ?? DEFAULT_ROW_HEIGHT)
        }
        heightsRef.current.set(entry.key, entry.measured)
        if (idx >= 0) offsetCache.markDirty(idx)
      }
    }
    if (Math.abs(scrollDelta) > 1) {
      node.scrollTop += scrollDelta
      observedTop.current = node.scrollTop
    }
  }, [offsetCache])

  const ensureMessageVisible = useCallback((messageId: string): boolean => {
    const { items: list } = currentRows.current
    if (list.length <= VIRTUAL_THRESHOLD) return false
    const idx = list.findIndex(row => row.item.type === 'message' && row.item.id === messageId)
    if (idx < 0) return false
    cancelAnchorScan()
    clearSmoothScroll()
    let previous = idx
    while (previous >= 0 && !list[previous]?.stable) previous -= 1
    let forward = idx + 1
    if (previous < 0) while (forward < list.length && !list[forward]?.stable) forward += 1
    const stableIdx = previous >= 0 ? previous : forward < list.length ? forward : idx
    const stable = list[stableIdx]
    if (!stable) return false
    const node = viewport.current
    const offset = node ? node.clientHeight * 0.34 : 0
    appStore.setViewportAnchor({ mode: 'anchored', anchorItemId: stable.key, offset })
    const nextOffsets = offsetCache.getOffsets(list, heightsRef.current, DEFAULT_ROW_HEIGHT)
    const next: VirtualRange = {
      start: Math.max(0, Math.min(idx - 15, stableIdx)),
      end: Math.min(list.length, Math.max(idx + 25, stableIdx + 1)),
    }
    setWindowRange(next)
    if (node) {
      node.scrollTop = Math.max(0, (nextOffsets[idx] ?? 0) - offset)
      observedTop.current = node.scrollTop
    }
    return true
  }, [cancelAnchorScan, clearSmoothScroll, offsetCache])

  useLayoutEffect(() => {
    if (!virtualized) return
    measureRenderedRows()
  }, [virtualized, visibleIdentity, itemKeysVersion, measureRenderedRows])
  useEffect(() => {
    for (const item of visibleItems) seenKeysRef.current.add(item.key)
  }, [visibleItems])
  const updateScrollState = useCallback((node: HTMLDivElement) => {
    setAwayFromLatest(node.scrollHeight - node.clientHeight - node.scrollTop >= 32)
  }, [])
  const followLatest = useCallback((smooth = false) => {
    const node = viewport.current
    if (!node || performance.now() < disclosurePause.current) return
    clearSmoothScroll()
    const target = Math.max(0, node.scrollHeight - node.clientHeight)
    if (smooth && !reduced && Math.abs(target - node.scrollTop) > 1) {
      const finish = () => {
        clearSmoothScroll()
        observedTop.current = node.scrollTop
        updateScrollState(node)
      }
      const timer = setTimeout(finish, 900)
      node.addEventListener('scrollend', finish, { once: true })
      smoothCleanup.current = () => {
        clearTimeout(timer)
        node.removeEventListener('scrollend', finish)
      }
      node.scrollTo({ top: target, behavior: 'smooth' })
    } else {
      node.scrollTop = target
    }
    observedTop.current = node.scrollTop
    updateScrollState(node)
  }, [clearSmoothScroll, reduced, updateScrollState])
  useLayoutEffect(() => () => {
    clearSmoothScroll()
    pushAnimRef.current?.cancel()
    pushAnimRef.current = null
    cancelAnchorScan()
    if (disclosureTimer.current) clearTimeout(disclosureTimer.current)
    disclosurePause.current = 0
  }, [sessionId, cancelAnchorScan, clearSmoothScroll])

  useLayoutEffect(() => {
    const node = viewport.current
    const doc = documentNode.current
    if (!node || !doc || sessionId === null) return
    const tail = items.at(-1)
    const prevTail = items.at(-2)
    const candidate = tail?.item.type === 'message' && tail.item.role === 'user'
      ? tail
      : tail?.item.type === 'activity_group' && prevTail?.item.type === 'message' && prevTail.item.role === 'user'
        ? prevTail
        : null
    const tailUserKey = candidate?.key ?? null
    const prevHeight = lastScrollHeightRef.current
    const prevTailUser = lastTailUserKeyRef.current
    const nextHeight = node.scrollHeight
    lastScrollHeightRef.current = nextHeight
    lastTailUserKeyRef.current = tailUserKey

    if (
      !reduced
      && restoredSession.current === sessionId
      && tailUserKey !== null
      && tailUserKey !== prevTailUser
      && !seenKeysRef.current.has(tailUserKey)
      && appStore.viewportAnchor().mode === 'following'
      && prevHeight > 0
      && nextHeight > node.clientHeight
    ) {
      const delta = nextHeight - prevHeight
      if (delta > 4 && delta <= 240) {
        pushAnimRef.current?.cancel()
        pushAnimRef.current = doc.animate(
          [
            { transform: `translate3d(0, ${delta}px, 0)` },
            { transform: 'translate3d(0, 0, 0)' },
          ],
          {
            duration: 300,
            easing: 'cubic-bezier(0.22, 1, 0.36, 1)',
            fill: 'none',
          },
        )
      }
    }
  }, [itemKeysVersion, sessionId, reduced, items])

  useLayoutEffect(() => {
    const node = viewport.current
    if (node === null || sessionId === null) return
    const restoreViewport = () => {
      const latest = appStore.viewportAnchor()
      if ((anchorFrame.current && anchorRevision.current === appStore.viewportAnchorRevision) || performance.now() < disclosurePause.current) return
      if (latest.mode === 'following') {
        if (restoredSession.current === sessionId) { followLatest(); return }
        clearSmoothScroll()
        node.scrollTop = node.scrollHeight
        observedTop.current = node.scrollTop
        updateScrollState(node)
        return
      }
      const element = node.querySelector<HTMLElement>(`[data-item-id="${CSS.escape(latest.anchorItemId)}"]`)
      if (element !== null) node.scrollTop += element.getBoundingClientRect().top - node.getBoundingClientRect().top - latest.offset
      else {
        const { items: list, itemIndices: indices } = currentRows.current
        const anchorIndex = indices.get(latest.anchorItemId)
        if (anchorIndex !== undefined && list.length > VIRTUAL_THRESHOLD) {
          const nextOffsets = offsetCache.getOffsets(list, heightsRef.current, DEFAULT_ROW_HEIGHT)
          const next: VirtualRange = { start: Math.max(0, anchorIndex - 15), end: Math.min(list.length, anchorIndex + 25) }
          setWindowRange(prev => (prev.start === next.start && prev.end === next.end ? prev : next))
          node.scrollTop = Math.max(0, (nextOffsets[anchorIndex] ?? 0) - latest.offset)
        } else {
          appStore.setViewportAnchor(defaultAnchor())
          node.scrollTop = node.scrollHeight
        }
      }
      observedTop.current = node.scrollTop
      updateScrollState(node)
    }

    if (currentRows.current.items.length > VIRTUAL_THRESHOLD) {
      const latest = appStore.viewportAnchor()
      if (latest.mode === 'following') {
        const list = currentRows.current.items
        const tail: VirtualRange = { start: Math.max(0, list.length - TAIL_WINDOW), end: list.length }
        setWindowRange(prev => (prev.end === tail.end && prev.start <= tail.start ? prev : tail))
      }
    }
    restoreViewport()
    restoredSession.current = sessionId
    let resizeRaf = 0
    const scheduleRestore = () => {
      if (
        appStore.viewportAnchor().mode === 'following'
        && performance.now() >= disclosurePause.current
        && !(anchorFrame.current && anchorRevision.current === appStore.viewportAnchorRevision)
      ) {
        restoreViewport()
        return
      }
      if (resizeRaf) return
      resizeRaf = requestAnimationFrame(() => {
        resizeRaf = 0
        restoreViewport()
      })
    }
    const observer = new ResizeObserver(scheduleRestore)
    observer.observe(node)
    if (documentNode.current !== null) observer.observe(documentNode.current)
    return () => {
      observer.disconnect()
      cancelAnimationFrame(resizeRaf)
      clearSmoothScroll()
    }
  }, [itemKeysVersion, visibleIdentity, sessionId, state.session?.runtime.phase, followLatest, updateScrollState, clearSmoothScroll, offsetCache])

  const saveReadingPosition = (node: HTMLDivElement, element: HTMLElement) => {
    const anchorElement = element.closest<HTMLElement>('.activity-card') ?? element
    const { items, itemIndices } = currentRows.current
    const index = itemIndices.get(anchorElement.dataset.itemId ?? '') ?? -1
    let previous = index
    while (previous >= 0 && !items[previous]?.stable) previous--
    let next = index + 1
    if (previous < 0) while (next < items.length && !items[next]?.stable) next++
    const stable = items[previous < 0 ? next : previous]
    const target = stable?.key === anchorElement.dataset.itemId ? anchorElement
      : stable && node.querySelector<HTMLElement>(`[data-item-id="${CSS.escape(stable.key)}"]`)
    if (!stable || !target) { appStore.setViewportAnchor(defaultAnchor()); return }
    appStore.setViewportAnchor({ mode: 'anchored', anchorItemId: stable.key,
      offset: target.getBoundingClientRect().top - node.getBoundingClientRect().top })
  }

  const preserveDisclosurePosition = useCallback((element: HTMLElement) => {
    cancelAnchorScan()
    const item = element.closest<HTMLElement>('[data-item-id]')
    const node = viewport.current
    if (item === undefined || item === null || node === null) return
    clearSmoothScroll()
    disclosurePause.current = performance.now() + 400
    saveReadingPosition(node, item)
    if (disclosureTimer.current) clearTimeout(disclosureTimer.current)
    disclosureTimer.current = setTimeout(() => {
      disclosurePause.current = 0
      if (node.scrollHeight - node.clientHeight - node.scrollTop < 32) { appStore.setViewportAnchor(defaultAnchor()); followLatest() }
      updateScrollState(node)
    }, 400)
  }, [cancelAnchorScan, clearSmoothScroll, followLatest, updateScrollState])

  const scheduleAnchorScan = useCallback((node: HTMLDivElement, forceDetach = false) => {
    const revision = appStore.viewportAnchorRevision
    if (!forceDetach && anchorFrame.current && anchorRevision.current === revision) return
    cancelAnchorScan()
    anchorRevision.current = revision
    anchorFrame.current = requestAnimationFrame(() => {
      anchorFrame.current = 0
      const conversationDocument = documentNode.current
      if (!conversationDocument || viewport.current !== node || appStore.getSnapshot().selectedSessionId !== sessionId
        || appStore.viewportAnchorRevision !== revision) return
      const children = conversationDocument.children
      const top = node.scrollTop
      if (!forceDetach && node.scrollHeight - node.clientHeight - top < 32) {
        if (performance.now() >= disclosurePause.current) appStore.setViewportAnchor(defaultAnchor())
        return
      }
      const viewportTop = node.getBoundingClientRect().top
      let lower = 0
      let upper = children.length
      while (lower < upper && !children[lower]?.hasAttribute('data-item-id')) lower++
      while (upper > lower && !children[upper - 1]?.hasAttribute('data-item-id')) upper--
      const count = upper
      while (lower < upper) {
        const middle = (lower + upper) >> 1
        if ((children[middle] as HTMLElement).getBoundingClientRect().bottom >= viewportTop) upper = middle
        else lower = middle + 1
      }
      if (lower < count) saveReadingPosition(node, children[lower] as HTMLElement)
    })
  }, [sessionId, cancelAnchorScan])

  const onScroll = () => {
    const node = viewport.current
    if (node === null) return
    if (virtualized) syncWindow(node)
    if (smoothCleanup.current) {
      observedTop.current = node.scrollTop
      const floor = Math.max(0, node.scrollHeight - node.clientHeight)
      if (floor - node.scrollTop < 4) {
        clearSmoothScroll()
        updateScrollState(node)
      }
      return
    }
    if (performance.now() < disclosurePause.current) return
    updateScrollState(node)
    const anchor = appStore.viewportAnchor()
    const floor = Math.max(0, node.scrollHeight - node.clientHeight)
    const previousTop = Math.min(observedTop.current, floor)
    const movedByReader = Math.abs(node.scrollTop - previousTop) > 1
    const scrollingUp = node.scrollTop < previousTop - 1
    observedTop.current = node.scrollTop
    if (!movedByReader) return
    if (!scrollingUp && floor - node.scrollTop < 32) {
      cancelAnchorScan()
      if (anchor.mode !== 'following') appStore.setViewportAnchor(defaultAnchor())
      return
    }
    scheduleAnchorScan(node, scrollingUp)
  }

  const returnToLatest = () => {
    cancelAnchorScan()
    const node = viewport.current
    if (!node) return
    appStore.setViewportAnchor(defaultAnchor())
    followLatest(true)
    setAwayFromLatest(false)
    node.focus({ preventScroll: true })
  }

  const interruptFollow = useCallback((movingUp = false) => {
    clearSmoothScroll()
    const node = viewport.current
    if (!node) return
    if (movingUp) {
      if (node.scrollHeight > node.clientHeight + 1) scheduleAnchorScan(node, true)
      return
    }
    if (node.scrollHeight - node.clientHeight - node.scrollTop < 32) return
    scheduleAnchorScan(node)
  }, [clearSmoothScroll, scheduleAnchorScan])

  const anchorForJump = useCallback((target: HTMLElement) => {
    cancelAnchorScan()
    clearSmoothScroll()
    const node = viewport.current
    if (!node) return
    const item = target.closest<HTMLElement>('[data-item-id]')
    if (item) saveReadingPosition(node, item)
  }, [cancelAnchorScan, clearSmoothScroll])

  const { liveSessions } = useAppStore(
    ['liveSessions'],
    (previous, next) => hasRunningBackgroundTask(previous.liveSessions, sessionId) === hasRunningBackgroundTask(next.liveSessions, sessionId),
  )
  const canEdit = state.session?.runtime.phase === 'idle'
    && !hasRunningBackgroundTask(liveSessions, sessionId)
  const [editingMessageId, setEditingMessageId] = useState<string | null>(null)
  useEffect(() => { setEditingMessageId(null) }, [sessionId])
  useEffect(() => { if (!canEdit) setEditingMessageId(null) }, [canEdit])
  const startEdit = useCallback((messageId: string) => { setEditingMessageId(messageId) }, [])
  const cancelEdit = useCallback(() => { setEditingMessageId(null) }, [])

  const { badgeLayer, floatingPopover } = useConversationAnnotations({
    sessionId: state.session ? sessionId : null,
    itemKeysVersion,
    visibleIdentity,
    surfaceRef: surface,
    viewportRef: viewport,
    documentRef: documentNode,
    onJumpAnchor: anchorForJump,
    ensureMessageVisible,
  })

  if (state.session === null) {
    if (state.sessionLoad.status === 'error') {
      return (
        <section className="empty-state" aria-live="polite">
          <h2>任务读取失败</h2>
          {state.sessionLoad.error.message && <p>{state.sessionLoad.error.message}</p>}
          <button type="button" className="secondary-button" onClick={() => void appStore.retrySession()}>重试读取</button>
        </section>
      )
    }
    return <div className="conversation-surface" aria-busy="true" />
  }

  const cwd = state.session.summary.cwd

  return (
    <div className="conversation-surface" ref={surface}><div className="conversation-scroll" ref={viewport} tabIndex={0} aria-label="任务内容" onScroll={onScroll} onWheel={event => interruptFollow(event.deltaY < 0)} onTouchStart={() => interruptFollow()} onPointerDown={() => interruptFollow()} onKeyDown={event => { if (['ArrowUp', 'ArrowDown', 'PageUp', 'PageDown', 'Home', 'End', ' '].includes(event.key)) interruptFollow(['ArrowUp', 'PageUp', 'Home'].includes(event.key)) }}>
      <div key={sessionId} ref={documentNode} className="conversation-document">
        {topSpacer > 0 && <div className="timeline-spacer" style={{ height: topSpacer }} aria-hidden="true" />}
        {visibleItems.map(item => (
          <TimelineItem
            key={item.key}
            item={item.item}
            itemKey={item.key}
            animateEnter={!seenKeysRef.current.has(item.key)}
            onDisclosureChange={preserveDisclosurePosition}
            cwd={cwd}
            userHome={state.bootstrap?.userHome}
            sessionId={sessionId ?? undefined}
            canEdit={canEdit}
            editing={item.item.type === 'message' && item.item.role === 'user' && editingMessageId === item.item.id}
            onEditStart={startEdit}
            onEditCancel={cancelEdit}
          />
        ))}
        {bottomSpacer > 0 && <div className="timeline-spacer" style={{ height: bottomSpacer }} aria-hidden="true" />}
        {badgeLayer}
      </div>

    </div>
      {floatingPopover}
      {awayFromLatest && <button type="button" className="return-to-latest" aria-label="回到最新消息" onClick={returnToLatest}>
        <ArrowDown size={16} aria-hidden="true" />
      </button>}
    </div>
  )
}
