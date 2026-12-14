import { lazy, Suspense, useEffect, useId, useRef, useState, type CSSProperties, type MouseEvent, type ReactNode } from 'react'
import type { Mermaid } from 'mermaid'
import { Check, Ellipsis, Maximize2 } from 'lucide-react'
import { interceptSvgLinkClick, useSelectionGuard, useTimedFlag } from '../interactions'
import { Menu } from './Menu'

const DiagramViewer = lazy(() => import('./DiagramViewer').then(module => ({ default: module.DiagramViewer })))

let loading: Promise<Mermaid> | null = null
function loadMermaid(): Promise<Mermaid> {
  return loading ??= import('mermaid').then(({ default: mermaid }) => {
    mermaid.initialize({
      startOnLoad: false, suppressErrorRendering: true, securityLevel: 'strict', theme: 'base', look: 'classic', layout: 'dagre', fontFamily: 'inherit',
      flowchart: { wrappingWidth: 280, padding: 22, nodeSpacing: 56, rankSpacing: 56 },
      themeVariables: { fontSize: '15px' },
      // 写进图自带的样式表：mermaid 量节点尺寸时也按加粗字排版，不会量完再变宽溢出。
      themeCSS: `.node rect, .node polygon, .node circle { fill: var(--diagram-fill); stroke: var(--diagram-border); }
        .node rect { rx: 8px; ry: 8px; }
        .nodeLabel, .node .label, .node text { color: var(--diagram-text); fill: var(--diagram-text); font-weight: 600; }
        .edgePath .path, .flowchart-link { stroke: var(--mermaid-line); }
        .marker { fill: var(--mermaid-line); stroke: var(--mermaid-line); }
        .edgeLabel, .edgeLabel p, .edgeLabel span { color: var(--mermaid-ink-soft); background: var(--mermaid-edge-bg); }
        .edgeLabel rect, .labelBkg { fill: var(--mermaid-edge-bg); background-color: var(--mermaid-edge-bg); }
        .cluster rect { fill: var(--mermaid-cluster-bg); stroke: var(--mermaid-cluster-border); }
        .cluster-label .nodeLabel, .cluster-label span { color: var(--mermaid-ink); }`,
    })
    return mermaid
  }).catch(error => {
    loading = null
    throw error
  })
}

const minimumScale = .6

type RenderedDiagram = { svg: string; width: number; height: number }
const diagramCache = new Map<string, RenderedDiagram>()

function cacheDiagram(code: string, value: RenderedDiagram): void {
  if (diagramCache.size >= 40 && !diagramCache.has(code)) {
    const oldest = diagramCache.keys().next().value
    if (oldest !== undefined) diagramCache.delete(oldest)
  }
  diagramCache.set(code, value)
}

export function MermaidDiagram({ code, fallback }: { code: string; fallback: ReactNode }) {
  const id = `mermaid-${useId().replace(/[^\w-]/g, '')}`
  const [diagram, setDiagram] = useState<RenderedDiagram | null>(() => diagramCache.get(code) ?? null)
  const [failed, setFailed] = useState(false)
  const [viewing, setViewing] = useState(false)
  const [showCode, setShowCode] = useState(false)
  const [menuOpen, setMenuOpen] = useState(false)
  const [copied, setCopied] = useTimedFlag(1200)
  const menuButton = useRef<HTMLButtonElement>(null)
  const selectionGuard = useSelectionGuard()
  useEffect(() => {
    const cached = diagramCache.get(code)
    if (cached) {
      setDiagram(cached)
      setFailed(false)
      return
    }
    let active = true
    setDiagram(null)
    setFailed(false)
    async function renderDiagram() {
      const mermaid = await loadMermaid()
      if (!active) return
      const stage = document.createElement('div')
      stage.className = 'mermaid-stage'
      document.body.append(stage)
      try {
        const { svg } = await mermaid.render(id, code, stage)
        const [width = 0, height = 0] = /viewBox="[\d.-]+ [\d.-]+ ([\d.]+) ([\d.]+)/.exec(svg)?.slice(1).map(Number) ?? []
        const rendered = { svg, width, height }
        cacheDiagram(code, rendered)
        if (active) setDiagram(rendered)
      } finally {
        stage.remove()
      }
    }
    void renderDiagram().catch(() => {
      if (active) setFailed(true)
    })
    return () => { active = false }
  }, [code, id])
  if (diagram === null) return failed ? fallback : <div className="mermaid-block is-loading">{fallback}</div>
  const open = () => setViewing(true)
  const copy = () => { void navigator.clipboard.writeText(code).then(() => setCopied(true), () => setShowCode(true)) }
  return <>
    <div className="mermaid-block">
      <div className="mermaid-tools">
        <button ref={menuButton} type="button" className="icon-button" aria-label={copied ? '已复制代码' : '图的更多操作'} aria-haspopup="menu" aria-expanded={menuOpen}
          onClick={() => setMenuOpen(true)}>{copied ? <Check size={16} /> : <Ellipsis size={16} />}</button>
        <button type="button" className="icon-button" aria-label="放大查看图" onClick={open}><Maximize2 size={15} /></button>
      </div>
      {/* securityLevel: 'strict' 已经清理过 SVG 里的脚本和事件属性。 */}
      <div className="mermaid-diagram" role="button" tabIndex={0} aria-label="放大查看图"
        style={{ '--diagram-min-width': `${Math.round(diagram.width * minimumScale)}px` } as CSSProperties}
        onClickCapture={(event: MouseEvent<HTMLDivElement>) => interceptSvgLinkClick(event)}
        {...selectionGuard(open)}
        onKeyDown={event => { if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); open() } }}
        dangerouslySetInnerHTML={{ __html: diagram.svg }} />
    </div>
    {showCode && fallback}
    {menuOpen && <Menu anchor={menuButton} label="图的更多操作" onClose={() => setMenuOpen(false)} entries={[
      { id: 'copy', label: '复制代码', onSelect: copy },
      { id: 'code', label: showCode ? '隐藏代码' : '查看代码', onSelect: () => setShowCode(shown => !shown) },
    ]} />}
    {viewing && <Suspense fallback={null}><DiagramViewer {...diagram} onClose={() => setViewing(false)} /></Suspense>}
  </>
}
