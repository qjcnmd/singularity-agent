import { createContext, createElement, useContext, Children, isValidElement, memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { useReducedMotion } from 'motion/react'
import ReactMarkdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import remarkMath from 'remark-math'
import { appStore } from '../appStore'
import { CodeTokens, useCodeTokens } from '../highlight'
import { useSelectionGuard } from '../interactions'
import { splitMarkdownBlocks } from '../markdownBlocks'
import { CopyButton } from './CopyButton'
import { MermaidDiagram } from './MermaidDiagram'

export function MarkdownBody({ text, streaming = false }: { text: string; streaming?: boolean }) {
  const visible = useStreamedText(text, streaming)
  const blocks = useMemo(() => (streaming ? splitMarkdownBlocks(visible) : null), [streaming, visible])
  return (
    <Streaming.Provider value={streaming}>
      {blocks !== null ? (
        blocks.map((block, index) => (
          <MarkdownBlock key={index} text={block} animate={index === blocks.length - 1} />
        ))
      ) : (
        <RenderedMarkdown text={visible} />
      )}
    </Streaming.Provider>
  )
}

const MarkdownBlock = memo(function MarkdownBlock({ text, animate }: { text: string; animate: boolean }) {
  return <AnimateStream.Provider value={animate}><RenderedMarkdown text={text} /></AnimateStream.Provider>
})

export function useStreamedText(text: string, streaming: boolean) {
  const reducedMotion = useReducedMotion()
  const [visible, setVisible] = useState(text)
  const targetRef = useRef(text)
  const shownRef = useRef(text)
  const frameRef = useRef(0)
  const lastPaintRef = useRef(0)
  targetRef.current = text

  useLayoutEffect(() => {
    const cancel = () => {
      if (frameRef.current) {
        cancelAnimationFrame(frameRef.current)
        frameRef.current = 0
      }
    }
    if (!streaming || reducedMotion || !text.startsWith(shownRef.current)) {
      cancel()
      shownRef.current = text
      setVisible(text)
      return
    }
    if (shownRef.current.length >= text.length || frameRef.current) return
    lastPaintRef.current = performance.now()
    const reveal = (now: number) => {
      const target = targetRef.current
      if (!target.startsWith(shownRef.current)) {
        frameRef.current = 0
        shownRef.current = target
        setVisible(target)
        return
      }
      const remaining = target.length - shownRef.current.length
      if (remaining <= 0) {
        frameRef.current = 0
        return
      }
      const dt = now - lastPaintRef.current
      const minInterval = Math.min(64, 14 + Math.floor(target.length / 400))
      if (dt >= minInterval || remaining <= 2) {
        const step = remaining <= 2 ? remaining : Math.max(1, Math.ceil(remaining * (1 - Math.exp(-Math.min(dt, 96) / 45))))
        let end = Math.min(target.length, shownRef.current.length + step)
        const previous = target.charCodeAt(end - 1)
        if (end < target.length && previous >= 0xd800 && previous <= 0xdbff) end += 1
        shownRef.current = target.slice(0, end)
        lastPaintRef.current = now
        setVisible(shownRef.current)
      }
      if (shownRef.current.length < target.length) frameRef.current = requestAnimationFrame(reveal)
      else frameRef.current = 0
    }
    frameRef.current = requestAnimationFrame(reveal)
  }, [text, streaming, reducedMotion])

  useEffect(() => () => {
    if (frameRef.current) {
      cancelAnimationFrame(frameRef.current)
      frameRef.current = 0
    }
  }, [])

  return !streaming || reducedMotion || !text.startsWith(visible) ? text : visible
}

type KatexRenderer = typeof import('rehype-katex')['default']
let katexRenderer: KatexRenderer | undefined
let loadingKatex: Promise<KatexRenderer | undefined> | undefined
const RequestKatex = createContext<(needed: true) => void>(() => {})

const RenderedMarkdown = memo(function RenderedMarkdown({ text }: { text: string }) {
  const [rehypeKatex, setRehypeKatex] = useState(() => katexRenderer)
  const [needsKatex, requestKatex] = useState(false)
  useEffect(() => {
    if (!needsKatex || rehypeKatex) return
    let active = true
    loadingKatex ??= Promise.all([
      import('rehype-katex'),
      import('katex/dist/katex.min.css'),
    ]).then(([{ default: renderer }]) => katexRenderer = renderer, () => {
      loadingKatex = undefined
      return undefined
    })
    void loadingKatex.then(renderer => { if (active && renderer) setRehypeKatex(() => renderer) })
    return () => { active = false }
  }, [needsKatex, rehypeKatex])
  return (
    <RequestKatex.Provider value={requestKatex}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm, remarkMath]}
        rehypePlugins={rehypeKatex ? [rehypeKatex] : undefined}
        components={markdownComponents}
      >
        {text || ' '}
      </ReactMarkdown>
    </RequestKatex.Provider>
  )
})

