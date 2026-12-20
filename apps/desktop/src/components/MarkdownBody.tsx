import { createContext, createElement, useContext, Children, isValidElement, memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode } from 'react'
import { Fragment, jsx, jsxs } from 'react/jsx-runtime'
import { desktopBridge } from '../desktopBridge'
import { useReducedMotion } from '../motion'
import { toJsxRuntime, type Components } from 'hast-util-to-jsx-runtime'
import { urlAttributes } from 'html-url-attributes'
import remarkGfm from 'remark-gfm'
import remarkMath from 'remark-math'
import remarkParse from 'remark-parse'
import remarkRehype from 'remark-rehype'
import { unified } from 'unified'
import { visit } from 'unist-util-visit'
import { VFile } from 'vfile'
import { appStore } from '../appStore'
import { CodeTokens, useCodeTokens } from '../highlight'
import { useSelectionGuard } from '../interactions'
import { splitMarkdownBlocks } from '../markdownBlocks'
import { classifyMarkdownHref } from '../workspace'
import { CopyButton } from './CopyButton'
import { MermaidDiagram } from './MermaidDiagram'

export function MarkdownBody({ text, streaming = false }: { text: string; streaming?: boolean }) {
  const visible = useStreamedText(text, streaming)
  const blocks = useMemo(() => splitMarkdownBlocks(visible), [visible])
  useEffect(() => {
    if (streaming && !katexRenderer && !loadingKatex && visible.includes('$')) {
      void ensureKatexLoaded()
    }
  }, [streaming, visible])
  return (
    <Streaming.Provider value={streaming}>
      {blocks.map((block, index) => (
        <MarkdownBlock key={index} text={block} animate={streaming && index === blocks.length - 1} />
      ))}
    </Streaming.Provider>
  )
}

