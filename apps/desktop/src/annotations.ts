import type { DraftAnnotation } from './drafts'

export interface CapturedAnnotation extends Omit<DraftAnnotation, 'id' | 'comment'> {
  range: Range
}

type AnnotationJumpTarget =
  | { kind: 'draft'; annotationId: string }
  | { kind: 'sent'; messageId: string; quote: string }

export interface TextMap {
  segments: Array<{ node: Text; start: number; end: number }>
  fullText: string
}

const EXCLUDED = '.katex-mathml, .mermaid-diagram, .code-block-header, button:not(.file-link)'
const CONTEXT_RADIUS = 32
const HIGHLIGHT_KEYS = ['sg-annotation', 'sg-annotation-active', 'sg-annotation-flash'] as const
const bodyTextMapCache = new WeakMap<HTMLElement, TextMap>()

export function invalidateTextMap(body: HTMLElement): void {
  bodyTextMapCache.delete(body)
}

function getTextMap(body: HTMLElement, cache?: Map<HTMLElement, TextMap>, usePersistentCache = false): TextMap {
  let map = cache?.get(body)
  if (map) return map
  if (usePersistentCache) {
    const cached = bodyTextMapCache.get(body)
    if (cached && cached.segments.length > 0 && cached.segments.every(seg => seg.node.isConnected)) {
      cache?.set(body, cached)
      return cached
    }
  }
  map = collectTextMap(body)
  if (usePersistentCache) bodyTextMapCache.set(body, map)
  cache?.set(body, map)
  return map
}

export const enclosingEl = (node: Node) =>
  node.nodeType === Node.TEXT_NODE ? node.parentElement : node instanceof Element ? node : null

function collectTextMap(root: HTMLElement): TextMap {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
    acceptNode(node) {
      const parent = node.parentElement
      if (!parent || parent.closest(EXCLUDED)) return NodeFilter.FILTER_REJECT
      return node.nodeValue ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP
    },
  })
  const segments: TextMap['segments'] = []
  let offset = 0
  let fullText = ''
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    const node = n as Text
    const start = offset
    offset += node.data.length
    segments.push({ node, start, end: offset })
    fullText += node.data
  }
  return { segments, fullText }
}

function rangeFromOffsets(map: TextMap, startOffset: number, endOffset: number): Range | null {
  if (startOffset < 0 || endOffset <= startOffset || endOffset > map.fullText.length) return null
  let startNode: Text | null = null
  let startLocal = 0
  let endNode: Text | null = null
  let endLocal = 0
  for (const seg of map.segments) {
    if (startNode === null && seg.end > startOffset) {
      startNode = seg.node
      startLocal = Math.max(0, startOffset - seg.start)
    }
    if (seg.end >= endOffset) {
      endNode = seg.node
      endLocal = Math.max(0, endOffset - seg.start)
      break
    }
  }
  if (!startNode || !endNode) return null
  const range = document.createRange()
  range.setStart(startNode, startLocal)
  range.setEnd(endNode, endLocal)
  return range
}

export function captureSelectionAnnotation(selection: Selection | null, container: HTMLElement | null): CapturedAnnotation | null {
  if (!selection || selection.isCollapsed || selection.rangeCount === 0 || !container) return null
  const range = selection.getRangeAt(0)
  const body = enclosingEl(range.startContainer)?.closest<HTMLElement>('[data-annotatable-message-id]')
  const endBody = enclosingEl(range.endContainer)?.closest<HTMLElement>('[data-annotatable-message-id]')
  const messageId = body?.dataset.annotatableMessageId
  if (!body || body !== endBody || !messageId || !container.contains(body)) return null

  const map = collectTextMap(body)
  let rawStart = -1
  let rawEnd = -1
  for (const seg of map.segments) {
    const len = seg.node.data.length
    if (range.comparePoint(seg.node, len) < 0) continue
    if (range.comparePoint(seg.node, 0) > 0) break
    const localStart = range.startContainer === seg.node ? range.startOffset : 0
    const localEnd = range.endContainer === seg.node ? range.endOffset : len
    if (localStart >= localEnd) continue
    if (rawStart === -1) rawStart = seg.start + localStart
    rawEnd = seg.start + localEnd
  }
  if (rawStart === -1 || rawEnd <= rawStart) return null

  const slice = map.fullText.slice(rawStart, rawEnd)
  const startOffset = rawStart + (slice.length - slice.trimStart().length)
  const endOffset = rawEnd - (slice.length - slice.trimEnd().length)
  const normalized = rangeFromOffsets(map, startOffset, endOffset)
  if (!normalized) return null
  return {
    messageId,
    quote: map.fullText.slice(startOffset, endOffset),
    startOffset,
    endOffset,
    prefix: map.fullText.slice(Math.max(0, startOffset - CONTEXT_RADIUS), startOffset),
    suffix: map.fullText.slice(endOffset, endOffset + CONTEXT_RADIUS),
    range: normalized,
  }
}