function MathSource({ children }: { children: ReactNode }) {
  const requestKatex = useContext(RequestKatex)
  useEffect(() => { requestKatex(true) }, [requestKatex])
  return children
}

function MarkdownTable({ children }: { children?: ReactNode }) {
  return <div className="markdown-table-scroll"><table>{children}</table></div>
}

function MarkdownLink({ href, children }: { href?: string; children?: ReactNode }) {
  const selectionGuard = useSelectionGuard()
  return <a href={href} target="_blank" rel="noreferrer" {...selectionGuard()}><StreamText>{children}</StreamText></a>
}

export const PathBase = createContext<string | null>(null)

const pathLike = /^(?:(?:~|[A-Za-z]:|\.{1,2})[\\/]|[\\/]|[\p{L}\p{M}\p{N}_.@+() -]+[\\/])(?:[\p{L}\p{M}\p{N}_.@+() -]+[\\/])*(?:\.[\p{L}\p{M}\p{N}_.@+() -]+|[\p{L}\p{M}\p{N}_.@+() -]+\.[A-Za-z0-9]{1,10})(?::\d+){0,2}$/u
const fileNameLike = /^(?:\.[\p{L}\p{M}\p{N}_.@+() -]+|[\p{L}\p{M}\p{N}_.@+() -]+\.(?:md|markdown|txt|json|jsonc|toml|ya?ml|ts|tsx|js|jsx|mjs|cjs|rs|py|go|java|c|h|cpp|css|html|sh|ps1|lock|env))(?::\d+){0,2}$/iu

function InlineCode({ children, className }: { children?: ReactNode; className?: string }) {
  const base = useContext(PathBase)
  const streaming = useContext(Streaming)
  const selectionGuard = useSelectionGuard()
  const text = typeof children === 'string' ? children.trim() : ''
  if (streaming || className || !(pathLike.test(text) || fileNameLike.test(text))) {
    const code = <code className={className}><StreamText>{children}</StreamText></code>
    return className?.split(' ').includes('language-math') ? <MathSource>{code}</MathSource> : code
  }
  const path = text.replace(/(?::\d+){1,2}$/, '')
  const open = () => {
    const cwd = base ?? appStore.getSnapshot().session?.summary.cwd
    if (cwd) appStore.openFile(path, cwd)
  }
  return <code className="file-link" role="link" tabIndex={0} title={`在文件栏打开 ${path}`} {...selectionGuard(open)}
    onKeyDown={event => { if (event.key === 'Enter') open() }}>{children}</code>
}

const Streaming = createContext(false)
const AnimateStream = createContext(false)
const streamFadeMs = 180
const streamChunkStyle = { animationDuration: `${streamFadeMs}ms` }

type StreamChunk = { id: number; text: string; expiresAt: number }
type StreamChunkState = { settled: string; chunks: StreamChunk[]; seen: string; nextId: number }