const MarkdownBlock = memo(function MarkdownBlock({ text, animate }: { text: string; animate: boolean }) {
  return (
    <IsFinalStreamingBlock.Provider value={animate}>
      <AnimateStream.Provider value={animate}><RenderedMarkdown text={text} /></AnimateStream.Provider>
    </IsFinalStreamingBlock.Provider>
  )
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

function ensureKatexLoaded(): Promise<KatexRenderer | undefined> {
  if (katexRenderer) return Promise.resolve(katexRenderer)
  loadingKatex ??= Promise.all([
    import('rehype-katex'),
    import('katex/dist/katex.min.css'),
  ]).then(([{ default: renderer }]) => katexRenderer = renderer, () => {
    loadingKatex = undefined
    return undefined
  })
  return loadingKatex
}

const baseMarkdownProcessor = unified()
  .use(remarkParse)
  .use(remarkGfm)
  .use(remarkMath)
  .use(remarkRehype, { allowDangerousHtml: true })
  .freeze()

let katexMarkdownProcessor: typeof baseMarkdownProcessor | undefined

function getMarkdownProcessor(katex: KatexRenderer | undefined) {
  if (!katex) return baseMarkdownProcessor
  katexMarkdownProcessor ??= baseMarkdownProcessor().use(katex).freeze()
  return katexMarkdownProcessor
}

const safeUrlProtocol = /^(https?|ircs?|mailto|xmpp)$/i

function sanitizeUrl(value: string): string {
  const colon = value.indexOf(':')
  const questionMark = value.indexOf('?')
  const numberSign = value.indexOf('#')
  const slash = value.indexOf('/')
  if (
    colon === -1
    || (slash !== -1 && colon > slash)
    || (questionMark !== -1 && colon > questionMark)
    || (numberSign !== -1 && colon > numberSign)
    || safeUrlProtocol.test(value.slice(0, colon))
  ) {
    return value
  }
  return ''
}

function renderMarkdown(text: string, katex: KatexRenderer | undefined) {
  const processor = getMarkdownProcessor(katex)
  const file = new VFile(text || ' ')
  const tree = processor.runSync(processor.parse(file), file)
  visit(tree, (node, index, parent) => {
    if (node.type === 'raw' && parent && typeof index === 'number') {
      parent.children[index] = { type: 'text', value: node.value }
      return index
    }
    if (node.type === 'element') {
      for (const key in urlAttributes) {
        if (Object.hasOwn(urlAttributes, key) && Object.hasOwn(node.properties, key)) {
          const value = node.properties[key]
          const test = urlAttributes[key]
          if (test === null || test?.includes(node.tagName)) {
            const raw = String(value || '')
            node.properties[key] = node.tagName === 'a' && key === 'href'
              ? (classifyMarkdownHref(raw).kind === 'none' ? '' : raw)
              : sanitizeUrl(raw)
          }
        }
      }
    }
  })
  return toJsxRuntime(tree, {
    Fragment,
    components: markdownComponents,
    ignoreInvalidStyle: true,
    jsx,
    jsxs,
    passKeys: true,
    passNode: true,
  })
}

const RenderedMarkdown = memo(function RenderedMarkdown({ text }: { text: string }) {
  const [rehypeKatex, setRehypeKatex] = useState(() => katexRenderer)
  const [needsKatex, requestKatex] = useState(false)
  useEffect(() => {
    if (!needsKatex || rehypeKatex) return
    let active = true
    void ensureKatexLoaded().then(renderer => { if (active && renderer) setRehypeKatex(() => renderer) })
    return () => { active = false }
  }, [needsKatex, rehypeKatex])
  const content = useMemo(() => renderMarkdown(text, rehypeKatex), [text, rehypeKatex])
  return <RequestKatex.Provider value={requestKatex}>{content}</RequestKatex.Provider>
})

function MathSource({ children }: { children: ReactNode }) {
  const requestKatex = useContext(RequestKatex)
  useEffect(() => { requestKatex(true) }, [requestKatex])
  return children
}

function MarkdownTable({ children }: { children?: ReactNode }) {
  const streaming = useContext(Streaming)
  return <div className="markdown-table-scroll"><table className={streaming ? 'is-streaming' : undefined}>{children}</table></div>
}

function activateLocalFile(path: string, cwd: string, event: MouseEvent<HTMLElement>) {
  if (event.ctrlKey || event.metaKey) {
    void desktopBridge.openPath(cwd, path).catch(() => {
      appStore.openFile(path, cwd)
    })
  } else {
    appStore.openFile(path, cwd)
  }
}

const InsideLink = createContext(false)

function MarkdownLink({ href, children }: { href?: string; children?: ReactNode }) {
  const base = useContext(PathBase)
  const selectionGuard = useSelectionGuard()
  const target = classifyMarkdownHref(href ?? '')
  if (target.kind === 'external') {
    return (
      <InsideLink.Provider value={true}>
        <a href={target.href} target="_blank" rel="noreferrer" {...selectionGuard()}><StreamText>{children}</StreamText></a>
      </InsideLink.Provider>
    )
  }
  if (target.kind === 'file') {
    const open = (event: MouseEvent<HTMLElement>) => {
      const cwd = base ?? appStore.getSnapshot().session?.summary.cwd
      if (cwd) activateLocalFile(target.path, cwd, event)
    }
    return (
      <InsideLink.Provider value={true}>
        <button type="button" className="file-link markdown-file-link" data-keep-file-panel title={`在文件栏打开 ${target.path}（Ctrl+点击用默认程序打开）`} {...selectionGuard(open)}>
          <StreamText>{children}</StreamText>
        </button>
      </InsideLink.Provider>
    )
  }
  return <InsideLink.Provider value={true}><StreamText>{children}</StreamText></InsideLink.Provider>
}

export const PathBase = createContext<string | null>(null)

const pathLike = /^(?:(?:~|[A-Za-z]:|\.{1,2})[\\/]|[\\/]|[\p{L}\p{M}\p{N}_.@+() -]+[\\/])(?:[\p{L}\p{M}\p{N}_.@+() -]+[\\/])*(?:\.[\p{L}\p{M}\p{N}_.@+() -]+|[\p{L}\p{M}\p{N}_.@+() -]+\.[A-Za-z0-9]{1,10})(?::\d+){0,2}$/u
const fileNameLike = /^(?:\.[\p{L}\p{M}\p{N}_.@+() -]+|[\p{L}\p{M}\p{N}_.@+() -]+\.(?:md|markdown|txt|json|jsonc|toml|ya?ml|ts|tsx|js|jsx|mjs|cjs|rs|py|go|java|c|h|cpp|css|html|sh|ps1|lock|env))(?::\d+){0,2}$/iu
const inlineUrlLike = /^https?:\/\/\S+$/i

function InlineCode({ children, className }: { children?: ReactNode; className?: string }) {
  const base = useContext(PathBase)
  const streaming = useContext(Streaming)
  const insideLink = useContext(InsideLink)
  const selectionGuard = useSelectionGuard()
  const text = typeof children === 'string' ? children.trim() : ''
  if (!streaming && !insideLink && !className && inlineUrlLike.test(text)) {
    const target = classifyMarkdownHref(text)
    if (target.kind === 'external') {
      return <a href={target.href} target="_blank" rel="noreferrer" title="在默认浏览器中打开" {...selectionGuard()}><code><StreamText>{children}</StreamText></code></a>
    }
  }
  if (streaming || insideLink || className || !(pathLike.test(text) || fileNameLike.test(text))) {
    const code = <code className={className}><StreamText>{children}</StreamText></code>
    return className?.split(' ').includes('language-math') ? <MathSource>{code}</MathSource> : code
  }
  const path = text.replace(/(?::\d+){1,2}$/, '')
  const open = (event: MouseEvent<HTMLElement>) => {
    const cwd = base ?? appStore.getSnapshot().session?.summary.cwd
    if (cwd) activateLocalFile(path, cwd, event)
  }
  return <button type="button" className="file-link" data-keep-file-panel title={`在文件栏打开 ${path}（Ctrl+点击用默认程序打开）`} {...selectionGuard(open)}><code>{children}</code></button>
}

const Streaming = createContext(false)
const AnimateStream = createContext(false)
const IsFinalStreamingBlock = createContext(false)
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
        while (split < prev.chunks.length && (prev.chunks[split]?.expiresAt ?? Infinity) <= now) split += 1
        if (split === 0) return prev
        let settled = prev.settled
        for (let i = 0; i < split; i += 1) settled += prev.chunks[i]?.text ?? ''
        return { ...prev, settled, chunks: prev.chunks.slice(split) }
      })
    }, delay)
    return () => clearTimeout(timer)
  }, [nextExpiry])
  return <>{state.settled}{state.chunks.map(chunk =>
    <span className="stream-char" style={streamChunkStyle} key={chunk.id}>{chunk.text}</span>)}</>
}

