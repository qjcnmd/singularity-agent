import { memo, useEffect, useRef, useState, type MouseEvent as ReactMouseEvent } from 'react'
import { LoaderCircle } from 'lucide-react'
import { appStore, actionOrigin, pendingKey, useAppStore, type AppState } from '../appStore'
import { contextUsageStats, selectedSessionPhase } from '../sessionState'
import { formatTokenCount } from '../copy'
import { useDismissOnOutside, useTimedFlag } from '../interactions'
import { ContextPanel } from './ContextPanel'
import { Disclosure } from './Disclosure'
import { ExpandChevron } from './ExpandChevron'

function latestCompaction(facts: NonNullable<AppState['session']>['facts'] | undefined) {
  if (!facts) return undefined
  for (let turnIndex = facts.length - 1; turnIndex >= 0; turnIndex--) {
    const turn = facts[turnIndex]
    if (!turn) continue
    const items = turn.items
    for (let itemIndex = items.length - 1; itemIndex >= 0; itemIndex--) {
      const item = items[itemIndex]
      if (item && (item.type === 'compaction' || item.type === 'compaction_result')) return item
    }
  }
  return undefined
}

const runBodyFields = ['bootstrap', 'session', 'selectedSessionId', 'liveSessions', 'pendingActions'] as const
type RunBodyState = Pick<AppState, typeof runBodyFields[number]>

function sameRunBodyState(a: RunBodyState, b: RunBodyState): boolean {
  return a.selectedSessionId === b.selectedSessionId
    && a.bootstrap?.modelCatalog === b.bootstrap?.modelCatalog
    && a.pendingActions === b.pendingActions
    && (a.session === null) === (b.session === null)
    && a.session?.facts.length === b.session?.facts.length
    && a.session?.runtime.phase === b.session?.runtime.phase
    && a.session?.runtime.contextUsage === b.session?.runtime.contextUsage
    && a.session?.runtime.failure === b.session?.runtime.failure
    && a.session?.runtime.selection === b.session?.runtime.selection
    && selectedSessionPhase(a) === selectedSessionPhase(b)
    && latestCompaction(a.session?.facts) === latestCompaction(b.session?.facts)
}

