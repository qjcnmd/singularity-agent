import { createElement, memo, useEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import {
  languageIdFor,
  loadedLanguages,
  loadLanguage,
  tokenizeFull,
  unpackTokens,
  type HighlightLine,
  type LanguageId,
  type PackedHighlight,
} from './highlightEngine'
import type { WorkerRequest, WorkerResponse } from './highlightWorker'

const tokenCache = new Map<string, HighlightLine[]>()
const inflightRequests = new Map<string, Promise<HighlightLine[]>>()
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
  const last = next[next.length - 1]
  if (parts[0]) next[next.length - 1] = [...last, { content: parts[0] }]
  for (let i = 1; i < parts.length; i += 1) {
    next.push(parts[i] ? [{ content: parts[i] }] : [])
  }
  return next
}

let workerInstance: Worker | null = null
let workerFailed = false
let nextRequestId = 1
const pendingResolvers = new Map<number, { resolve: (lines: HighlightLine[]) => void; reject: (reason?: unknown) => void }>()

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
      if (msg.type === 'done') entry.resolve(unpackTokens(JSON.parse(msg.json) as PackedHighlight))
      else entry.reject(new Error('highlight failed'))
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

function requestHighlight(code: string, lang: LanguageId): Promise<HighlightLine[]> {
  const key = tokenCacheKey(lang, code)
  const hit = tokenCache.get(key)
  if (hit) return Promise.resolve(hit)
  const existing = inflightRequests.get(key)
  if (existing) return existing

  const run = (async () => {
    const worker = getWorker()
    if (worker) {
      try {
        const id = nextRequestId++
        const lines = await new Promise<HighlightLine[]>((resolve, reject) => {
          pendingResolvers.set(id, { resolve, reject })
          worker.postMessage({ type: 'tokenize', id, code, lang } satisfies WorkerRequest)
        })
        cacheLines(lang, code, lines)
        return lines
      } catch (error) {
        if (!workerFailed) throw error
      }
    }
    const highlighter = await loadLanguage(lang)
    const lines = tokenizeFull(highlighter, code, lang)
    cacheLines(lang, code, lines)
    return lines
  })().finally(() => {
    inflightRequests.delete(key)
  })

  inflightRequests.set(key, run)
  return run
}

export function preloadLanguages(languages: readonly string[]): void {
  const worker = getWorker()
  const unique = new Set<LanguageId>()
  for (const raw of languages) {
    const lang = languageIdFor(raw)
    if (lang !== 'text') unique.add(lang)
  }
  for (const lang of unique) {
    if (worker) worker.postMessage({ type: 'warm', lang } satisfies WorkerRequest)
    else if (!loadedLanguages.has(lang)) void loadLanguage(lang).catch(() => {})
  }
}

export function prewarmCode(code: string, language: string): Promise<void> {
  const lang = languageIdFor(language)
  if (lang === 'text' || !code) return Promise.resolve()
  return requestHighlight(code, lang).then(() => {}, () => {})
}

export function useCodeTokens(code: string, language: string) {
  const lang = languageIdFor(language)
  const cachedSync = lang !== 'text' && code ? tokenCache.get(tokenCacheKey(lang, code)) ?? null : null
  const [asyncResult, setAsyncResult] = useState<{ lang: LanguageId; code: string; lines: HighlightLine[] } | null>(null)

  const mountedRef = useRef(true)
  const latestRef = useRef({ code, lang })
  const lastDispatchedRef = useRef<{ lang: LanguageId | 'text'; code: string; at: number }>({ lang: 'text', code: '', at: 0 })
  latestRef.current = { code, lang }

  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])

  useEffect(() => {
    if (lang === 'text' || cachedSync !== null || !code) return
    let cancelled = false
    const dispatch = async () => {
      lastDispatchedRef.current = { lang, code, at: performance.now() }
      try {
        const lines = await requestHighlight(code, lang)
        if (!mountedRef.current) return
        const latest = latestRef.current
        if (latest.lang !== lang || !latest.code.startsWith(code)) return
        setAsyncResult(prev => {
          if (prev && prev.lang === lang && latest.code.startsWith(prev.code) && prev.code.length >= code.length) {
            return prev
          }
          if (prev && prev.lang === lang && code.startsWith(prev.code) && code.length > prev.code.length) {
            tokenCache.delete(tokenCacheKey(prev.lang, prev.code))
          }
          return { lang, code, lines }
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
    style: (token.cachedStyle ?? {
      ...token.htmlStyle,
      fontStyle: (token.fontStyle ?? 0) & 1 ? 'italic' : undefined,
      fontWeight: (token.fontStyle ?? 0) & 2 ? 'bold' : undefined,
    }) as CSSProperties,
  }, token.content))
})