function AnimatedStreamText({ children }: { children?: ReactNode }) {
  const reduced = useReducedMotion()
  if (reduced) return children
  return Children.map(children, child => typeof child === 'string'
    ? <StreamingText text={child} />
    : child)
}

function StreamText({ children }: { children?: ReactNode }) {
  const animate = useContext(AnimateStream)
  if (!animate) return children
  return <AnimatedStreamText>{children}</AnimatedStreamText>
}

const streamTagNames = ['h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'p', 'li', 'td', 'th', 'del', 'strong', 'em'] as const
const markdownComponents: Partial<Components> = {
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
  const raw = props?.children
  const text = (typeof raw === 'string'
    ? raw
    : typeof raw === 'number'
      ? String(raw)
      : Array.isArray(raw)
        ? raw.filter((item): item is string | number => typeof item === 'string' || typeof item === 'number').join('')
        : ''
  ).replace(/\n$/, '')
  const language = /language-([\w-]+)/.exec(props?.className ?? '')?.[1] ?? ''
  const streaming = useContext(Streaming)
  const isFinalStreaming = useContext(IsFinalStreamingBlock)
  const body = language ? <HighlightedCode code={text} language={language} /> : <pre><code><StreamText>{text}</StreamText></code></pre>
  const block = language
    ? <div className="code-block"><div className="code-block-header"><span>{language}</span><CopyButton text={text} label="复制代码" iconOnly /></div>{body}</div>
    : <div className="code-block is-plain"><div className="code-block-float"><CopyButton text={text} label="复制代码" iconOnly /></div>{body}</div>
  if (props?.className?.split(' ').includes('language-math')) return <MathSource>{block}</MathSource>
  return language === 'mermaid' && (!streaming || !isFinalStreaming) ? <MermaidDiagram code={text} fallback={block} /> : block
}

const HighlightedCode = memo(function HighlightedCode({ code, language }: { code: string; language: string }) {
  const tokens = useCodeTokens(code, language)
  return <pre><code>{tokens === null ? code : tokens.map((line, row) => <HighlightedLine key={row} tokens={line} newline={row < tokens.length - 1} />)}</code></pre>
})

const HighlightedLine = memo(function HighlightedLine({ tokens, newline }: { tokens: Parameters<typeof CodeTokens>[0]['tokens']; newline: boolean }) {
  return <span><CodeTokens tokens={tokens} />{newline ? '\n' : ''}</span>
})
