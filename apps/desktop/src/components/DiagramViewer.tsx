import { useCallback, useEffect, useLayoutEffect, useRef, useState, type MouseEvent, type PointerEvent, type WheelEvent } from 'react'
import { Minus, Plus, RotateCcw, X } from 'lucide-react'
import { interceptSvgLinkClick } from '../interactions'
import { Dialog } from './Dialog'

type View = { x: number; y: number; scale: number }

const minScale = .2
const maxScale = 8
const maxFitScale = 1.5
const fitMargin = 40
const minStageHeight = 200
const dragThreshold = 4
const panStep = 48

export function DiagramViewer({ svg, width, height, onClose }: { svg: string; width: number; height: number; onClose: () => void }) {
  const stage = useRef<HTMLDivElement>(null)
  const [view, setView] = useState<View | null>(null)
  const [stageHeight, setStageHeight] = useState<number>()
  const drag = useRef<{ startX: number; startY: number; view: View; moved: boolean } | null>(null)
  const lastDragged = useRef(false)

  const computeFit = useCallback((): { height: number; view: View } => {
    const clientWidth = stage.current?.clientWidth ?? 0
    if (width <= 0 || height <= 0 || clientWidth <= 0) {
      return { height: minStageHeight, view: { x: 0, y: 0, scale: 1 } }
    }
    const maxStageHeight = Math.min(760, innerHeight * .8)
    const availWidth = Math.max(1, clientWidth - fitMargin * 2)
    const availHeight = Math.max(1, maxStageHeight - fitMargin * 2)
    const scale = Math.max(minScale, Math.min(availWidth / width, availHeight / height, maxFitScale))
    const maxFittedHeight = Math.max(minStageHeight, maxStageHeight)
    const fittedHeight = Math.min(maxFittedHeight, Math.max(minStageHeight, height * scale + fitMargin * 2))
    return {
      height: fittedHeight,
      view: { x: (clientWidth - width * scale) / 2, y: (fittedHeight - height * scale) / 2, scale },
    }
  }, [width, height])

  useLayoutEffect(() => {
    const fit = computeFit()
    setStageHeight(fit.height)
    setView(fit.view)
  }, [computeFit])

  const zoomAtCenter = useCallback((factor: number) => {
    setView(current => {
      if (!current || !stage.current) return current
      const centerX = stage.current.clientWidth / 2
      const centerY = stage.current.clientHeight / 2
      const scale = Math.min(maxScale, Math.max(minScale, current.scale * factor))
      const ratio = scale / current.scale
      return { scale, x: centerX - (centerX - current.x) * ratio, y: centerY - (centerY - current.y) * ratio }
    })
  }, [])

  const panBy = useCallback((dx: number, dy: number) => {
    setView(current => (current ? { ...current, x: current.x + dx, y: current.y + dy } : current))
  }, [])

  const resetView = useCallback(() => {
    setView(computeFit().view)
  }, [computeFit])

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.metaKey || event.ctrlKey || event.altKey) return
      if (event.key === '+' || event.key === '=') { event.preventDefault(); zoomAtCenter(1.2) }
      else if (event.key === '-' || event.key === '_') { event.preventDefault(); zoomAtCenter(1 / 1.2) }
      else if (event.key === '0') { event.preventDefault(); resetView() }
      else if (event.key === 'ArrowLeft') { event.preventDefault(); panBy(panStep, 0) }
      else if (event.key === 'ArrowRight') { event.preventDefault(); panBy(-panStep, 0) }
      else if (event.key === 'ArrowUp') { event.preventDefault(); panBy(0, panStep) }
      else if (event.key === 'ArrowDown') { event.preventDefault(); panBy(0, -panStep) }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [zoomAtCenter, panBy, resetView])

  const zoom = (event: WheelEvent<HTMLDivElement>) => {
    const element = stage.current
    if (!view || !element) return
    const rect = element.getBoundingClientRect()
    const pointerX = event.clientX - rect.left, pointerY = event.clientY - rect.top
    const scale = Math.min(maxScale, Math.max(minScale, view.scale * Math.exp(-event.deltaY * .0015)))
    const ratio = scale / view.scale
    setView({ scale, x: pointerX - (pointerX - view.x) * ratio, y: pointerY - (pointerY - view.y) * ratio })
  }
  const press = (event: PointerEvent<HTMLDivElement>) => {
    if (!view || event.button !== 0) return
    lastDragged.current = false
    event.currentTarget.setPointerCapture(event.pointerId)
    drag.current = { startX: event.clientX, startY: event.clientY, view, moved: false }
  }
  const move = (event: PointerEvent<HTMLDivElement>) => {
    const current = drag.current
    if (!current) return
    const dx = event.clientX - current.startX, dy = event.clientY - current.startY
    if (Math.hypot(dx, dy) > dragThreshold) current.moved = true
    if (current.moved) setView({ ...current.view, x: current.view.x + dx, y: current.view.y + dy })
  }
  const release = (event: PointerEvent<HTMLDivElement>) => {
    const current = drag.current
    drag.current = null
    lastDragged.current = Boolean(current?.moved)
    if (current && !current.moved && !document.elementFromPoint(event.clientX, event.clientY)?.closest('.diagram-viewer-canvas svg > g')) onClose()
  }

  return <Dialog open onClose={onClose} labelledBy="diagram-viewer-title" className="diagram-viewer">
    <h2 id="diagram-viewer-title" className="sr-only">图</h2>
    <div className="diagram-viewer-controls" role="toolbar" aria-label="图表视图操作">
      <button type="button" className="icon-button small" aria-label="缩小" title="缩小 (-)" onClick={() => zoomAtCenter(1 / 1.2)}><Minus size={15} aria-hidden="true" /></button>
      <button type="button" className="icon-button small" aria-label="重置视图" title="重置视图 (0)" onClick={resetView}><RotateCcw size={14} aria-hidden="true" /></button>
      <button type="button" className="icon-button small" aria-label="放大" title="放大 (+)" onClick={() => zoomAtCenter(1.2)}><Plus size={15} aria-hidden="true" /></button>
      <button type="button" className="icon-button small diagram-viewer-close" aria-label="关闭" data-autofocus onClick={onClose}><X size={16} aria-hidden="true" /></button>
    </div>
    <div ref={stage} className="diagram-viewer-stage" style={{ height: stageHeight }}
      onWheel={zoom} onPointerDown={press} onPointerMove={move} onPointerUp={release} onPointerCancel={() => { drag.current = null }}>
      {view && <div className="diagram-viewer-canvas" style={{ width, height, transform: `translate(${view.x}px, ${view.y}px) scale(${view.scale})` }}
        onClickCapture={(event: MouseEvent<HTMLDivElement>) => { interceptSvgLinkClick(event, lastDragged.current); lastDragged.current = false }}
        dangerouslySetInnerHTML={{ __html: svg }} />}
    </div>
  </Dialog>
}
