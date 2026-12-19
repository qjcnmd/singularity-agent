import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState, type MouseEvent } from 'react'
import { createPortal } from 'react-dom'
import { useOverflowFade } from '../interactions'
import { todoProgress, type TodoItem } from '../todos'
import { ExpandChevron } from './ExpandChevron'
import { FAR_CLOUD_D, FAR_MOUNTAIN_D, NEAR_CLOUD_D, NEAR_MOUNTAIN_D, SKY_TILE } from './skyArtwork'

const statusLabels: Record<TodoItem['status'], string> = {
  completed: '已完成',
  in_progress: '进行中',
  pending: '待办',
}

const STARS_FAR = Array.from({ length: 14 }, (_, i) => ({
  x: (i * 53 + 11) % SKY_TILE,
  y: 1.8 + ((i * 31) % 9),
  size: i % 4 === 0 ? 1.8 : 1.25,
}))
const STARS_NEAR = Array.from({ length: 12 }, (_, i) => ({
  x: (i * 71 + 19) % SKY_TILE,
  y: 2.2 + ((i * 43) % 11),
  size: i % 3 === 0 ? 2.1 : 1.4,
}))

type HoverTip = { text: string; left: number; top: number } | null

function useHoverTip() {
  const [tip, setTip] = useState<HoverTip>(null)
  const showIfTruncated = (event: MouseEvent<HTMLElement>, text: string) => {
    const target = event.currentTarget.querySelector<HTMLElement>('.tp-text')
    if (!target || target.scrollWidth <= target.clientWidth + 1) {
      setTip(null)
      return
    }
    const rect = event.currentTarget.getBoundingClientRect()
    const width = Math.min(280, Math.max(160, window.innerWidth - 24))
    const left = Math.max(12, rect.left - width - 10)
    const top = Math.max(12, Math.min(window.innerHeight - 84, rect.top - 4))
    setTip({ text, left, top })
  }
  const clear = useCallback(() => setTip(null), [])
  return { tip, showIfTruncated, clear }
}

function HoverCard({ tip }: { tip: HoverTip }) {
  if (!tip) return null
  return createPortal(
    <div className="todo-hover-card" role="tooltip" style={{ left: `${tip.left}px`, top: `${tip.top}px` }}>
      {tip.text}
    </div>,
    document.body,
  )
}

function CheckMark({ size = 10.5, animate = false }: { size?: number; animate?: boolean }) {
  return (
    <svg className={`tp-check${animate ? ' is-drawing' : ''}`} width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
      <path d="M3.2 8.5l3.1 3 6.5-6.9" />
    </svg>
  )
}

function SkyScene({ ratio, moving, faint = false }: { ratio: number; moving: boolean; faint?: boolean }) {
  return (
    <div className={`tp-sky-stage${faint ? ' is-faint' : ''}${moving ? ' is-moving' : ''}`} aria-hidden="true">
      <div className="tp-sky-day">
        <div
          className="tp-sky-wash"
          style={{
            background: `radial-gradient(ellipse at ${18 + 190 * ratio}px 54%, rgba(255, 224, 146, ${(0.34 + 0.44 * ratio).toFixed(2)}), transparent 58%)`,
          }}
        />
        <svg className="tp-sky-strip tp-drift-far tp-cloud-far" viewBox="0 0 660 21" preserveAspectRatio="none">
          <path d={FAR_CLOUD_D} fill="rgba(255,250,242,0.72)" />
        </svg>
        <svg className="tp-sky-strip tp-drift-near tp-cloud-near" viewBox="0 0 660 21" preserveAspectRatio="none">
          <path d={NEAR_CLOUD_D} fill="rgba(255,253,248,0.92)" />
        </svg>
      </div>
      <div className="tp-sky-night">
        <div
          className="tp-sky-moonwash"
          style={{
            background: `radial-gradient(circle at ${16 + 196 * ratio}px 48%, rgba(255, 243, 198, ${(0.14 + 0.24 * ratio).toFixed(2)}), transparent 42%), linear-gradient(180deg, rgba(10, 14, 52, ${(0.28 + 0.62 * ratio).toFixed(2)}), rgba(44, 34, 108, ${(0.25 + 0.62 * ratio).toFixed(2)}))`,
          }}
        />
        <div className="tp-sky-strip tp-drift-far">
          {[0, 1, 2].map(tile => STARS_FAR.map((s, i) => (
            <em key={`f-${tile}-${i}`} style={{ left: `${tile * SKY_TILE + s.x}px`, top: `${s.y}px`, width: `${s.size}px`, height: `${s.size}px` }} />
          )))}
        </div>
        <svg className="tp-sky-strip tp-drift-far" viewBox="0 0 660 21" preserveAspectRatio="none">
          <path d={FAR_MOUNTAIN_D} fill="#1f2c5b88" />
        </svg>
        <div className="tp-sky-strip tp-drift-near">
          {[0, 1, 2].map(tile => STARS_NEAR.map((s, i) => (
            <em key={`n-${tile}-${i}`} style={{ left: `${tile * SKY_TILE + s.x}px`, top: `${s.y}px`, width: `${s.size}px`, height: `${s.size}px` }} />
          )))}
        </div>
        <svg className="tp-sky-strip tp-drift-near" viewBox="0 0 660 21" preserveAspectRatio="none">
          <path d={NEAR_MOUNTAIN_D} fill="#0e1836d6" />
        </svg>
      </div>
    </div>
  )
}

