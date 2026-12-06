import { memo, useEffect, useRef, useState, type ReactNode } from 'react'
import { appStore, actionOrigin, pendingKey, useAppStore, type AppState } from '../appStore'
import { contextUsageStats, selectedSessionPhase } from '../sessionState'
import { formatTokenCount } from '../copy'
import { useDismissOnOutside, useTimedFlag } from '../interactions'
import { ContextPanel } from './ContextPanel'
import { Disclosure } from './Disclosure'
import { ExpandChevron } from './ExpandChevron'
import { LoaderCircle, X } from 'lucide-react'

function latestCompaction(facts: NonNullable<AppState['session']>['facts'] | undefined) {
  if (!facts) return undefined
  for (let turnIndex = facts.length - 1; turnIndex >= 0; turnIndex--) {
    const items = facts[turnIndex].items
    for (let itemIndex = items.length - 1; itemIndex >= 0; itemIndex--) {
      const item = items[itemIndex]
      if (item.type === 'compaction' || item.type === 'compaction_result') return item
    }
  }
  return undefined
}

const runPanelFields = ['backgroundOpen', 'session', 'selectedSessionId'] as const
type RunPanelState = Pick<AppState, typeof runPanelFields[number]>

function sameRunPanelState(a: RunPanelState, b: RunPanelState): boolean {
  return a.backgroundOpen === b.backgroundOpen
    && a.selectedSessionId === b.selectedSessionId
    && a.session?.runtime.contextUsage === b.session?.runtime.contextUsage
}

export const RunPanelTrigger = memo(function RunPanelTrigger({ active, onToggle }: { active: boolean; onToggle: () => void }) {
  const state = useAppStore(runPanelFields, sameRunPanelState)
  const usage = state.session?.runtime.contextUsage
  const { percent, tone } = contextUsageStats(usage)
  return (
    <button
      type="button"
      className={`rail-icon run-panel-trigger${usage ? ' has-pct' : ''}${active ? ' is-active' : ''}`}
      aria-label="运行状态面板"
      data-tip={usage ? `上下文 ${percent}%` : '运行状态'}
      aria-expanded={active}
      aria-controls="run-panel"
      onClick={onToggle}
    >
      <ContextRing percent={percent} tone={tone} hasUsage={Boolean(usage)} />
      {usage && <span className={`rail-pct${tone ? ` is-${tone}` : ''}`}>{percent}%</span>}
    </button>
  )
})

const runBodyFields = ['session', 'selectedSessionId', 'liveSessions', 'pendingActions'] as const
type RunBodyState = Pick<AppState, typeof runBodyFields[number]>

function sameRunBodyState(a: RunBodyState, b: RunBodyState): boolean {
  return a.selectedSessionId === b.selectedSessionId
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

export const RunPanelBody = memo(function RunPanelBody({ onClose }: { onClose: () => void }) {
  const state = useAppStore(runBodyFields, sameRunBodyState)
  const usage = state.session?.runtime.contextUsage
  const { percent, tone } = contextUsageStats(usage)
  const phase = selectedSessionPhase(state)
  const sessionId = state.selectedSessionId
  const compaction = latestCompaction(state.session?.facts)
  const failure = state.session?.runtime.failure
  const attempt = useRef<string | null>(null)
  const compactButton = useRef<HTMLButtonElement>(null)
  const [compactDone, setCompactDone] = useTimedFlag(1200)
  const [confirmingCompact, setConfirmingCompact] = useState(false)
  useEffect(() => {
    if (attempt.current === null) return
    if (failure?.source === 'compaction') attempt.current = null
    else if (compaction && compaction.id !== attempt.current
      && (compaction.type === 'compaction' || compaction.status !== 'running')) {
      attempt.current = null
      setCompactDone(compaction.type === 'compaction')
    }
  }, [compaction, failure, setCompactDone])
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
    attempt.current = compaction?.id ?? ''
    void appStore.compact().then(accepted => { if (!accepted) attempt.current = null })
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
      <RunSection
        title="Context"
        meta={usage && (
          <div className="context-usage-row">
            <span className="context-usage-text">
              {`${formatTokenCount(usage.used).toLowerCase()} / ${formatTokenCount(usage.capacity).toLowerCase()}`}
            </span>
            <span className={`context-usage-percent${tone ? ` is-${tone}` : ''}`}>{percent}%</span>
          </div>
        )}
        summary={(
          <div className="rail-popover-actions">
            <button ref={compactButton} type="button"
              className={`status-chip compact-button${compacting || compactDone ? ' is-busy' : ''}${confirmingCompact ? ' is-confirm' : ''}`}
              disabled={compactDisabled} onClick={onCompactClick}
              aria-label={confirmingCompact ? 'Confirm compact context' : `Compact context, ${percent}% used`}
              aria-busy={compacting} title={confirmingCompact ? 'Click again to compact' : 'Compact context'}>
              {compacting ? <LoaderCircle size={13} className="spinner" aria-hidden="true" />
                : compactDone ? <svg className="compact-tick" viewBox="0 0 16 16" aria-hidden="true"><path d="M3.4 8.4l3.1 3.1 6.2-6.9" /></svg>
                : confirmingCompact ? 'Confirm' : 'Compact'}
            </button>
            <button type="button" className="rail-popover-close" aria-label="收起上下文面板" title="收起" onClick={onClose}>
              <X size={13} strokeWidth={1.8} aria-hidden="true" />
            </button>
          </div>
        )}
      >
        <ContextPanel />
      </RunSection>
  )
})

function ContextRing({ percent, tone, hasUsage }: { percent: number; tone: '' | 'warning' | 'danger'; hasUsage: boolean }) {
  return <svg className="context-ring" width="18" height="18" viewBox="0 0 20 20" aria-hidden="true">
    <circle className={`context-ring-track${hasUsage ? '' : ' is-empty'}`} cx="10" cy="10" r="7.5" />
    {hasUsage && percent > 0 && (
      <circle className={`context-ring-arc${tone ? ` is-${tone}` : ''}`} cx="10" cy="10" r="7.5" pathLength={100} strokeDasharray={`${percent} 100`} transform="rotate(-90 10 10)" />
    )}
  </svg>
}

function RunSection({ title, summary, meta, initiallyOpen = false, detail = false, children }: { title: string; summary: ReactNode; meta?: ReactNode; initiallyOpen?: boolean; detail?: boolean; children: ReactNode }) {
  const [open, setOpen] = useState(initiallyOpen)
  return <section className={`run-section${detail ? ' is-detail' : ''}`}>
    <div className="run-row">
      <button type="button" className="run-row-toggle" aria-expanded={open} onClick={() => setOpen(value => !value)}>
        <strong>{title}</strong><ExpandChevron expanded={open} size={13} />
      </button>
      <span className="run-row-summary">{summary}</span>
    </div>
    {meta}
    <Disclosure open={open}><div className="run-section-body">{children}</div></Disclosure>
  </section>
}
