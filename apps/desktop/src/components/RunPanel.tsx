import { memo, useEffect, useRef, useState } from 'react'
import { appStore, actionOrigin, pendingKey, useAppStore, type AppState } from '../appStore'
import { contextUsageStats, selectedSessionPhase } from '../sessionState'
import { formatTokenCount } from '../copy'
import { useDismissOnOutside, useTimedFlag } from '../interactions'
import { ContextPanel } from './ContextPanel'
import { LoaderCircle } from 'lucide-react'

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
  const phase = selectedSessionPhase(state)
  const sessionId = state.selectedSessionId
  const compaction = latestCompaction(state.session?.facts)
  const failure = state.session?.runtime.failure
  const attempt = useRef<{ sessionId: string | null; prevId: string } | null>(null)
  const compactButton = useRef<HTMLButtonElement>(null)
  const [compactDone, setCompactDone] = useTimedFlag(1200)
  const [confirmingCompact, setConfirmingCompact] = useState(false)
  useEffect(() => {
    attempt.current = null
  }, [sessionId])
  useEffect(() => {
    const pendingAttempt = attempt.current
    if (pendingAttempt === null || pendingAttempt.sessionId !== sessionId) return
    if (failure?.source === 'compaction') attempt.current = null
    else if (compaction && compaction.id !== pendingAttempt.prevId
      && (compaction.type === 'compaction' || compaction.status !== 'running')) {
      attempt.current = null
      setCompactDone(compaction.type === 'compaction')
    }
  }, [sessionId, compaction, failure, setCompactDone])
  const compacting = phase === 'compacting' || state.pendingActions.has(pendingKey('session.compact', actionOrigin.session(sessionId)))
  const compactDisabled = !appStore.modelAvailable() || !state.session?.facts.length
    || phase !== 'idle' || compactDone || compacting
  useEffect(() => {
    if (compactDisabled) setConfirmingCompact(false)
  }, [compactDisabled])
  useDismissOnOutside(compactButton, confirmingCompact, () => setConfirmingCompact(false), {
    capture: true,
    onEscape: event => { event.preventDefault(); setConfirmingCompact(false) },
  })
  const startCompact = () => {
    attempt.current = { sessionId, prevId: compaction?.id ?? '' }
    void appStore.compact().then(accepted => {
      if (!accepted && attempt.current?.sessionId === sessionId) attempt.current = null
    })
  }
  const onCompactClick = () => {
    if (!confirmingCompact) {
      setConfirmingCompact(true)
      return
    }
    setConfirmingCompact(false)
    startCompact()
  }
  return (
    <section className="run-section">
      <div className="run-row">
        <strong>上下文</strong>
        <span className="run-row-summary">
          <button ref={compactButton} type="button"
            className={`status-chip compact-button${compacting || compactDone ? ' is-busy' : ''}${confirmingCompact ? ' is-confirm' : ''}`}
            disabled={compactDisabled} onClick={onCompactClick}
            aria-label={confirmingCompact ? '确认压缩上下文' : `压缩上下文，已使用 ${percent}%`}
            aria-busy={compacting} title={confirmingCompact ? '再次点击以压缩上下文' : '压缩上下文'}>
            {compacting ? <LoaderCircle size={13} className="spinner" aria-hidden="true" />
              : compactDone ? <svg className="compact-tick" viewBox="0 0 16 16" aria-hidden="true"><path d="M3.4 8.4l3.1 3.1 6.2-6.9" /></svg>
              : confirmingCompact ? '确认' : '压缩'}
          </button>
        </span>
      </div>
      {usage && (
        <div className="context-usage-block">
          <div className="context-usage-row">
            <span className="context-usage-text">
              {`${formatTokenCount(usage.used).toLowerCase()} / ${formatTokenCount(usage.capacity).toLowerCase()}`}
            </span>
            <span className={`context-usage-percent${tone ? ` is-${tone}` : ''}`}>{percent}%</span>
          </div>
          <div className="context-usage-bar" role="progressbar" aria-label="上下文占用量" aria-valuenow={percent} aria-valuemin={0} aria-valuemax={100}>
            <div className={`context-usage-bar-fill${tone ? ` is-${tone}` : ''}`} style={{ transform: `scaleX(${Math.min(100, Math.max(0, percent)) / 100})` }} />
          </div>
        </div>
      )}
      <div className="run-section-body">
        <ContextPanel />
      </div>
    </section>
  )
})
