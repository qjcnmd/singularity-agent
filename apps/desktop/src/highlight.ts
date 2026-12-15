import { createElement, memo, useEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import {
  languageIdFor,
  unpackTokens,
  type HighlightLine,
  type LanguageId,
  type PackedHighlight,
  type WorkerRequest,
  type WorkerResponse,
} from './highlightTypes'

const tokenCache = new Map<string, HighlightLine[]>()
const inflightRequests = new Map<string, Promise<HighlightLine[] | null>>()
const STREAM_THROTTLE_MS = 120

function tokenCacheKey(lang: LanguageId, code: string): string {
  return `${lang}\0${code}`
}

function cacheLines(lang: LanguageId, code: string, lines: HighlightLine[]): void {
  const key = tokenCacheKey(lang, code)
  if (tokenCache.size >= 80 && !tokenCache.has(key)) {
    const oldest = tokenCache.keys().next().value
    if (oldest !== undefined) tokenCache.delete(oldest)
  }
  tokenCache.set(key, lines)
}

function appendPlainTail(baseLines: HighlightLine[], tail: string): HighlightLine[] {
  const parts = tail.split('\n')
  if (baseLines.length === 0) {
    return parts.map(part => (part ? [{ content: part }] : []))
  }
  const next = baseLines.slice()
  const last = next[next.length - 1] ?? []
  const head = parts[0]
  if (head) next[next.length - 1] = [...last, { content: head }]
  for (let i = 1; i < parts.length; i += 1) {
    const part = parts[i]
    next.push(part ? [{ content: part }] : [])
  }
  return next
}

interface WorkerHighlightReply {
  replaceFromLine: number
  committedEnd: number
  lines: HighlightLine[]
}

let workerInstance: Worker | null = null
let workerFailed = false
let nextRequestId = 1
let nextStreamId = 1
const pendingResolvers = new Map<number, {
  resolve: (reply: WorkerHighlightReply | 'miss') => void
  reject: (reason?: unknown) => void
}>()

function getWorker(): Worker | null {
  if (workerFailed || typeof Worker === 'undefined') return null
  if (workerInstance) return workerInstance
  try {
    const worker = new Worker(new URL('./highlightWorker.ts', import.meta.url), { type: 'module' })
    worker.onmessage = (event: MessageEvent<WorkerResponse>) => {
      const msg = event.data
      const entry = pendingResolvers.get(msg.id)
      if (!entry) return
      pendingResolvers.delete(msg.id)
      if (msg.type === 'done') {
        entry.resolve({
          replaceFromLine: msg.replaceFromLine,
          committedEnd: msg.committedEnd,
          lines: unpackTokens(JSON.parse(msg.json) as PackedHighlight),
        })
      } else if (msg.type === 'miss') {
        entry.resolve('miss')
      } else {
        entry.reject(new Error('highlight failed'))
      }
    }
    worker.onerror = () => {
      workerFailed = true
      workerInstance = null
      worker.terminate()
      for (const [, entry] of pendingResolvers) entry.reject(new Error('highlight worker error'))
      pendingResolvers.clear()
    }
    workerInstance = worker
    return worker
  } catch {
    workerFailed = true
    return null
  }
}

function postTokenize(
  worker: Worker,
  lang: LanguageId,
  streamId: number,
  expectedCommittedEnd: number,
  delta: string,
): Promise<WorkerHighlightReply | 'miss'> {
  const id = nextRequestId++
  return new Promise<WorkerHighlightReply | 'miss'>((resolve, reject) => {
    pendingResolvers.set(id, { resolve, reject })
    worker.postMessage({
      type: 'tokenize',
      id,
      lang,
      streamId,
      expectedCommittedEnd,
      delta,
    } satisfies WorkerRequest)
  })
}

function requestFullHighlight(code: string, lang: LanguageId): Promise<HighlightLine[] | null> {
  const key = tokenCacheKey(lang, code)
  const hit = tokenCache.get(key)
  if (hit) return Promise.resolve(hit)
  const existing = inflightRequests.get(key)
  if (existing) return existing

  const worker = getWorker()
  if (!worker) return Promise.resolve(null)

  const run = (async () => {
    const reply = await postTokenize(worker, lang, 0, 0, code)
    if (reply === 'miss') return null
    cacheLines(lang, code, reply.lines)
    return reply.lines
  })().catch(() => null).finally(() => {
    inflightRequests.delete(key)
  })

  inflightRequests.set(key, run)
  return run
}

async function requestStreamHighlight(
  code: string,
  lang: LanguageId,
  streamId: number,
  expectedCommittedEnd: number,
): Promise<WorkerHighlightReply | null> {
  const worker = getWorker()
  if (!worker) return null
  if (expectedCommittedEnd > 0) {
    const reply = await postTokenize(worker, lang, streamId, expectedCommittedEnd, code.slice(expectedCommittedEnd))
    if (reply !== 'miss') return reply
  }
  const full = await postTokenize(worker, lang, streamId, 0, code)
  return full === 'miss' ? null : full
}

export function preloadLanguages(languages: readonly string[]): void {
  const worker = getWorker()
  if (!worker) return
  const unique = new Set<LanguageId>()
  for (const raw of languages) {
    const lang = languageIdFor(raw)
    if (lang !== 'text') unique.add(lang)
  }
  for (const lang of unique) {
    worker.postMessage({ type: 'warm', lang } satisfies WorkerRequest)
  }
}

export function prewarmCode(code: string, language: string): Promise<void> {
  const lang = languageIdFor(language)
  if (lang === 'text' || !code) return Promise.resolve()
  return requestFullHighlight(code, lang).then(() => {}, () => {})
}

interface HighlightResult {
  lang: LanguageId
  code: string
  committedEnd: number
  lines: HighlightLine[]
}

export function useCodeTokens(code: string, language: string) {
  const lang = languageIdFor(language)
  const cachedSync = lang !== 'text' && code ? tokenCache.get(tokenCacheKey(lang, code)) ?? null : null
  const [asyncResult, setAsyncResult] = useState<HighlightResult | null>(null)

  const mountedRef = useRef(true)
  const streamIdRef = useRef(0)
  const latestRef = useRef({ code, lang })
  const resultRef = useRef<HighlightResult | null>(null)
  const lastDispatchedRef = useRef<{ lang: LanguageId | 'text'; code: string; at: number }>({ lang: 'text', code: '', at: 0 })
  latestRef.current = { code, lang }
  resultRef.current = asyncResult

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      const sid = streamIdRef.current
      if (sid !== 0) {
        streamIdRef.current = 0
        const worker = getWorker()
        if (worker) worker.postMessage({ type: 'release', streamId: sid } satisfies WorkerRequest)
      }
    }
  }, [])

  useEffect(() => {
    if (lang === 'text' || cachedSync !== null || !code) return
    let cancelled = false
    const dispatch = async () => {
      lastDispatchedRef.current = { lang, code, at: performance.now() }
      if (streamIdRef.current === 0) streamIdRef.current = nextStreamId++
      const streamId = streamIdRef.current
      const prev = resultRef.current
      const canIncrement = prev !== null
        && prev.lang === lang
        && prev.committedEnd > 0
        && code.startsWith(prev.code)
      const expectedCommittedEnd = canIncrement ? prev.committedEnd : 0
      try {
        const reply = await requestStreamHighlight(code, lang, streamId, expectedCommittedEnd)
        if (!mountedRef.current || reply === null) return
        const latest = latestRef.current
        if (latest.lang !== lang || !latest.code.startsWith(code)) return
        setAsyncResult(current => {
          if (current && current.lang === lang && latest.code.startsWith(current.code) && current.code.length >= code.length) {
            return current
          }
          let mergedLines: HighlightLine[]
          if (reply.replaceFromLine > 0) {
            if (
              current === null
              || current.lang !== lang
              || !code.startsWith(current.code)
              || current.lines.length < reply.replaceFromLine
            ) {
              return current
            }
            // Preserve object identity of unchanged prefix lines so memo(HighlightedLine) hits 100%.
            mergedLines = current.lines.slice(0, reply.replaceFromLine).concat(reply.lines)
          } else {
            mergedLines = reply.lines
          }
          if (current && current.lang === lang && code.startsWith(current.code) && code.length > current.code.length) {
            tokenCache.delete(tokenCacheKey(current.lang, current.code))
          }
          cacheLines(lang, code, mergedLines)
          return { lang, code, committedEnd: reply.committedEnd, lines: mergedLines }
        })
      } catch {}
    }

    const prevDispatch = lastDispatchedRef.current
    const isStreamingAppend = prevDispatch.lang === lang
      && prevDispatch.code.length > 0
      && code.startsWith(prevDispatch.code)
      && code.length > prevDispatch.code.length
    const waitMs = isStreamingAppend
      ? Math.max(0, STREAM_THROTTLE_MS - (performance.now() - prevDispatch.at))
      : 0

    if (waitMs === 0) {
      void dispatch()
      return () => { cancelled = true }
    }
    const timer = window.setTimeout(() => {
      if (!cancelled) void dispatch()
    }, waitMs)
    return () => {
      cancelled = true
      window.clearTimeout(timer)
    }
  }, [code, lang, cachedSync])

  return useMemo(() => {
    if (cachedSync !== null) return cachedSync
    if (lang === 'text' || !code || asyncResult === null || asyncResult.lang !== lang) return null
    if (asyncResult.code === code) return asyncResult.lines
    if (code.startsWith(asyncResult.code)) {
      return appendPlainTail(asyncResult.lines, code.slice(asyncResult.code.length))
    }
    return null
  }, [cachedSync, lang, code, asyncResult])
}

export const CodeTokens = memo(function CodeTokens({ tokens }: { tokens: HighlightLine }) {
  return tokens.map((token, column) => createElement('span', {
    key: column,
    className: 'code-token',
    style: token.cachedStyle as CSSProperties | undefined,
  }, token.content))
})