export function resolveAnnotationRange(
  body: HTMLElement,
  anchor: { quote: string; startOffset?: number; endOffset?: number; prefix?: string; suffix?: string },
  cache?: Map<HTMLElement, TextMap>,
  usePersistentCache = false,
): Range | null {
  if (!anchor.quote) return null
  const map = getTextMap(body, cache, usePersistentCache)
  if (anchor.startOffset !== undefined && anchor.endOffset !== undefined && map.fullText.slice(anchor.startOffset, anchor.endOffset) === anchor.quote) {
    return rangeFromOffsets(map, anchor.startOffset, anchor.endOffset)
  }
  if (anchor.prefix || anchor.suffix) {
    const hit = map.fullText.indexOf(`${anchor.prefix ?? ''}${anchor.quote}${anchor.suffix ?? ''}`)
    if (hit !== -1) {
      const start = hit + (anchor.prefix?.length ?? 0)
      return rangeFromOffsets(map, start, start + anchor.quote.length)
    }
  }
  const target = anchor.startOffset ?? 0
  let best = -1
  let bestDist = Number.POSITIVE_INFINITY
  for (let pos = map.fullText.indexOf(anchor.quote); pos !== -1; pos = map.fullText.indexOf(anchor.quote, pos + 1)) {
    const dist = Math.abs(pos - target)
    if (dist < bestDist) { bestDist = dist; best = pos }
  }
  return best !== -1 ? rangeFromOffsets(map, best, best + anchor.quote.length) : null
}

export function rangeLeadRect(range: Range): DOMRect | null {
  for (const rect of range.getClientRects()) {
    if (rect.width > 0 && rect.height > 0) return rect
  }
  const fallback = range.getBoundingClientRect()
  return fallback.width > 0 || fallback.height > 0 ? fallback : null
}

export function pointInRange(range: Range, x: number, y: number): boolean {
  for (const r of range.getClientRects()) {
    if (r.width > 0 && r.height > 0 && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return true
  }
  return false
}

let lastHighlights: [Range[], Range[], Range[]] = [[], [], []]

function sameRanges(a: Range[], b: Range[]): boolean {
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i += 1) {
    const x = a[i]
    const y = b[i]
    if (x === y) continue
    if (!x || !y) return false
    if (x.startContainer !== y.startContainer || x.startOffset !== y.startOffset
      || x.endContainer !== y.endContainer || x.endOffset !== y.endOffset) return false
  }
  return true
}

export function syncAnnotationHighlights(groups: { base?: Range[]; active?: Range[]; flash?: Range[] }): void {
  if (typeof CSS === 'undefined' || !('highlights' in CSS)) return
  const next: [Range[], Range[], Range[]] = [groups.base ?? [], groups.active ?? [], groups.flash ?? []]
  if (sameRanges(lastHighlights[0], next[0]) && sameRanges(lastHighlights[1], next[1]) && sameRanges(lastHighlights[2], next[2])) return
  lastHighlights = next
  for (const key of HIGHLIGHT_KEYS) CSS.highlights.delete(key)
  next.forEach((ranges, priority) => {
    const key = HIGHLIGHT_KEYS[priority]
    if (!ranges.length || key === undefined) return
    const highlight = new Highlight(...ranges)
    highlight.priority = priority
    CSS.highlights.set(key, highlight)
  })
}

export const clearAnnotationHighlights = () => syncAnnotationHighlights({})

export function captureMessageAnnotation(body: HTMLElement): CapturedAnnotation | null {
  const messageId = body.dataset.annotatableMessageId
  if (!messageId) return null
  const map = collectTextMap(body)
  const raw = map.fullText
  const startOffset = raw.length - raw.trimStart().length
  if (startOffset >= raw.length) return null
  const newline = raw.indexOf('\n', startOffset)
  const rawEnd = Math.min(raw.length, newline !== -1 ? newline : raw.length, startOffset + 80)
  const endOffset = rawEnd - (raw.slice(startOffset, rawEnd).length - raw.slice(startOffset, rawEnd).trimEnd().length)
  const range = rangeFromOffsets(map, startOffset, endOffset)
  if (!range) return null
  return {
    messageId,
    quote: raw.slice(startOffset, endOffset),
    startOffset,
    endOffset,
    prefix: raw.slice(Math.max(0, startOffset - CONTEXT_RADIUS), startOffset),
    suffix: raw.slice(endOffset, endOffset + CONTEXT_RADIUS),
    range,
  }
}

const jumpListeners = new Set<(target: AnnotationJumpTarget) => void>()
export const requestAnnotationJump = (target: AnnotationJumpTarget) => { for (const fn of jumpListeners) fn(target) }
export const subscribeAnnotationJump = (fn: (target: AnnotationJumpTarget) => void) => {
  jumpListeners.add(fn)
  return () => { jumpListeners.delete(fn) }
}

const annotateListeners = new Set<(messageId: string, opener: HTMLElement | null) => void>()
export const requestMessageAnnotation = (messageId: string, opener: HTMLElement | null = null) => {
  for (const fn of annotateListeners) fn(messageId, opener)
}
export const subscribeMessageAnnotation = (fn: (messageId: string, opener: HTMLElement | null) => void) => {
  annotateListeners.add(fn)
  return () => { annotateListeners.delete(fn) }
}
