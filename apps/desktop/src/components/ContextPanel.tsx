import { memo, useEffect, useState } from 'react'
import { appStore, useAppStore } from '../appStore'
import { CONTEXT_GROUP_ORDER, formatTokenCount } from '../copy'
import type { ContextGroup, ContextModule } from '../protocol'
import { errorMessage } from '../rpcClient'
import { Disclosure } from './Disclosure'
import { ExpandChevron } from './ExpandChevron'

const groupLabels: Record<ContextGroup, string> = {
  instructions: '指令',
  tools: '工具',
  skills: '技能',
  mcp: 'MCP',
}

function formatApproxTokens(tokens: number): string {
  return tokens > 0 ? `~${formatTokenCount(tokens).toLowerCase()}` : '—'
}

export const ContextPanel = memo(function ContextPanel() {
  const state = useAppStore(['selectedSessionId', 'session'], (a, b) =>
    a.selectedSessionId === b.selectedSessionId
    && (a.session === null) === (b.session === null)
    && a.session?.context === b.session?.context
    && a.session?.runtime.phase === b.session?.runtime.phase
    && a.session?.runtime.selection.provider === b.session?.runtime.selection.provider
    && a.session?.runtime.selection.model === b.session?.runtime.selection.model
    && a.session?.runtime.selection.reasoning === b.session?.runtime.selection.reasoning)
  const [activeGroup, setActiveGroup] = useState<ContextGroup | null>(null)
  const [failure, setFailure] = useState<{ sessionId: string; message: string } | null>(null)
  const [attempt, setAttempt] = useState(0)

  const context = state.session?.context
  const sessionId = state.selectedSessionId
  const phase = state.session?.runtime.phase
  const selection = state.session?.runtime.selection
  const missing = sessionId !== null && state.session !== null && !context

  useEffect(() => {
    setActiveGroup(null)
  }, [sessionId])

  useEffect(() => {
    if (!missing || sessionId === null || phase !== 'idle') {
      setFailure(null)
      return
    }
    let cancelled = false
    setFailure(null)
    void appStore.transport.rpc('session.context', { sessionId }).catch(error => {
      if (!cancelled) setFailure({ sessionId, message: errorMessage(error) })
    })
    return () => { cancelled = true }
  }, [missing, sessionId, phase, selection?.provider, selection?.model, selection?.reasoning, attempt])

  if (!context) {
    if (failure?.sessionId === sessionId) {
      return (
        <p className="detail-empty form-error ctx-load-error" role="alert">
          <span>{failure.message}</span>
          <button type="button" className="quiet-button" onClick={() => setAttempt(value => value + 1)}>重试</button>
        </p>
      )
    }
    return <p className="detail-empty" role="status">读取中…</p>
  }

  const enabled = context.filter(module => module.enabled)
  const groups = CONTEXT_GROUP_ORDER
    .map(group => ({ group, members: enabled.filter(module => module.group === group) }))
    .filter(entry => entry.members.length > 0)

  if (groups.length === 0) {
    return <p className="detail-empty" role="status">当前没有已加载的上下文项。</p>
  }

  return (
    <div className="context-panel" aria-label="已加载内容">
      {groups.map(({ group, members }) => (
        <ContextGroupRow
          key={group}
          group={group}
          members={members}
          open={activeGroup === group}
          onToggle={() => setActiveGroup(current => (current === group ? null : group))}
        />
      ))}
    </div>
  )
})

function ContextGroupRow({
  group,
  members,
  open,
  onToggle,
}: {
  group: ContextGroup
  members: ContextModule[]
  open: boolean
  onToggle: () => void
}) {
  const title = groupLabels[group]
  const totalTokens = members.reduce((sum, module) => sum + module.tokens, 0)
  const isSkills = group === 'skills'
  const solo = members.length === 1 ? members[0] : undefined
  const expandable = !isSkills && members.length > 1

  if (!expandable) {
    const sublabel = !isSkills && solo && solo.label.toLowerCase() !== title.toLowerCase() ? solo.label : null
    const tip = solo ? solo.detail : members.map(item => item.label).join('、')
    return (
      <div className="ctx-y1-group">
        <div className="ctx-y1-row is-static" title={tip}>
          <span className="ctx-y1-name">
            <span>{title}</span>
            {sublabel && <span className="ctx-y1-sub">{sublabel}</span>}
          </span>
          <span className="ctx-y1-tokens">{formatApproxTokens(totalTokens)}</span>
        </div>
      </div>
    )
  }

  return (
    <div className="ctx-y1-group">
      <button
        type="button"
        className="ctx-y1-row"
        aria-expanded={open}
        onClick={onToggle}
      >
        <span className="ctx-y1-name">
          <span>{title}</span>
          <span className="ctx-y1-count">{members.length}</span>
          <ExpandChevron expanded={open} size={11} />
        </span>
        {open && <span className="ctx-y1-tokens">{formatApproxTokens(totalTokens)}</span>}
      </button>
      <Disclosure open={open}>
        <ul className="ctx-y1-items">
          {members.map(module => (
            <li key={module.id} className="context-item-row" title={module.detail}>
              <span className="context-item-name">{module.label}</span>
              <span className="context-item-tokens">{formatApproxTokens(module.tokens)}</span>
            </li>
          ))}
        </ul>
      </Disclosure>
    </div>
  )
}