export const TodoProgressPanel = memo(function TodoProgressPanel({ todos }: { todos: TodoItem[] }) {
  const hasTodos = todos.length > 0
  const { done, total } = todoProgress(todos)
  const allDone = hasTodos && done === total
  const hasActive = todos.some(item => item.status === 'in_progress')

  const [renderedTodos, setRenderedTodos] = useState<TodoItem[]>(todos)
  const [listOpen, setListOpen] = useState<boolean>(() => !allDone)
  const [settledDone, setSettledDone] = useState<boolean>(() => allDone)
  const [justCompleted, setJustCompleted] = useState<Set<number>>(new Set())
  const [pulseSeq, setPulseSeq] = useState(0)
  const [focusBox, setFocusBox] = useState<{ top: number; height: number; ready: boolean } | null>(null)

  const prevHadTodosRef = useRef(hasTodos)
  const prevAllDoneRef = useRef(allDone)
  const prevStatusesRef = useRef<TodoItem['status'][]>(todos.map(t => t.status))
  const rowRefs = useRef<(HTMLLIElement | null)[]>([])
  const foldTimerRef = useRef<number>(0)

  const scroll = useOverflowFade<HTMLUListElement>(renderedTodos.length)
  const hover = useHoverTip()

  useEffect(() => {
    window.clearTimeout(foldTimerRef.current)
    const prevHad = prevHadTodosRef.current
    const prevDoneAll = prevAllDoneRef.current
    const prevStatuses = prevStatusesRef.current

    prevHadTodosRef.current = hasTodos
    prevAllDoneRef.current = allDone
    prevStatusesRef.current = todos.map(t => t.status)

    if (!hasTodos) {
      setSettledDone(false)
      setJustCompleted(new Set())
      return
    }

    setRenderedTodos(todos)

    if (!prevHad && hasTodos) {
      setSettledDone(allDone)
      setListOpen(!allDone)
      setJustCompleted(new Set())
      return
    }

    const completedNow = new Set<number>()
    todos.forEach((item, idx) => {
      if (prevStatuses[idx] && prevStatuses[idx] !== 'completed' && item.status === 'completed') {
        completedNow.add(idx)
      }
    })
    if (completedNow.size > 0) {
      setJustCompleted(completedNow)
      setPulseSeq(s => s + 1)
    } else if (prevStatuses.length !== todos.length || todos.some((item, idx) => prevStatuses[idx] !== item.status)) {
      setJustCompleted(new Set())
    }

    if (!prevDoneAll && allDone) {
      setListOpen(true)
      foldTimerRef.current = window.setTimeout(() => {
        setSettledDone(true)
        setListOpen(false)
      }, 300)
    } else if (prevDoneAll && !allDone) {
      setSettledDone(false)
      setListOpen(true)
    }

    return () => window.clearTimeout(foldTimerRef.current)
  }, [todos, hasTodos, allDone])

  const shown = hasTodos ? todos : renderedTodos
  const shownProgress = todoProgress(shown)
  const ratio = shownProgress.total > 0 ? Math.min(1, Math.max(0, shownProgress.done / shownProgress.total)) : 0
  const pct = Math.round(ratio * 1000) / 10
  const activeIdx = shown.findIndex(item => item.status === 'in_progress')

  useLayoutEffect(() => {
    if (!hasTodos || activeIdx < 0) {
      setFocusBox(null)
      return
    }
    const el = rowRefs.current[activeIdx]
    if (!el) {
      setFocusBox(null)
      return
    }
    setFocusBox(prev => ({
      top: el.offsetTop,
      height: el.offsetHeight,
      ready: Boolean(prev) && prevHadTodosRef.current,
    }))
  }, [hasTodos, activeIdx, shown.length])

  const { clear: clearHover } = hover
  useEffect(() => {
    clearHover()
  }, [clearHover, hasTodos, listOpen])

  const widthCss = pct > 0 ? `${pct}%` : hasActive ? '16px' : '0%'
  const showBead = shownProgress.total > 0 && (pct > 0 || hasActive)

  return (
    <div
      className={`tp-shell${hasTodos ? ' is-present' : ' is-absent'}`}
      data-open={String(listOpen)}
      aria-hidden={!hasTodos}
    >
      <div className="tp-shell-inner">
        <div className={`tp-sec${settledDone ? ' is-settled-done' : ''}`}>
          {allDone ? (
            <button
              type="button"
              className="tp-head tp-head-btn"
              aria-expanded={listOpen}
              onClick={() => setListOpen(v => !v)}
              title={listOpen ? '收起已完成清单' : '展开查看已完成清单'}
            >
              <span className="tp-head-left">
                <span className="inspector-title">任务清单</span>
                <span className="tp-done-tag">
                  <CheckMark size={9.5} animate={settledDone} />
                  <span>已完成</span>
                </span>
              </span>
              <span className="tp-meta">
                <span className="tp-ratio">{shownProgress.done}/{shownProgress.total}</span>
                <ExpandChevron expanded={listOpen} size={11.5} />
              </span>
            </button>
          ) : (
            <div className="tp-head">
              <span className="inspector-title">任务清单</span>
              <span className="tp-meta">
                <span className="tp-ratio">{shownProgress.done}/{shownProgress.total}</span>
              </span>
            </div>
          )}

          <div
            className={`tp-track${hasActive ? ' is-moving' : ''}${allDone ? ' is-done' : ''}`}
            role="progressbar"
            aria-valuenow={shownProgress.done}
            aria-valuemin={0}
            aria-valuemax={shownProgress.total}
            aria-label="任务进度"
          >
            <div className="tp-track-mist" aria-hidden="true">
              <SkyScene ratio={Math.max(0.28, ratio)} moving={false} faint />
            </div>
            <div className="tp-fill" style={{ width: widthCss }}>
              <SkyScene ratio={ratio} moving={hasActive} />
            </div>
            {showBead && (
              <span
                className="tp-bead"
                style={{ left: pct > 0 ? `clamp(9px, ${pct}%, calc(100% - 9px))` : '9px' }}
                aria-hidden="true"
              />
            )}
          </div>

          <div className={`tp-fold${listOpen ? ' is-open' : ''}`}>
            <div className="tp-fold-inner">
              <ul
                ref={scroll.ref}
                className={`tp-list${scroll.fade ? ' has-bottom-fade' : ''}`}
                aria-label="待办清单"
                onScroll={() => {
                  scroll.onScroll()
                  hover.clear()
                }}
                onMouseLeave={hover.clear}
              >
                {focusBox && !allDone && (
                  <li
                    className={`tp-sliding-pill${focusBox.ready ? ' is-ready' : ''}`}
                    aria-hidden="true"
                    style={{ transform: `translateY(${focusBox.top}px)`, height: `${focusBox.height}px` }}
                  />
                )}
                {shown.map((item, idx) => {
                  const isJustDone = justCompleted.has(idx)
                  return (
                    <li
                      key={`${idx}-${isJustDone ? pulseSeq : 0}`}
                      ref={el => { rowRefs.current[idx] = el }}
                      className={`tp-row is-${item.status}`}
                      onMouseEnter={e => hover.showIfTruncated(e, item.content)}
                      onMouseLeave={hover.clear}
                    >
                      <span className="tp-slot" aria-hidden="true">
                        {item.status === 'completed' ? <CheckMark size={10.5} animate={isJustDone} /> : null}
                      </span>
                      <span className="sr-only">{statusLabels[item.status]}：</span>
                      <span className="tp-text">{item.content}</span>
                    </li>
                  )
                })}
              </ul>
            </div>
          </div>
          <HoverCard tip={hover.tip} />
        </div>
      </div>
    </div>
  )
})