function StreamingText({ text }: { text: string }) {
  const [state, setState] = useState<StreamChunkState>(() => ({
    settled: '',
    chunks: text ? [{ id: 0, text, expiresAt: performance.now() + streamFadeMs }] : [],
    seen: text,
    nextId: 1,
  }))
  useLayoutEffect(() => {
    setState(prev => {
      if (text === prev.seen) return prev
      const expiresAt = performance.now() + streamFadeMs
      if (text.startsWith(prev.seen)) {
        const delta = text.slice(prev.seen.length)
        return {
          settled: prev.settled,
          chunks: [...prev.chunks, { id: prev.nextId, text: delta, expiresAt }],
          seen: text,
          nextId: prev.nextId + 1,
        }
      }
      return {
        settled: '',
        chunks: text ? [{ id: prev.nextId, text, expiresAt }] : [],
        seen: text,
        nextId: prev.nextId + 1,
      }
    })
  }, [text])
  const nextExpiry = state.chunks[0]?.expiresAt
  useEffect(() => {
    if (nextExpiry === undefined) return
    const delay = Math.max(0, nextExpiry - performance.now())
    const timer = setTimeout(() => {
      const now = performance.now() + 8
      setState(prev => {
        if (prev.chunks.length === 0) return prev
        let split = 0
        while (split < prev.chunks.length && prev.chunks[split].expiresAt <= now) split += 1
        if (split === 0) return prev
        let settled = prev.settled
        for (let i = 0; i < split; i += 1) settled += prev.chunks[i].text
        return { ...prev, settled, chunks: prev.chunks.slice(split) }
      })
    }, delay)
    return () => clearTimeout(timer)
  }, [nextExpiry])
  return <>{state.settled}{state.chunks.map(chunk =>
    <span className="stream-char" style={streamChunkStyle} key={chunk.id}>{chunk.text}</span>)}</>
}

function StreamText({ children }: { children?: ReactNode }) {
  const animate = useContext(AnimateStream)
  const reduced = useReducedMotion()
  if (!animate || reduced) return children
  return Children.map(children, child => typeof child === 'string'
    ? <StreamingText text={child} />
    : child)
}

const streamTagNames = ['h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'p', 'li', 'td', 'th', 'del', 'strong', 'em'] as const
const markdownComponents: Components = {
  pre: CodeBlock,
  table: MarkdownTable,
  a: MarkdownLink,
  code: InlineCode,
  ...Object.fromEntries(streamTagNames.map(tag => [
    tag,
    ({ children }: { children?: ReactNode }) => createElement(tag, null, createElement(StreamText, null, children)),
  ])),
}

function CodeBlock({ children }: { children?: ReactNode }) {
  const props = isValidElement<{ children?: ReactNode; className?: string }>(children) ? children.props : undefined
  const text = String(props?.children ?? '').replace(/\n$/, '')
  const language = /language-([\w-]+)/.exec(props?.className ?? '')?.[1] ?? ''
  const streaming = useContext(Streaming)
  const body = language ? <HighlightedCode code={text} language={language} /> : <pre><code><StreamText>{text}</StreamText></code></pre>
  const block = <div className="code-block"><div className="code-block-header"><span>{language || '代码'}</span><CopyButton text={text} label="复制代码" /></div>{body}</div>
  if (props?.className?.split(' ').includes('language-math')) return <MathSource>{block}</MathSource>
  return language === 'mermaid' && !streaming ? <MermaidDiagram code={text} fallback={block} /> : block
}

const HighlightedCode = memo(function HighlightedCode({ code, language }: { code: string; language: string }) {
  const tokens = useCodeTokens(code, language)
  return <pre><code>{tokens === null ? code : tokens.map((line, row) => <HighlightedLine key={row} tokens={line} newline={row < tokens.length - 1} />)}</code></pre>
})

const HighlightedLine = memo(function HighlightedLine({ tokens, newline }: { tokens: Parameters<typeof CodeTokens>[0]['tokens']; newline: boolean }) {
  return <span><CodeTokens tokens={tokens} />{newline ? '\n' : ''}</span>
})