export const RunPanelBody = memo(function RunPanelBody() {
  const state = useAppStore(runBodyFields, sameRunBodyState)
  const usage = state.session?.runtime.contextUsage
  const { percent, tone } = contextUsageStats(usage)
  const hasUsage = Boolean(usage && usage.capacity > 0)
  const fill = hasUsage ? Math.min(100, Math.max(0, percent)) : 0
  const used = usage ? formatTokenCount(usage.used).toLowerCase() : '—'
  const remaining = usage && usage.capacity > 0
    ? formatTokenCount(Math.max(0, usage.capacity - usage.used)).toLowerCase()
    : '—'

  const phase = selectedSessionPhase(state)
  const sessionId = state.selectedSessionId
  const compaction = latestCompaction(state.session?.facts)
  const failure = state.session?.runtime.failure
  const compactFailure = failure?.source === 'compaction' ? failure : null

  const attempt = useRef<{ sessionId: string | null; prevId: string } | null>(null)
  const compactButton = useRef<HTMLButtonElement>(null)
  const canceledAt = useRef(0)
  const [compactDone, setCompactDone] = useTimedFlag(1400)
  const [confirming, setConfirming] = useState(false)
  const [overviewOpen, setOverviewOpen] = useState(false)

  useEffect(() => {
    attempt.current = null
    setConfirming(false)
    setOverviewOpen(false)
  }, [sessionId])

  useEffect(() => {
    const pendingAttempt = attempt.current
    if (pendingAttempt === null || pendingAttempt.sessionId !== sessionId) return
    if (failure?.source === 'compaction') {
      attempt.current = null
      return
    }
    if (compaction && compaction.id !== pendingAttempt.prevId
      && (compaction.type === 'compaction' || compaction.status !== 'running')) {
      attempt.current = null
      setCompactDone(compaction.type === 'compaction')
    }
  }, [sessionId, compaction, failure, setCompactDone])

  const compacting = phase === 'compacting'
    || state.pendingActions.has(pendingKey('session.compact', actionOrigin.session(sessionId)))
  const canCompact = appStore.modelAvailable() && Boolean(state.session?.facts.length)
    && phase === 'idle' && !compacting && !compactDone

  useEffect(() => {
    if (!canCompact) setConfirming(false)
  }, [canCompact])

  useDismissOnOutside(compactButton, confirming, () => {
    canceledAt.current = performance.now()
    setConfirming(false)
  }, {
    capture: true,
    onEscape: event => {
      event.preventDefault()
      event.stopPropagation()
      setConfirming(false)
    },
  })

  const startCompact = () => {
    attempt.current = { sessionId, prevId: compaction?.id ?? '' }
    void appStore.compact().then(accepted => {
      if (!accepted && attempt.current?.sessionId === sessionId) attempt.current = null
    })
  }

  const onCompactClick = () => {
    if (compacting) return
    if (compactFailure) {
      startCompact()
      return
    }
    if (!confirming) {
      setConfirming(true)
      return
    }
    setConfirming(false)
    startCompact()
  }

  const toggleOverview = () => setOverviewOpen(value => !value)

  const handleSurfaceClick = (event: ReactMouseEvent<HTMLElement>) => {
    const target = event.target instanceof Element ? event.target : null
    if (!target || target.closest('button')) return
    const at = canceledAt.current
    if (at && performance.now() - at <= 400) {
      canceledAt.current = 0
      return
    }
    if (confirming) return
    toggleOverview()
  }

  const label = compacting ? '整理中'
    : compactFailure ? '重试'
      : confirming ? '确认'
        : compactDone ? '已压缩'
          : '压缩'
  const ariaLabel = compacting ? '正在整理较早对话'
    : confirming ? '确认压缩上下文'
      : compactFailure ? '重试整理较早对话'
        : compactDone ? '已压缩'
          : `压缩上下文，已使用 ${percent}%`
  const title = compacting ? '正在整理较早对话'
    : confirming ? '再次点击确认；点击其他位置取消'
      : compactFailure ? `重新尝试压缩较早对话：${compactFailure.error.message}`
        : compactDone ? '已压缩'
          : '压缩上下文'

  return (
    <section className="run-section" aria-label="上下文预算与整理" onClick={handleSurfaceClick}>
      <div className="ctx-t4-surface">
        <header className="ctx-t4-head">
          <button
            type="button"
            className="inspector-heading-toggle"
            aria-expanded={overviewOpen}
            aria-controls="ctx-loaded-body"
            aria-label={overviewOpen ? '收起已加载内容' : '展开已加载内容'}
            title={overviewOpen ? '收起已加载内容' : '展开已加载内容'}
            onClick={toggleOverview}
          >
            <span className="inspector-title">上下文</span>
            <ExpandChevron expanded={overviewOpen} size={11.5} />
          </button>
          <span className={`ctx-t4-pct${tone ? ` is-${tone}` : ''}`}>{hasUsage ? `${percent}%` : '—'}</span>
          <button
            ref={compactButton}
            type="button"
            className={`inspector-capsule-btn compact-button${confirming ? ' is-confirm' : ''}${compactFailure && !compacting ? ' is-error' : ''}${compacting || compactDone ? ' is-busy' : ''}`}
            disabled={!canCompact}
            aria-busy={compacting}
            aria-label={ariaLabel}
            title={title}
            onClick={onCompactClick}
          >
            {compacting ? <LoaderCircle size={11} className="spinner" aria-hidden="true" />
              : compactDone ? <svg className="compact-tick" viewBox="0 0 16 16" aria-hidden="true"><path d="M3.4 8.4l3.1 3.1 6.2-6.9" /></svg>
                : null}
            <span>{label}</span>
            {compactFailure && !compacting && (
              <span className="sr-only" role="alert">整理失败：{compactFailure.error.message}</span>
            )}
          </button>
        </header>

        <div className="ctx-t4-split">
          <div className="ctx-t4-budget">
            <span>已用</span>
            <div className="context-usage-text"><strong>{used}</strong><small>tokens</small></div>
          </div>
          <div className="ctx-t4-budget">
            <span>剩余</span>
            <div><strong>{remaining}</strong><small>tokens</small></div>
          </div>
        </div>

        <div
          className={`ctx-t4-meter${tone ? ` is-${tone}` : ''}${hasUsage ? '' : ' is-unknown'}`}
          role="progressbar"
          aria-label="上下文占用量"
          aria-valuenow={fill}
          aria-valuemin={0}
          aria-valuemax={100}
        >
          <i style={{ width: `${fill}%`, minWidth: fill > 0 ? '10px' : undefined }} />
        </div>
      </div>

      <div id="ctx-loaded-body">
        <Disclosure open={overviewOpen}>
          <div className="ctx-y1-drawer">
            <ContextPanel />
          </div>
        </Disclosure>
      </div>
    </section>
  )
})
